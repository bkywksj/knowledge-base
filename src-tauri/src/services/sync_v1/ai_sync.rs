//! v75：AI 对话同步
//!
//! - manifest 里放摘要（[`AiConversationManifestEntry`]），按 `updated_at`（= sync_mtime）新者赢，
//!   和提示词 / 笔记模板共用 [`merge_lww`] / [`diff_lww`]
//! - 正文放远端 `ai/<stable_id>.json`（[`AiConversationSyncFile`]）。push 在写 manifest 之前先传正文，
//!   传失败的条目不进本轮 manifest（否则别的设备按摘要去拉会拉不到）
//! - 删除：本地删除记录随 manifest 传出去，同时删掉远端正文文件；拉到远端删除就删本地
//!
//! 两台设备同时在同一个对话里继续聊：新者整份覆盖旧者，旧的那边这段时间的消息会丢。
//! 对话不像笔记那样有冲突副本，这里接受这个取舍 —— 同一对话在两台设备上交替聊才会碰到。

use std::collections::{HashMap, HashSet};

use super::backend::SyncBackendImpl;
use super::content_sync::{diff_lww, merge_lww, tombstone_cutoff, LwwEntry};
use crate::database::sync_ai::{AiConversationSyncFile, TOMBSTONE_KIND_AI_CONVERSATION};
use crate::database::Database;
use crate::error::AppError;
use crate::models::{AiConversationManifestEntry, SyncPullResult};

/// 远端正文目录
pub const AI_DIR: &str = "ai";

pub fn remote_path(stable_id: &str) -> String {
    format!("{}/{}.json", AI_DIR, stable_id)
}

impl LwwEntry for AiConversationManifestEntry {
    fn id(&self) -> &str {
        &self.stable_id
    }
    fn updated(&self) -> &str {
        &self.updated_at
    }
    fn hash(&self) -> &str {
        &self.content_hash
    }
    fn is_tombstone(&self) -> bool {
        self.tombstone
    }
}

/// 本地摘要（含 30 天内的删除记录）
pub fn build_entries(db: &Database) -> Result<Vec<AiConversationManifestEntry>, AppError> {
    let mut out = db.list_ai_conversations_for_sync()?;
    let live: HashSet<String> = out.iter().map(|e| e.stable_id.clone()).collect();
    for (uuid, deleted_at) in db.list_sync_tombstones(TOMBSTONE_KIND_AI_CONVERSATION, &tombstone_cutoff())? {
        if live.contains(&uuid) {
            continue; // 删了又从远端拉回来过，以现存的为准
        }
        out.push(AiConversationManifestEntry {
            content_hash: format!("tombstone:{}", deleted_at),
            stable_id: uuid,
            updated_at: deleted_at,
            title: String::new(),
            message_count: 0,
            tombstone: true,
        });
    }
    out.sort_by(|a, b| a.stable_id.cmp(&b.stable_id));
    Ok(out)
}

pub fn merge(
    local: &[AiConversationManifestEntry],
    remote: &[AiConversationManifestEntry],
) -> Vec<AiConversationManifestEntry> {
    merge_lww(local, remote)
}

pub fn diff(
    local: &[AiConversationManifestEntry],
    remote: &[AiConversationManifestEntry],
) -> Vec<AiConversationManifestEntry> {
    diff_lww(local, remote)
}

/// 这条本地摘要在 merge 后会不会盖掉远端（与 [`merge_lww`] 的判定一致：相等时本地赢）
fn local_wins(le: &AiConversationManifestEntry, re: Option<&AiConversationManifestEntry>) -> bool {
    match re {
        None => true,
        Some(re) => le.content_hash != re.content_hash && le.updated_at >= re.updated_at,
    }
}

