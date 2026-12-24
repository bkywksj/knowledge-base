//! v75：AI 对话的同步读写（只给 sync_v1::ai_sync 用）
//!
//! 一个对话 = manifest 里一条摘要 + 远端 `ai/<stable_id>.json` 一份正文（[`AiConversationSyncFile`]）。
//!
//! 本地自增 id 在别的设备上没有意义，正文里凡是指向别的数据的字段都换成 stable_uuid：
//! 挂载的笔记、限定的文件夹、角色预设（提示词）、回答引用的笔记。拉取时再按 uuid 找回本机 id，
//! 找不到的（那篇笔记还没同步过来 / 已删）直接丢掉，不影响对话本身。
//!
//! 模型不同步：每台设备配的模型不一样。正文里带上模型的服务商 + 模型名，拉取时优先用本机同款，
//! 没有就用默认模型；已有的对话更新时保留本机选的模型。

use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Database;
use crate::error::AppError;
use crate::models::AiConversationManifestEntry;

/// `sync_tombstones.kind` 取值
pub const TOMBSTONE_KIND_AI_CONVERSATION: &str = "ai_conversation";

/// 远端正文文件的格式版本（以后字段有不兼容改动时加一）
pub const AI_SYNC_FILE_VERSION: u32 = 1;

/// 远端 `ai/<stable_id>.json` 的内容
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AiConversationSyncFile {
    pub version: u32,
    pub stable_id: String,
    pub title: String,
    #[serde(default)]
    pub is_pinned: bool,
    pub created_at: String,
    pub updated_at: String,
    /// 内容最后变化的时间（= manifest 摘要的 updated_at）
    pub sync_mtime: String,
    /// 推送端用的模型，拉取端据此挑本机同款
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<AiModelHint>,
    #[serde(default)]
    pub attached_note_uuids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_folder_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_uuid: Option<String>,
    pub messages: Vec<AiMessageSync>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AiModelHint {
    pub provider: String,
    pub model_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AiMessageSync {
    pub role: String,
    pub content: String,
    /// `references_json` 是笔记 id 数组时换成 uuid 数组放这里
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_note_uuids: Option<Vec<String>>,
    /// 解析不成 id 数组的旧格式原样带上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_calls_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_meta_json: Option<String>,
    pub created_at: String,
}

/// ai_messages 一行：(role, content, references_json, skill_calls_json, turn_meta_json, created_at)
type RawMessageRow = (String, String, Option<String>, Option<String>, Option<String>, String);

/// 摘要指纹。两端拉齐后标题 / 置顶 / 消息数 / sync_mtime 都一致，指纹也就一致，不会来回传
pub fn ai_conversation_hash(sync_mtime: &str, title: &str, pinned: bool, message_count: i64) -> String {
    let mut h = Sha256::new();
    for part in [sync_mtime, title, if pinned { "1" } else { "0" }, &message_count.to_string()] {
        h.update(part.as_bytes());
        h.update(b"\n");
    }
    format!("{:x}", h.finalize())
}

fn note_uuid_of(tx: &Transaction, id: i64) -> Result<Option<String>, AppError> {
    Ok(tx
        .query_row("SELECT stable_uuid FROM notes WHERE id = ?1", [id], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten())
}

fn note_id_of(tx: &Transaction, uuid: &str) -> Result<Option<i64>, AppError> {
    Ok(tx
        .query_row(
            "SELECT id FROM notes WHERE stable_uuid = ?1 AND is_deleted = 0",
            [uuid],
            |r| r.get::<_, i64>(0),
        )
        .optional()?)
}

/// 笔记 id 数组（JSON）→ uuid 数组；不是 id 数组时返回 None
fn note_ids_json_to_uuids(tx: &Transaction, json: &str) -> Result<Option<Vec<String>>, AppError> {
    let Ok(ids) = serde_json::from_str::<Vec<i64>>(json) else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(u) = note_uuid_of(tx, id)? {
            out.push(u);
        }
    }
    Ok(Some(out))
}

/// uuid 数组 → 本机笔记 id 数组（JSON）。本机没有的跳过
fn note_uuids_to_ids_json(tx: &Transaction, uuids: &[String]) -> Result<String, AppError> {
    let mut ids = Vec::with_capacity(uuids.len());
    for u in uuids {
        if let Some(id) = note_id_of(tx, u)? {
            ids.push(id);
        }
    }
    Ok(serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()))
}

impl Database {
    /// 全部对话的摘要（删除记录由 `list_sync_tombstones` 另外补）
    pub fn list_ai_conversations_for_sync(&self) -> Result<Vec<AiConversationManifestEntry>, AppError> {
        let conn = self.conn_lock()?;
        let mut stmt = conn.prepare(
            "SELECT c.stable_uuid, COALESCE(c.sync_mtime, c.updated_at), c.title, c.is_pinned,
                    (SELECT COUNT(*) FROM ai_messages m WHERE m.conversation_id = c.id)
             FROM ai_conversations c WHERE c.stable_uuid IS NOT NULL",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let mtime: String = r.get(1)?;
                let title: String = r.get(2)?;
                let pinned = r.get::<_, i64>(3)? != 0;
                let count: i64 = r.get(4)?;
                Ok(AiConversationManifestEntry {
                    stable_id: r.get(0)?,
                    content_hash: ai_conversation_hash(&mtime, &title, pinned, count),
                    updated_at: mtime,
                    title,
                    message_count: count,
                    tombstone: false,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 导出一个对话的正文；本机已没有这个对话时返回 None
    pub fn export_ai_conversation_for_sync(
        &self,
        stable_uuid: &str,
    ) -> Result<Option<AiConversationSyncFile>, AppError> {
        let mut conn = self.conn_lock()?;
        // 只读，用事务是为了几条查询看到同一份数据（推送时用户可能正在聊）
        let tx = conn.transaction()?;
        let head = tx
            .query_row(
                "SELECT c.id, c.title, c.is_pinned, c.created_at, c.updated_at,
                        COALESCE(c.sync_mtime, c.updated_at), c.attached_note_ids,
                        c.scope_folder_id, c.preset_id, m.provider, m.model_id, m.name
                 FROM ai_conversations c LEFT JOIN ai_models m ON m.id = c.model_id
                 WHERE c.stable_uuid = ?1",
                [stable_uuid],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, Option<String>>(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            title,
            is_pinned,
            created_at,
            updated_at,
            sync_mtime,
            attached_json,
            scope_folder_id,
            preset_id,
            provider,
            model_id,
            model_name,
        )) = head
        else {
            return Ok(None);
        };

        let attached_note_uuids = match attached_json.as_deref() {
            Some(j) => note_ids_json_to_uuids(&tx, j)?.unwrap_or_default(),
            None => vec![],
        };
        let scope_folder_uuid = match scope_folder_id {
            Some(fid) => tx
                .query_row("SELECT stable_uuid FROM folders WHERE id = ?1", [fid], |r| {
                    r.get::<_, Option<String>>(0)
                })
                .optional()?
                .flatten(),
            None => None,
        };
        let preset_uuid = match preset_id {
            Some(pid) => tx
                .query_row(
                    "SELECT stable_uuid FROM prompt_templates WHERE id = ?1",
                    [pid],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten(),
            None => None,
        };
        let model = match (provider, model_id) {
            (Some(provider), Some(model_id)) => Some(AiModelHint {
                provider,
                model_id,
                name: model_name.unwrap_or_default(),
            }),
            _ => None,
        };

        let raw_messages: Vec<RawMessageRow> = {
            let mut stmt = tx.prepare(
                "SELECT role, content, references_json, skill_calls_json, turn_meta_json, created_at
                 FROM ai_messages WHERE conversation_id = ?1 ORDER BY created_at, id",
            )?;
            let rows = stmt
                .query_map([id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        let mut messages = Vec::with_capacity(raw_messages.len());
        for (role, content, references, skill_calls_json, turn_meta_json, created_at) in raw_messages {
            let (reference_note_uuids, references_json) = match references.as_deref() {
                Some(j) => match note_ids_json_to_uuids(&tx, j)? {
                    Some(uuids) => (Some(uuids), None),
                    None => (None, references.clone()),
                },
                None => (None, None),
            };
            messages.push(AiMessageSync {
                role,
                content,
                reference_note_uuids,
                references_json,
                skill_calls_json,
                turn_meta_json,
                created_at,
            });
        }
        tx.commit()?;

        Ok(Some(AiConversationSyncFile {
            version: AI_SYNC_FILE_VERSION,
            stable_id: stable_uuid.to_string(),
            title,
            is_pinned,
            created_at,
            updated_at,
            sync_mtime,
            model,
            attached_note_uuids,
            scope_folder_uuid,
            preset_uuid,
            messages,
        }))
    }

    /// 拉取落库：本机没有 → 新建；有 → 覆盖标题 / 置顶 / 挂载 / 消息（模型保留本机选的）。
    ///
    /// 时间戳一律用远端的：sync_mtime 用本机时间的话，刚拉下来的对话会显得比远端新，下一轮又被推回去。
    /// 触发器会在写消息时把 sync_mtime 刷成当前时间，所以最后一步再写回远端值。
    ///
    /// 本机一个 AI 模型都没配时返回 `AppError::NotFound`：对话必须挂在某个模型上（外键）。
    pub fn import_ai_conversation_synced(&self, f: &AiConversationSyncFile) -> Result<(), AppError> {
        let mut conn = self.conn_lock()?;
        let tx = conn.transaction()?;

        let attached = note_uuids_to_ids_json(&tx, &f.attached_note_uuids)?;
        let scope_folder_id: Option<i64> = match f.scope_folder_uuid.as_deref() {
            Some(u) => tx
                .query_row("SELECT id FROM folders WHERE stable_uuid = ?1", [u], |r| r.get(0))
                .optional()?,
            None => None,
        };
        let preset_id: Option<i64> = match f.preset_uuid.as_deref() {
            Some(u) => tx
                .query_row(
                    "SELECT id FROM prompt_templates WHERE stable_uuid = ?1",
                    [u],
                    |r| r.get(0),
                )
                .optional()?,
            None => None,
        };

        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM ai_conversations WHERE stable_uuid = ?1",
                [&f.stable_id],
                |r| r.get(0),
            )
            .optional()?;

        let conv_id = match existing {
            Some(id) => {
                tx.execute(
                    "UPDATE ai_conversations SET title = ?1, is_pinned = ?2, attached_note_ids = ?3,
                         scope_folder_id = ?4, preset_id = ?5
                     WHERE id = ?6",
                    params![f.title, i64::from(f.is_pinned), attached, scope_folder_id, preset_id, id],
                )?;
                tx.execute("DELETE FROM ai_messages WHERE conversation_id = ?1", [id])?;
                id
            }
            None => {
                let model_id = pick_local_model(&tx, f.model.as_ref())?.ok_or_else(|| {
                    AppError::NotFound("本机还没有配置 AI 模型，先在「设置 → 模型服务」里添加一个".into())
                })?;
                tx.execute(
                    "INSERT INTO ai_conversations (stable_uuid, title, model_id, attached_note_ids,
                         scope_folder_id, preset_id, is_pinned, created_at, updated_at, sync_mtime)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        f.stable_id,
                        f.title,
                        model_id,
                        attached,
                        scope_folder_id,
                        preset_id,
                        i64::from(f.is_pinned),
                        f.created_at,
                        f.updated_at,
                        f.sync_mtime,
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };

        for m in &f.messages {
            let references = match &m.reference_note_uuids {
                Some(uuids) => Some(note_uuids_to_ids_json(&tx, uuids)?),
                None => m.references_json.clone(),
            };
            tx.execute(
                "INSERT INTO ai_messages (conversation_id, role, content, references_json,
                     skill_calls_json, turn_meta_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    conv_id,
                    m.role,
                    m.content,
                    references,
                    m.skill_calls_json,
                    m.turn_meta_json,
                    m.created_at,
                ],
            )?;
        }

        // 最后写回远端时间（上面的 UPDATE / INSERT 消息都会触发 sync_mtime = now）
        tx.execute(
            "UPDATE ai_conversations SET sync_mtime = ?1, updated_at = ?2 WHERE id = ?3",
            params![f.sync_mtime, f.updated_at, conv_id],
        )?;
        tx.execute(
            "DELETE FROM sync_tombstones WHERE kind = ?1 AND stable_uuid = ?2",
            params![TOMBSTONE_KIND_AI_CONVERSATION, f.stable_id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// 拉下来的新对话挂哪个模型：同服务商同模型名 → 默认模型 → 随便一个；一个都没有返回 None
fn pick_local_model(tx: &Transaction, hint: Option<&AiModelHint>) -> Result<Option<i64>, AppError> {
    if let Some(h) = hint {
        let same: Option<i64> = tx
            .query_row(
                "SELECT id FROM ai_models WHERE provider = ?1 AND model_id = ?2 ORDER BY is_default DESC, id LIMIT 1",
                params![h.provider, h.model_id],
                |r| r.get(0),
            )
            .optional()?;
        if same.is_some() {
            return Ok(same);
        }
    }
    Ok(tx
        .query_row(
            "SELECT id FROM ai_models ORDER BY is_default DESC, id LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::NoteInput;

    fn fresh_db() -> Database {
        Database::init(":memory:").expect("init :memory: 应成功（含完整迁移链）")
    }

    fn first_model(db: &Database) -> i64 {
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

    fn note(db: &Database, title: &str) -> i64 {
        db.create_note(&NoteInput {
            title: title.into(),
            content: "<p>x</p>".into(),
            folder_id: None,
        })
        .unwrap()
        .id
    }

    fn note_uuid(db: &Database, id: i64) -> String {
        let conn = db.conn_lock().unwrap();
        conn.query_row("SELECT stable_uuid FROM notes WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn new_conversation_gets_uuid_and_message_bumps_sync_mtime() {
        let db = fresh_db();
        let conv = db.create_ai_conversation("新对话", first_model(&db), None).unwrap();
        let list = db.list_ai_conversations_for_sync().unwrap();
        assert_eq!(list.len(), 1);
        let before = list[0].content_hash.clone();
        db.add_ai_message(conv.id, "user", "你好", None).unwrap();
        let after = db.list_ai_conversations_for_sync().unwrap();
        assert_eq!(after[0].message_count, 1);
        assert_ne!(after[0].content_hash, before, "加消息后指纹必须变");
    }

    #[test]
    fn delete_leaves_tombstone() {
        let db = fresh_db();
        let conv = db.create_ai_conversation("新对话", first_model(&db), None).unwrap();
        let uuid = db.list_ai_conversations_for_sync().unwrap()[0].stable_id.clone();
        db.delete_ai_conversation(conv.id).unwrap();
        let ts = db
            .list_sync_tombstones(TOMBSTONE_KIND_AI_CONVERSATION, "2000-01-01 00:00:00")
            .unwrap();
        assert_eq!(ts.len(), 1);
        assert_eq!(ts[0].0, uuid);
    }

    /// 导出 → 另一台设备导入 → 再导出：内容一致，摘要指纹一致（不会来回传）
    #[test]
    fn export_import_roundtrip_maps_note_refs_and_keeps_hash() {
        let a = fresh_db();
        let note_a = note(&a, "引用的笔记");
        let conv = a.create_ai_conversation("新对话", first_model(&a), None).unwrap();
        a.set_conversation_attached_notes(conv.id, &[note_a]).unwrap();
        a.add_ai_message(conv.id, "user", "问", None).unwrap();
        a.add_ai_message(conv.id, "assistant", "答", Some(&format!("[{}]", note_a)))
            .unwrap();
        a.rename_ai_conversation(conv.id, "标题").unwrap();
        let entry_a = a.list_ai_conversations_for_sync().unwrap().remove(0);
        let file = a.export_ai_conversation_for_sync(&entry_a.stable_id).unwrap().unwrap();
        let uuid = note_uuid(&a, note_a);
        assert_eq!(file.attached_note_uuids, vec![uuid.clone()]);
        assert_eq!(file.messages[1].reference_note_uuids, Some(vec![uuid.clone()]));

        // 另一台设备：先有同一篇笔记（同 uuid），再导入对话
        let b = fresh_db();
        first_model(&b);
        let nb = note(&b, "引用的笔记");
        {
            let conn = b.conn_lock().unwrap();
            conn.execute("UPDATE notes SET stable_uuid = ?1 WHERE id = ?2", params![uuid, nb])
                .unwrap();
        }
        b.import_ai_conversation_synced(&file).unwrap();
        let entry_b = b.list_ai_conversations_for_sync().unwrap().remove(0);
        assert_eq!(entry_b.content_hash, entry_a.content_hash, "两端拉齐后指纹要一致");
        let conv_b = b.list_ai_conversations().unwrap().remove(0);
        assert_eq!(conv_b.title, "标题");
        let msgs = b.list_ai_messages(conv_b.id).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].references.as_deref(), Some(format!("[{}]", nb).as_str()));
        let again = b.export_ai_conversation_for_sync(&entry_b.stable_id).unwrap().unwrap();
        assert_eq!(again.messages, file.messages);

        // 再导入一次（远端又更新了）：覆盖而不是重复
        b.import_ai_conversation_synced(&file).unwrap();
        assert_eq!(b.list_ai_conversations().unwrap().len(), 1);
        assert_eq!(b.list_ai_messages(conv_b.id).unwrap().len(), 2);
    }

    #[test]
    fn import_without_any_model_is_refused() {
        let db = fresh_db();
        {
            let conn = db.conn_lock().unwrap();
            conn.execute("DELETE FROM ai_models", []).unwrap();
        }
        let f = AiConversationSyncFile {
            version: AI_SYNC_FILE_VERSION,
            stable_id: "u-1".into(),
            title: "t".into(),
            is_pinned: false,
            created_at: "2026-12-24 10:00:00".into(),
            updated_at: "2026-12-24 10:00:00".into(),
            sync_mtime: "2026-12-24 10:00:00".into(),
            model: None,
            attached_note_uuids: vec![],
            scope_folder_uuid: None,
            preset_uuid: None,
            messages: vec![],
        };
        assert!(matches!(db.import_ai_conversation_synced(&f), Err(AppError::NotFound(_))));
    }
}