/// push：把本地较新的对话正文传上去，远端跟着删掉本地已删的。
///
/// 返回上传失败的 stable_id：调用方要把它们从本轮 manifest 里剔掉，下一轮自动重传。
pub fn push_files(
    db: &Database,
    backend: &dyn SyncBackendImpl,
    local: &[AiConversationManifestEntry],
    remote: &[AiConversationManifestEntry],
    errors: &mut Vec<String>,
) -> HashSet<String> {
    let remote_map: HashMap<&str, &AiConversationManifestEntry> =
        remote.iter().map(|e| (e.stable_id.as_str(), e)).collect();
    let mut failed = HashSet::new();
    let mut uploaded = 0usize;
    for le in local {
        let re = remote_map.get(le.stable_id.as_str()).copied();
        if !local_wins(le, re) {
            continue;
        }
        let path = remote_path(&le.stable_id);
        if le.tombstone {
            // 远端还有正文才需要删；删不掉只留个垃圾文件，不影响正确性
            if re.is_some_and(|r| !r.tombstone) {
                if let Err(e) = backend.delete_note(&path) {
                    log::warn!("[sync_v1] 删除远端 AI 对话正文 {} 失败（忽略）: {}", path, e);
                }
            }
            continue;
        }
        let file = match db.export_ai_conversation_for_sync(&le.stable_id) {
            Ok(Some(f)) => f,
            // 算完 manifest 之后被删了：这轮不宣告它，下一轮按删除记录处理
            Ok(None) => {
                failed.insert(le.stable_id.clone());
                continue;
            }
            Err(e) => {
                failed.insert(le.stable_id.clone());
                errors.push(format!("读取 AI 对话「{}」失败: {}", le.title, e));
                continue;
            }
        };
        let json = match serde_json::to_string(&file) {
            Ok(s) => s,
            Err(e) => {
                failed.insert(le.stable_id.clone());
                errors.push(format!("序列化 AI 对话「{}」失败: {}", le.title, e));
                continue;
            }
        };
        match backend.put_note(&path, &json) {
            Ok(()) => uploaded += 1,
            Err(e) => {
                failed.insert(le.stable_id.clone());
                errors.push(format!("上传 AI 对话「{}」失败: {}", le.title, e));
            }
        }
    }
    if uploaded > 0 || !failed.is_empty() {
        log::info!("[sync_v1] AI 对话：上传 {} 个，失败 {} 个", uploaded, failed.len());
    }
    failed
}

/// pull：远端较新的对话下载正文落库；远端删除的删本地
pub fn apply_pulled(
    db: &Database,
    backend: &dyn SyncBackendImpl,
    entries: &[AiConversationManifestEntry],
    result: &mut SyncPullResult,
) {
    let mut applied = 0usize;
    let mut no_model = 0usize;
    for e in entries {
        if e.tombstone {
            if let Err(err) = db.delete_synced_by_uuid(TOMBSTONE_KIND_AI_CONVERSATION, &e.stable_id, &e.updated_at) {
                result.errors.push(format!("删除 AI 对话「{}」失败: {}", e.title, err));
            }
            continue;
        }
        let text = match backend.get_note(&remote_path(&e.stable_id)) {
            Ok(Some(t)) => t,
            Ok(None) => {
                result
                    .errors
                    .push(format!("远端缺少 AI 对话「{}」的正文，等推送它的设备下次同步后再试", e.title));
                continue;
            }
            Err(err) => {
                result.errors.push(format!("下载 AI 对话「{}」失败: {}", e.title, err));
                continue;
            }
        };
        let file: AiConversationSyncFile = match serde_json::from_str(&text) {
            Ok(f) => f,
            Err(err) => {
                result.errors.push(format!("AI 对话「{}」的正文格式不对: {}", e.title, err));
                continue;
            }
        };
        if file.stable_id != e.stable_id {
            result.errors.push(format!("AI 对话「{}」的正文与摘要对不上，已跳过", e.title));
            continue;
        }
        match db.import_ai_conversation_synced(&file) {
            Ok(()) => applied += 1,
            Err(AppError::NotFound(_)) => no_model += 1,
            Err(err) => result.errors.push(format!("写入 AI 对话「{}」失败: {}", e.title, err)),
        }
    }
    if no_model > 0 {
        result.errors.push(format!(
            "有 {} 个 AI 对话没有同步过来：本机还没有配置 AI 模型，先在「设置 → 模型服务」里添加一个",
            no_model
        ));
    }
    if applied > 0 {
        log::info!("[sync_v1] AI 对话：拉取 {} 个", applied);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, ts: &str, hash: &str, tombstone: bool) -> AiConversationManifestEntry {
        AiConversationManifestEntry {
            stable_id: id.into(),
            content_hash: hash.into(),
            updated_at: ts.into(),
            title: id.into(),
            message_count: 0,
            tombstone,
        }
    }

    #[test]
    fn local_wins_matches_merge_rule() {
        let l = entry("a", "2026-12-24 10:00:00", "h1", false);
        assert!(local_wins(&l, None), "远端没有 → 推");
        assert!(!local_wins(&l, Some(&entry("a", "2026-12-24 09:00:00", "h1", false))), "指纹相同不推");
        assert!(local_wins(&l, Some(&entry("a", "2026-12-24 09:00:00", "h0", false))), "本地新 → 推");
        assert!(local_wins(&l, Some(&entry("a", "2026-12-24 10:00:00", "h0", false))), "同一秒本地赢");
        assert!(!local_wins(&l, Some(&entry("a", "2026-12-24 11:00:00", "h2", false))), "远端新 → 不推");
    }

    #[test]
    fn diff_pulls_newer_remote_and_remote_only() {
        let local = vec![entry("a", "2026-12-24 10:00:00", "h1", false)];
        let remote = vec![
            entry("a", "2026-12-24 11:00:00", "h2", false),
            entry("b", "2026-12-24 09:00:00", "hb", false),
            entry("c", "2026-12-24 09:00:00", "hc", true),
        ];
        let ids: Vec<String> = diff(&local, &remote).into_iter().map(|e| e.stable_id).collect();
        assert_eq!(ids, vec!["a", "b"], "远端独有的删除记录不用拉");
    }

    #[test]
    fn remote_path_layout() {
        assert_eq!(remote_path("x-1"), "ai/x-1.json");
    }

    fn model_of(db: &Database) -> i64 {
        if let Some(m) = db.list_ai_models().unwrap().first() {
            return m.id;
        }
        let conn = db.conn_lock().unwrap();
        conn.execute(
            "INSERT INTO ai_models (name, provider, api_url, model_id) VALUES ('t', 'ollama', 'http://x', 'm')",
            [],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    /// 走一遍 push 端「传正文 + 合并 manifest」，返回合并后的远端摘要（代替真实 manifest 文件）
    fn push_like(
        db: &Database,
        backend: &dyn SyncBackendImpl,
        remote: &[AiConversationManifestEntry],
    ) -> Vec<AiConversationManifestEntry> {
        let local = build_entries(db).unwrap();
        let mut errors = vec![];
        let failed = push_files(db, backend, &local, remote, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(failed.is_empty());
        merge(&local, remote)
    }

    fn pull_like(db: &Database, backend: &dyn SyncBackendImpl, remote: &[AiConversationManifestEntry]) {
        let local = build_entries(db).unwrap();
        let mut result = SyncPullResult::default();
        apply_pulled(db, backend, &diff(&local, remote), &mut result);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
    }

    /// 两台设备经本地目录同步：新对话、继续聊、删除都能传过去，拉齐后不再来回传
    #[test]
    fn two_devices_roundtrip_through_local_backend() {
        let dir = std::env::temp_dir().join(format!("kb-ai-sync-{}", uuid::Uuid::new_v4()));
        let backend = super::super::backend_local::LocalPathBackend::new(dir.to_str().unwrap());
        let a = Database::init(":memory:").unwrap();
        let b = Database::init(":memory:").unwrap();
        model_of(&b);

        // A 新建对话并聊两句 → 推
        let conv = a.create_ai_conversation("新对话", model_of(&a), None).unwrap();
        a.add_ai_message(conv.id, "user", "第一问", None).unwrap();
        a.add_ai_message(conv.id, "assistant", "第一答", None).unwrap();
        let remote = push_like(&a, &backend, &[]);
        assert_eq!(remote.len(), 1);

        // B 拉 → 有这个对话和两条消息
        pull_like(&b, &backend, &remote);
        let convs_b = b.list_ai_conversations().unwrap();
        assert_eq!(convs_b.len(), 1);
        assert_eq!(b.list_ai_messages(convs_b[0].id).unwrap().len(), 2);
        // 拉齐后 B 再推：没有要传的（指纹一致）
        assert_eq!(build_entries(&b).unwrap()[0].content_hash, remote[0].content_hash);
        assert!(diff(&build_entries(&b).unwrap(), &remote).is_empty());

        // A 删除 → 推 → B 拉 → B 也删了，远端正文文件也删了
        std::thread::sleep(std::time::Duration::from_millis(1100)); // 删除时间要晚于上一版
        a.delete_ai_conversation(conv.id).unwrap();
        let remote2 = push_like(&a, &backend, &remote);
        assert!(remote2[0].tombstone);
        assert!(backend.get_note(&remote_path(&remote2[0].stable_id)).unwrap().is_none());
        pull_like(&b, &backend, &remote2);
        assert!(b.list_ai_conversations().unwrap().is_empty(), "远端删除要传到 B");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
