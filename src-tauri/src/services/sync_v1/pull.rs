//! V1 拉取：远端 → 本地
//!
//! 流程：
//! 1. 读远端 manifest（首次 → 当无操作返回）
//! 2. 计算本地 manifest
//! 3. diff
//! 4. 对 to_pull：从 backend.get_note 拉 .md 文本 → 解析 title + body → upsert 到本地
//! 5. 对 to_delete_local：软删本地笔记（v1 不实际删，仅 set is_deleted=1）
//! 6. 冲突 (conflicts)：默认 last-write-wins（按 updated_at 较新者赢）。两种情况会把远端版本
//!    落到 `<app_data>/sync_conflicts/backend_<id>/<sid>_<ts>.md`，本地保持原样、等用户在设置页合并：
//!      a) 双方 updated_at 完全相同但内容 hash 不同（manifest diff 的 `conflicts` 集合，极小概率）
//!      b) T-S051：本地有未推送改动 + 远端也改了（to_pull 里 `is_divergence` 检测命中）
//!      c) 同 b，但本地修改时间更晚、落在 to_push 里（`conflicts::hold_two_sided_edits`）

use std::path::Path;

use tauri::{Emitter, Runtime};

use crate::database::Database;
use crate::error::AppError;
use crate::models::{NoteInput, SyncManifestV1, SyncPullResult};

use super::backend::SyncBackendImpl;
use super::manifest;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    backend_id: i64,
    phase: String, // "compute" | "diff" | "download" | "apply" | "done"
    current: usize,
    total: usize,
    message: String,
}

/// 远端没有 manifest.json 时给用户的说明。`root_files` 为 None = backend 不支持列举。
///
/// 快照归档（设置 → 同步 → 快照归档）往同一种 WebDAV 目录里放的是 `kb-sync-<设备>.zip(.enc)`，
/// 和多端同步的 manifest + notes/ 是两套互不相认的数据 —— 用户最常见的误会就是把两者当一回事。
pub(crate) fn explain_missing_manifest(root_files: Option<&[String]>) -> Option<String> {
    let files = match root_files {
        Some(f) => f,
        None => {
            return Some(
                "远端还没有多端同步数据（缺少 manifest.json）。请先在已有数据的设备上点一次「推送」，\
                 并确认两台设备填的是同一个同步地址 / 目录。"
                    .into(),
            )
        }
    };
    let snapshots: Vec<&str> = files
        .iter()
        .map(|s| s.as_str())
        .filter(|n| n.starts_with("kb-sync-") && (n.ends_with(".zip") || n.ends_with(".zip.enc")))
        .collect();
    if !snapshots.is_empty() {
        return Some(format!(
            "这个目录里只有「快照归档」的整包备份（{}），没有多端同步数据。两者是两套数据：\
             要恢复整包备份，请到电脑端「设置 → 同步 → 快照归档」拉取；\
             要开始多端同步，请先在已有数据的设备上用多端同步「推送」一次（建议换一个单独的目录）。",
            snapshots.join("、")
        ));
    }
    if files.is_empty() {
        return Some(
            "远端目录是空的，还没有任何设备推送过。请先在已有数据的设备上点一次「推送」；\
             如果电脑上已经推送过，请检查这里填的地址 / 目录是否和电脑上完全一致。"
                .into(),
        );
    }
    Some(
        "远端目录里没有多端同步数据（缺少 manifest.json），可能填错了目录。\
         请确认和已推送过的设备使用同一个同步地址 / 目录。"
            .into(),
    )
}

/// 「测试连接」成功后的追加检查：远端有没有多端同步数据。有 → `None`；没有 → 可读原因。
///
/// 测试连接只验证目录可达，填错一级目录 / 把快照归档目录当同步目录时照样「连接正常」，
/// 用户（群反馈：手机扫码导入后测试通过却拉不到）要等点了拉取才发现，这里提前说清楚。
pub fn remote_data_hint(backend: &dyn SyncBackendImpl) -> Result<Option<String>, AppError> {
    if backend.read_manifest()?.is_some() {
        return Ok(None);
    }
    // 列目录失败不影响结论（已确定没有 manifest），按「不支持列举」给通用说明
    let root_files = backend.list_root_files().unwrap_or(None);
    Ok(explain_missing_manifest(root_files.as_deref()))
}

/// 一次拉取要删的笔记至少这么多篇，才考虑「是不是删得太多」：小库删几篇很正常
const MASS_DELETE_MIN: usize = 20;
/// 超过本机笔记的这个比例（百分比）算批量删除
const MASS_DELETE_PERCENT: usize = 30;

/// 远端这次要求删除的数量是否异常，需要用户确认。
///
/// 另一台设备误删一大批、或者用空库 / 错误的库推了上去，本机拉取会跟着把笔记全移进回收站，
/// 回收站 30 天后自动清空就永久没了（2026-11-05 数据安全审查第 5 条）。
pub(crate) fn is_mass_delete(to_delete: usize, local_notes: usize) -> bool {
    to_delete >= MASS_DELETE_MIN && to_delete * 100 > local_notes * MASS_DELETE_PERCENT
}

/// `allow_mass_delete`：用户已确认跟着远端批量删除。自动同步一律传 false
#[allow(clippy::too_many_arguments)]
pub fn pull<R: Runtime, E: Emitter<R>>(
    db: &Database,
    backend_id: i64,
    backend: &dyn SyncBackendImpl,
    app_version: &str,
    device: &str,
    conflicts_dir: &Path,
    data_dir: &Path,
    emitter: &E,
    allow_mass_delete: bool,
) -> Result<SyncPullResult, AppError> {
    let mut result = SyncPullResult::default();
    let event_name = "sync_v1:progress";

    let _ = emitter.emit(
        event_name,
        ProgressEvent {
            backend_id,
            phase: "compute".into(),
            current: 0,
            total: 0,
            message: "拉取远端 manifest…".into(),
        },
    );
    let remote = match backend.read_manifest()? {
        Some(m) => m,
        None => {
            // 远端没有 manifest：本地什么都不动，但要告诉用户为什么"拉了个寂寞"。
            // 之前直接返回空成功，手机端显示「已是最新」，用户（群反馈：WebDAV 手机拉取失败）
            // 根本不知道是地址填错 / 电脑没推过 / 还是把快照归档的目录当成了同步目录。
            // 双向同步（先拉后推）只看 Err，不看 errors，首台设备首次同步不会被这条提示打断。
            let root_files = backend.list_root_files().unwrap_or_else(|e| {
                log::warn!("[sync_v1] backend {} 列远端根目录失败: {}", backend_id, e);
                None
            });
            if let Some(msg) = explain_missing_manifest(root_files.as_deref()) {
                result.errors.push(msg);
            }
            return Ok(result);
        }
    };

    // manifest 格式版本检查（向后兼容闸门）：
    // 远端 manifest 版本高于本端能理解的 → 说明对端用的是更新版应用，格式可能新增/改变了字段语义。
    // 用旧逻辑硬解析可能悄悄丢字段、甚至把远端数据错误地应用到本地（比 pull 失败更糟）。
    // 处理：不动本地任何数据，直接返回一条 errors 提示用户升级（前端会 modal.warning 弹出来）。
    // 反向（远端版本更低）是正常的向后兼容场景，照常处理。
    if remote.manifest_version > SyncManifestV1::VERSION {
        log::warn!(
            "[sync_v1] backend {} 远端 manifest 版本 {} 高于本端支持的 {}，跳过本次 pull",
            backend_id,
            remote.manifest_version,
            SyncManifestV1::VERSION
        );
        result.errors.push(format!(
            "远端同步数据的格式版本（v{}）高于当前应用支持的版本（v{}）。\
             本次拉取已跳过以免损坏本地数据 —— 请先把本机应用升级到最新版本再同步。",
            remote.manifest_version,
            SyncManifestV1::VERSION
        ));
        return Ok(result);
    }

    // hash 算法兼容性检查（v1 → v2 升级）：
    // 远端 manifest 不带 hash_algo（旧客户端写的）且有内容 → 当前的 v2 公式与远端不一致，
    // diff 会把所有笔记误判为变更。处理：清空本机 sync_remote_state（防止误判跳过），
    // 本次 pull 直接退出；下次 push 会把本地全部笔记当作首次推送，写出 v2 格式 manifest 完成升级。
    if !remote.entries.is_empty()
        && remote.hash_algo.as_deref() != Some(SyncManifestV1::HASH_ALGO_V2)
    {
        log::warn!(
            "[sync_v1] backend {} 远端 manifest 用旧 hash 算法 ({:?})，跳过本次 pull 并清空本地 sync_remote_state；下次 push 将全量重传升级到 v2",
            backend_id,
            remote.hash_algo
        );
        let cleared = db.clear_remote_state_for_backend(backend_id)?;
        log::info!("[sync_v1] 已清空 {} 条 sync_remote_state（backend {}）", cleared, backend_id);
        // P2-a：之前直接 return 空 result → 前端弹"拉取完成：下载 0 / 冲突 0"像"已是最新"，
        // 用户无从得知"远端还是旧格式、必须 push 一次才能升级"。塞一条 errors 提示，
        // 让前端 modal.warning 弹出来引导用户（push 端遇旧 manifest 会自愈，pull 端不会）。
        result.errors.push(
            "远端 manifest 仍是旧版本格式（hash 算法 v1）。本次拉取已跳过 —— 请点「推送」或「后台同步」一次，会自动把远端升级到新格式，之后拉取即恢复正常。".into(),
        );
        return Ok(result);
    }

    // T-S014：vault meta 跨端同步
    // - 远端有 + 本机无 → 导入（用户用相同密码可解锁）
    // - 远端有 + 本机有 + salt 不同 → 警告（加密笔记会跳过同步，普通笔记照常）
    // - 远端有 + 本机有 + salt 相同 → 一致，加密笔记可互通
    // - 远端无 → 不处理
    let remote_vault_compatible = match remote.vault.as_ref() {
        None => false, // 远端没设置 vault → 加密笔记无法跨端
        Some(meta) => {
            match crate::services::vault::VaultService::import_meta_if_not_set(db, meta) {
                Ok(true) => {
                    log::info!(
                        "[sync_v1] 本机 vault 从远端 manifest 导入 salt+verifier（首次同步加密笔记）"
                    );
                    true
                }
                Ok(false) => {
                    // 本机已有，比对 salt
                    match crate::services::vault::VaultService::meta_matches(db, meta) {
                        Ok(true) => true,
                        Ok(false) => {
                            log::warn!(
                                "[sync_v1] 远端 vault salt 与本机不同，加密笔记不参与本次同步"
                            );
                            false
                        }
                        Err(e) => {
                            log::warn!("[sync_v1] vault meta 比对失败 {}: 加密笔记跳过", e);
                            false
                        }
                    }
                }
                Err(e) => {
                    log::warn!("[sync_v1] 导入远端 vault meta 失败: {}（加密笔记跳过）", e);
                    false
                }
            }
        }
    };

    // v73：升级后第一次同步，先把本地与远端同名同位置的文件夹配成同一个 uuid，再算本地 manifest
    super::folder_sync::adopt_remote_folder_ids(db, &remote.folders)?;
    let mut local = manifest::compute_local_manifest(db, app_version, device)?;
    // 临时打开的外部 .md 默认不同步（同 push）：远端的旧副本不拉回来盖本地
    let local_scratch = manifest::exclude_local_scratch(db, &mut local);

    let _ = emitter.emit(
        event_name,
        ProgressEvent {
            backend_id,
            phase: "diff".into(),
            current: 0,
            total: 0,
            message: "对比本地…".into(),
        },
    );
    let mut diff = manifest::diff_manifests(&local, &remote);
    if !crate::services::scratch_policy::get(db).sync {
        diff.drop_scratch(&local, &local_scratch);
    }

    // 本地较新、但远端相对上次同步也改过的：以前当「本地较新」静默跳过，用户看到的是
    // 「已是最新」、内容却和另一端不一样。现在把远端版本落冲突文件，计入冲突数
    let held = super::conflicts::hold_two_sided_edits(
        db,
        backend_id,
        backend,
        &remote,
        &mut diff.to_push,
        conflicts_dir,
        &mut result.errors,
    )?;
    result.conflicts += held.len();

    // 修老版本留下的时间失真：内容一致的笔记 diff 会跳过，只能在这里单独对齐，见 stale_synced_note_times
    for (stable_id, remote_ts) in manifest::stale_synced_note_times(&local, &remote) {
        let repaired = db
            .get_note_id_by_stable_uuid(&stable_id)
            .and_then(|id| match id {
                Some(id) => db.repair_note_synced_updated_at(id, &remote_ts),
                None => Ok(false),
            });
        if let Err(e) = repaired {
            log::warn!("[sync_v1] 对齐笔记 {} 修改时间失败: {}", stable_id, e);
        }
    }

    // v73：文件夹先于笔记落库 —— 下面拉笔记时按 folder_uuid 找文件夹，找不到才按路径补建
    super::folder_sync::apply_pulled_folders(db, &diff.folders_to_pull, &mut result);

    // ── T-S024：附件下载阶段（先于笔记 entry pull，让笔记内容拉下来时附件已就位）
    //
    // 流程：
    //   远端 manifest.attachments - 本地 unique hashes → 差集要下载
    //   下载内容写到 {prefix}kb_assets/sync_in/<hash>.<ext>（dev/prod 目录前缀对齐）
    //
    // 路径还原说明：pull 端的笔记 .md 里可能引用 `kb_assets/images/xxx.png` 等原始路径，
    // 但拉到的实际文件落在 sync_in/ → 编辑器/渲染器需要做 hash 反查 fallback。
    // 这是后续 UI 任务（不在 T-S024 范围），现阶段保证字节到达本地即可。
    let local_hashes: std::collections::HashSet<String> = db
        .list_all_unique_attachments()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.sha256_hex)
        .collect();
    let to_download: Vec<&crate::models::AttachmentEntry> = remote
        .attachments
        .iter()
        .filter(|a| !local_hashes.contains(&a.hash))
        .collect();
    let total_dl = to_download.len();
    if total_dl > 0 {
        let assets_prefix = if cfg!(debug_assertions) {
            "dev-kb_assets"
        } else {
            "kb_assets"
        };
        let sync_in_dir = data_dir.join(assets_prefix).join("sync_in");
        if let Err(e) = std::fs::create_dir_all(&sync_in_dir) {
            log::warn!("[sync_v1] 创建 sync_in 目录失败 ({}): {}", sync_in_dir.display(), e);
        }

        for (idx, att) in to_download.iter().enumerate() {
            let _ = emitter.emit(
                event_name,
                ProgressEvent {
                    backend_id,
                    phase: "attachments".into(),
                    current: idx + 1,
                    total: total_dl,
                    message: format!(
                        "下载附件 {} ({} bytes)",
                        super::short_hash(&att.hash),
                        att.size
                    ),
                },
            );

            match backend.get_attachment(&att.hash) {
                Ok(Some(bytes)) => {
                    // 1) 总是落一份 sync_in/<hash>.<ext>（CAS 镜像，下次同步前的快取）
                    let ext = att.ext.as_deref().unwrap_or("bin");
                    let mirror = sync_in_dir.join(format!("{}.{}", att.hash, ext));
                    if let Err(e) = std::fs::write(&mirror, &bytes) {
                        result
                            .errors
                            .push(format!("写入附件 {} 失败: {}", mirror.display(), e));
                        continue;
                    }
                    result.attachments_downloaded += 1;

                    // 2) Bug 9：按 manifest 携带的 paths 把字节还原到原相对路径，让笔记里
                    //    kb-asset://kb_assets/images/... 引用能命中。同 hash 多 path 全部还原。
                    //    旧 manifest 不带 paths → 不还原（向后兼容；下次写端 push 后下次 pull 才修上）。
                    for rel in &att.paths {
                        // 防御：拒绝绝对路径 / 路径穿越（manifest 来自其他端，不能完全信任）
                        if rel.is_empty()
                            || rel.starts_with('/')
                            || rel.starts_with('\\')
                            || rel.contains("..")
                            || rel.contains(":\\")
                            || rel.contains(":/")
                        {
                            result.errors.push(format!(
                                "拒绝可疑附件路径 {} (hash {})",
                                rel,
                                super::short_hash(&att.hash)
                            ));
                            continue;
                        }
                        let target = data_dir.join(rel);
                        // 已存在且字节相同 → 跳过（避免覆盖用户本地版本，也减少 IO）
                        if target.exists() {
                            if let Ok(existing) = std::fs::read(&target) {
                                if existing == bytes {
                                    continue;
                                }
                            }
                        }
                        if let Some(parent) = target.parent() {
                            if let Err(e) = std::fs::create_dir_all(parent) {
                                result.errors.push(format!(
                                    "创建附件目录失败 {}: {}",
                                    parent.display(),
                                    e
                                ));
                                continue;
                            }
                        }
                        // 写盘后无须立刻 upsert note_attachments —— 下次 push 前 scan_all_active_notes
                        // 会扫到引用这条 path 的笔记（因为 attachment_scan_at 此时落后于 updated_at），
                        // 自动 upsert 进 note_attachments。这样避免 pull 端额外猜测哪条笔记引用了它。
                        if let Err(e) = std::fs::write(&target, &bytes) {
                            result.errors.push(format!(
                                "还原附件到 {} 失败: {}",
                                target.display(),
                                e
                            ));
                        }
                    }
                }
                Ok(None) => result.errors.push(format!(
                    "远端 manifest 有附件 {} 但 get_attachment 返回空",
                    super::short_hash(&att.hash)
                )),
                Err(e) => result.errors.push(format!(
                    "下载附件 {} 失败: {}",
                    super::short_hash(&att.hash),
                    e
                )),
            }
        }
    }

    // T-S051: 分歧检测准备数据
    //  - local_hash_by_uuid：本地每条笔记的当前内容 hash（用 stable_uuid 索引）
    //  - remote_states：本地与该 backend 的同步状态（含 last_synced_hash = 上次同步时的内容 hash）
    // 若一条笔记在 to_pull 里（远端较新），但本地当前 hash 已偏离 last_synced（说明本地也改过了），
    // 且与远端 hash 也不同 → 双方各改各的 → 不静默覆盖本地，而是把远端版本落冲突文件等用户合并。
    let local_hash_by_uuid: std::collections::HashMap<&str, &str> = local
        .entries
        .iter()
        .map(|e| (e.stable_id.as_str(), e.content_hash.as_str()))
        .collect();
    // 方案 C：本地每条笔记当前的 updated_at（按 stable_uuid 索引）——
    // pull 据此判断要不要用远端标签覆盖本地（本地标签较新时不覆盖，见 should_overwrite_tags）
    let local_updated_at_by_uuid: std::collections::HashMap<&str, &str> = local
        .entries
        .iter()
        .map(|e| (e.stable_id.as_str(), e.updated_at.as_str()))
        .collect();
    // 本地每条笔记的文件夹和移动时间：拉内容时若本地移动得更晚，保留本地位置
    let local_folder_by_uuid: std::collections::HashMap<&str, (&str, Option<&str>)> = local
        .entries
        .iter()
        .map(|e| {
            (
                e.stable_id.as_str(),
                (e.folder_path.as_str(), e.folder_moved_at.as_deref()),
            )
        })
        .collect();
    let remote_states = db.list_remote_state(backend_id)?;

    // ── 处理 to_pull（远端独有 / 远端较新）
    // manifest 登记了但远端 .md 不存在的条目：(stable_id, 当时的 content_hash)，收尾时从远端 manifest 摘掉
    let mut dangling: Vec<(String, String)> = Vec::new();
    let total_pull = diff.to_pull.len();
    for (idx, entry) in diff.to_pull.iter().enumerate() {
        let _ = emitter.emit(
            event_name,
            ProgressEvent {
                backend_id,
                phase: "download".into(),
                current: idx + 1,
                total: total_pull,
                message: format!("下载 {}", entry.title),
            },
        );
        let body = match backend.get_note(&entry.remote_path)? {
            Some(s) => s,
            None => {
                // 只报一次：收尾时把这条从远端 manifest 摘掉（drop_dangling_from_remote），
                // 持有这篇笔记的设备下次 push 会当成「仅本地有」重新上传
                result.errors.push(format!(
                    "云端缺少「{}」的正文文件（{}），已从云端清单移除；有这篇笔记的设备下次同步会自动补传",
                    entry.title, entry.remote_path
                ));
                dangling.push((entry.stable_id.clone(), entry.content_hash.clone()));
                continue;
            }
        };
        let (folder_path, keep_local_folder) =
            match local_folder_by_uuid.get(entry.stable_id.as_str()) {
                Some(&(path, moved_at))
                    if super::manifest::folder_move_is_newer(
                        moved_at,
                        entry.folder_moved_at.as_deref(),
                    ) =>
                {
                    (path, true)
                }
                _ => (entry.folder_path.as_str(), false),
            };
        let folder_id = resolve_pulled_note_folder(
            db,
            folder_path,
            if keep_local_folder { None } else { entry.folder_uuid.as_deref() },
        )?;
        // 用了远端位置：移动时间也照远端记，见 set_note_folder_moved_at
        let restore_folder_moved_at = |local_id: i64, errors: &mut Vec<String>| {
            if keep_local_folder {
                return;
            }
            if let Err(e) = db.set_note_folder_moved_at(local_id, entry.folder_moved_at.as_deref()) {
                errors.push(format!("对齐文件夹移动时间失败 {}: {}", entry.title, e));
            }
        };

        // T-S014：加密笔记走密文 upsert 分支
        if entry.encrypted {
            if !remote_vault_compatible {
                // 计入 encrypted_skipped 让前端给用户弹提示（之前只 warn 日志，用户毫无感知 →
                // 误以为加密笔记也同步了，实则被静默跳过 / 多端 vault salt 不一致永远互不可见）
                result.encrypted_skipped += 1;
                log::warn!(
                    "[sync_v1] 跳过加密笔记 {}（vault meta 不匹配或缺失）",
                    entry.title
                );
                continue;
            }
            // P0-5：加密笔记也做分歧检测 —— 本地有未推送改动且与远端各不相同 →
            // 不静默用远端密文覆盖本地，落冲突文件保留本地。加密笔记冲突在 UI 上
            // 只能"忽略"（密文不可合并），但至少本地这次编辑不会被悄悄冲掉。
            if let Some(local_id) = db.get_note_id_by_stable_uuid(&entry.stable_id)? {
                let diverged = is_divergence(
                    local_hash_by_uuid.get(entry.stable_id.as_str()).copied(),
                    remote_states.get(&local_id).map(|s| s.last_synced_hash.as_str()),
                    &entry.content_hash,
                );
                if diverged {
                    match super::conflicts::write_conflict_file(
                        conflicts_dir,
                        &entry.stable_id,
                        &body,
                        Some(&entry.content_hash),
                    ) {
                        Ok(_) => {
                            result.conflicts += 1;
                            log::warn!(
                                "[sync_v1] 加密笔记 {} 本地/远端各改各的，已落冲突文件，本地保留（密文不可合并，请在设置页处理）",
                                entry.title
                            );
                        }
                        Err(e) => result
                            .errors
                            .push(format!("写加密冲突文件失败 ({}): {}", entry.title, e)),
                    }
                    continue;
                }
            }
            use base64::Engine as _;
            let blob = match base64::engine::general_purpose::STANDARD.decode(body.as_bytes()) {
                Ok(b) => b,
                Err(e) => {
                    result.errors.push(format!(
                        "加密笔记 {} base64 解码失败: {}",
                        entry.title, e
                    ));
                    continue;
                }
            };
            match db.upsert_encrypted_note_with_uuid(
                &entry.stable_id,
                &entry.title,
                &blob,
                folder_id,
            ) {
                Ok(local_id) => {
                    result.downloaded += 1;
                    restore_folder_moved_at(local_id, &mut result.errors);
                    // upsert 会把时间写成「现在」，被动接收的版本要用远端时间（同 update_note_synced）
                    if let Err(e) = db.set_note_synced_times(
                        local_id,
                        &entry.updated_at,
                        entry.created_at.as_deref(),
                    ) {
                        result
                            .errors
                            .push(format!("对齐加密笔记时间失败 {}: {}", entry.title, e));
                    }
                    if let Err(e) = db.upsert_remote_state(
                        backend_id,
                        local_id,
                        &entry.remote_path,
                        &entry.content_hash,
                        &entry.updated_at,
                        false,
                    ) {
                        result
                            .errors
                            .push(format!("upsert sync_remote_state 失败: {}", e));
                    }
                }
                Err(e) => result
                    .errors
                    .push(format!("写入加密笔记失败 {}: {}", entry.title, e)),
            }
            continue;
        }

        // 非加密笔记：原 markdown 路径（解析 front-matter / 兼容旧 # 标题格式）
        let (title, content) = super::note_md::parse_note_md(&body, &entry.title);
        let input = NoteInput {
            title,
            content,
            folder_id,
        };

        // T-S011：entry.stable_id 现在是 UUID（v36）。先按 stable_uuid 查本地 → 决定 update/create
        let local_id_for_state = match db.get_note_id_by_stable_uuid(&entry.stable_id)? {
            Some(local_id) => {
                // T-S051: 分歧检测 —— 本地有未推送改动且与远端各不相同 → 不覆盖，落冲突文件保留本地
                let diverged = is_divergence(
                    local_hash_by_uuid.get(entry.stable_id.as_str()).copied(),
                    remote_states.get(&local_id).map(|s| s.last_synced_hash.as_str()),
                    &entry.content_hash,
                );
                if diverged {
                    match super::conflicts::write_conflict_file(
                        conflicts_dir,
                        &entry.stable_id,
                        &body,
                        Some(&entry.content_hash),
                    ) {
                        Ok(_) => {
                            result.conflicts += 1;
                            log::warn!(
                                "[sync_v1] 笔记 {} 本地/远端各改各的，已把远端版本落冲突文件，本地保留（等用户在设置页解决）",
                                entry.title
                            );
                        }
                        Err(e) => result
                            .errors
                            .push(format!("写冲突文件失败 ({}): {}", entry.title, e)),
                    }
                    continue; // 不 update_note、不 upsert_remote_state → 保留本地，等用户在设置页解决
                }
                // 远端内容即将盖掉本地这一版，先留个底。
                //
                // 这是最该有快照的场景：用户什么都没做，一次 pull 就把本地内容换了。
                // 走 capture_auto（带时间窗节流）而不是强制写入 —— 节流在这里语义正好：
                // 一个窗口内第一次覆盖留下的是**用户自己的版本**，后面几次留的只是
                // "已经被远端覆盖过的版本"，价值低得多。
                crate::services::snapshot::capture_auto(db, local_id);

                // pull 是被动接收 → updated_at 用远端 entry 的值，不冒泡到 now（修同步震荡 / 时间失真）
                match db.update_note_synced(local_id, &input, &entry.updated_at) {
                    Ok(_) => {
                        // 把"每日笔记"标记对齐到远端 manifest entry（远端是日记本地不是 → 恢复；反之则清）
                        if let Err(e) = db.sync_note_daily_state(
                            local_id,
                            entry.is_daily,
                            entry.daily_date.as_deref(),
                        ) {
                            result
                                .errors
                                .push(format!("对齐日记标记失败 {}: {}", entry.title, e));
                        }
                        // 把"隐藏"标记对齐（仅单向：远端隐藏 → 本地也隐藏，避免隐藏笔记在新端变可见）
                        if let Err(e) = db.sync_note_hidden_state(local_id, entry.is_hidden) {
                            result
                                .errors
                                .push(format!("对齐隐藏标记失败 {}: {}", entry.title, e));
                        }
                        // 临时笔记标记：电脑上临时打开的 .md 不该在别的端进主列表；
                        // 转正也要能传过来 —— 按 updated_at 决定听谁的
                        let local_ua = local_updated_at_by_uuid
                            .get(entry.stable_id.as_str())
                            .copied();
                        if let Some(flag) = super::manifest::scratch_flag_to_apply(
                            entry.is_scratch,
                            &entry.updated_at,
                            local_ua,
                        ) {
                            if let Err(e) = db.sync_note_scratch_state(local_id, flag) {
                                result
                                    .errors
                                    .push(format!("对齐临时笔记标记失败 {}: {}", entry.title, e));
                            }
                        }
                        // 对齐笔记类型（白板 ↔ 普通笔记）。不对齐的话，别的设备上画的白板
                        // 拉到本机会被当成 Markdown 笔记打开 —— 满屏 JSON，一保存画布就没了。
                        if let Err(e) = crate::services::whiteboard::sync_note_type(
                            db,
                            local_id,
                            entry.note_type.as_deref().unwrap_or(crate::models::note_type::MARKDOWN),
                            &input.content,
                        ) {
                            result
                                .errors
                                .push(format!("对齐笔记类型失败 {}: {}", entry.title, e));
                        }
                        // Bug 12a：按 name 替换本地 tag 关联。Option 区分新旧客户端：
                        //   None → 旧 manifest 没此字段 / 加密笔记 / tombstone → 不动
                        //   Some(_) → 替换（含 Some(vec![]) → 清空，让"用户在另一端删空标签"也能跨端传播）
                        // 方案 C：仅当远端 entry 不旧于本地时才覆盖标签（should_overwrite_tags）——
                        // 本地标签较新时保留本地，不被远端旧标签回滚（P0-1）。
                        if let Some(tag_names) = entry.tags.as_ref() {
                            let local_ua = local_updated_at_by_uuid
                                .get(entry.stable_id.as_str())
                                .copied();
                            if should_overwrite_tags(&entry.updated_at, local_ua) {
                                if let Err(e) = db.sync_note_tags(local_id, tag_names) {
                                    result
                                        .errors
                                        .push(format!("对齐标签失败 {}: {}", entry.title, e));
                                }
                            }
                        }
                        Some(local_id)
                    }
                    Err(e) => {
                        result
                            .errors
                            .push(format!("更新本地笔记失败 {}: {}", entry.title, e));
                        None
                    }
                }
            }
            None => {
                // 本地没有 → 用远端 UUID 创建（保持多端 ID 稳定）+ 透传 is_daily/daily_date/is_hidden
                // （否则拉来的日记变普通笔记 → get_or_create_daily 反复新建；隐藏笔记拉到对端变可见）
                match db.create_note_with_uuid(
                    &input,
                    &entry.stable_id,
                    entry.is_daily,
                    entry.daily_date.as_deref(),
                    entry.is_hidden,
                ) {
                    Ok(n) => {
                        // 临时笔记：建出来默认是普通笔记，这里补标记
                        if entry.is_scratch {
                            if let Err(e) = db.sync_note_scratch_state(n.id, true) {
                                result
                                    .errors
                                    .push(format!("新建笔记设置临时标记失败 {}: {}", entry.title, e));
                            }
                        }
                        // Bug 12a：新建笔记同步标签（旧 manifest tags=None → 跳过）
                        if let Some(tag_names) = entry.tags.as_ref() {
                            if let Err(e) = db.sync_note_tags(n.id, tag_names) {
                                result
                                    .errors
                                    .push(format!("新建笔记设置标签失败 {}: {}", entry.title, e));
                            }
                        }
                        // 白板要在这里补上类型标记：create_note_with_uuid 建出来的一律是
                        // markdown（默认值），不补的话新端点开就是一坨 Excalidraw JSON
                        if let Some(nt) = entry.note_type.as_deref() {
                            if let Err(e) = crate::services::whiteboard::sync_note_type(
                                db,
                                n.id,
                                nt,
                                &input.content,
                            ) {
                                result
                                    .errors
                                    .push(format!("新建笔记设置类型失败 {}: {}", entry.title, e));
                            }
                        }
                        // 放在最后：前面设标签 / 类型的步骤可能再碰 updated_at
                        if let Err(e) = db.set_note_synced_times(
                            n.id,
                            &entry.updated_at,
                            entry.created_at.as_deref(),
                        ) {
                            result
                                .errors
                                .push(format!("新建笔记对齐时间失败 {}: {}", entry.title, e));
                        }
                        Some(n.id)
                    }
                    Err(e) => {
                        result
                            .errors
                            .push(format!("新建本地笔记失败 {}: {}", entry.title, e));
                        None
                    }
                }
            }
        };

        if let Some(local_id) = local_id_for_state {
            result.downloaded += 1;
            restore_folder_moved_at(local_id, &mut result.errors);
            if let Err(e) = db.upsert_remote_state(
                backend_id,
                local_id,
                &entry.remote_path,
                &entry.content_hash,
                &entry.updated_at,
                false,
            ) {
                result
                    .errors
                    .push(format!("upsert sync_remote_state 失败: {}", e));
            }
            // 反链 pull 后重建：原本只有"前端 handleSave"才会触发 sync_note_links，
            // 新端 pull 完笔记不打开就拿不到反向链接。这里立刻按 content 重新解析
            // [[wiki]] 写 note_links 表，让反链面板第一次打开就准确。
            // 失败只记 warn 不影响主流程（反链数据可由用户编辑保存自愈）。
            //
            // 白板要先把画布文字抽出来再解析：它的 content 是 Excalidraw JSON，
            // 直接跑正则会掺进属性名和 JSON 转义，解析出的链接不可靠。
            let link_text = crate::services::whiteboard::text_for_indexing(
                entry.note_type.as_deref().unwrap_or(crate::models::note_type::MARKDOWN),
                &input.content,
            );
            if let Err(e) = db.rebuild_note_links_from_content(local_id, &link_text) {
                log::warn!("[sync_v1] 重建反链失败 {}: {}", entry.title, e);
            }
        }
    }

    // ── 处理 to_delete_local（远端 tombstone）
    // 先挑出真正要删的，数量异常时整批暂停（一条都不删），等用户确认
    let mut deletions: Vec<(&crate::models::ManifestEntry, i64)> =
        Vec::with_capacity(diff.to_delete_local.len());
    for entry in &diff.to_delete_local {
        // T-S011：按 stable_uuid 找本地 id，没找到说明本地本就没有此笔记，跳过
        let local_id = match db.get_note_id_by_stable_uuid(&entry.stable_id)? {
            Some(id) => id,
            None => continue,
        };
        // P0：远端删除前先看本地有没有"未推送的新编辑"。有 → 本地编辑比这次远端删除更值得保留，
        // 不软删（edit-wins）：本地保持原样，下次 push 时这条非 tombstone + hash 已变 → 重新推到
        // 远端（相当于本地编辑复活被删的笔记）。此处不更新 remote_state，保持"本地有改动待推"状态。
        if local_has_unpushed_change(
            local_hash_by_uuid.get(entry.stable_id.as_str()).copied(),
            remote_states.get(&local_id).map(|s| s.last_synced_hash.as_str()),
        ) {
            log::warn!(
                "[sync_v1] 远端已删除笔记 {} 但本地有未推送改动 → 保留本地（edit-wins），下次 push 将重新上传",
                entry.title
            );
            continue;
        }
        deletions.push((entry, local_id));
    }
    result.local_notes = db.count_notes_active().unwrap_or(0);
    if !allow_mass_delete && is_mass_delete(deletions.len(), result.local_notes) {
        // 不更新 remote_state：下次拉取还会算出这批删除，用户确认后再执行
        log::warn!(
            "[sync_v1] 远端要求删除 {} 篇（本机 {} 篇），数量异常，已暂停等待用户确认",
            deletions.len(),
            result.local_notes
        );
        result.deletions_held = deletions.len();
        deletions.clear();
    }
    for (entry, local_id) in deletions {
        match db.soft_delete_note(local_id) {
            Ok(true) => {
                result.deleted_local += 1;
                let _ = db.upsert_remote_state(
                    backend_id,
                    local_id,
                    &entry.remote_path,
                    &entry.content_hash,
                    &entry.updated_at,
                    true,
                );
            }
            Ok(false) => {} // 本地已没有
            Err(e) => result
                .errors
                .push(format!("软删本地失败 {}: {}", entry.title, e)),
        }
    }

    // ── 同日多篇日记合并
    // 两台设备各自建了当天日记 → 上面"本地没有就新建"会让本地出现两篇同日日记。
    // 放在 tombstone 处理之后：对端已经合并、删掉的那篇这时已跟着软删，不会再被追加一遍。
    match crate::services::daily_import::DailyImportService::merge_duplicate_dailies(db) {
        Ok(n) if n > 0 => log::info!("[sync_v1] 合并同日日记，{} 篇移入回收站", n),
        Ok(_) => {}
        Err(e) => result.errors.push(format!("合并同日日记失败: {}", e)),
    }

    // ── 处理 conflicts（updated_at 相同但 hash 不同）
    for pair in &diff.conflicts {
        result.conflicts += 1;
        // 把远端版本落地到 sync_conflicts/，让用户在设置页手动选
        match backend.get_note(&pair.remote.remote_path) {
            Ok(Some(remote_body)) => {
                if let Err(e) = super::conflicts::write_conflict_file(
                    conflicts_dir,
                    &pair.remote.stable_id,
                    &remote_body,
                    Some(&pair.remote.content_hash),
                ) {
                    result.errors.push(format!("写冲突文件失败: {}", e));
                }
            }
            Ok(None) => {}
            Err(e) => result.errors.push(format!("拉远端冲突文件失败: {}", e)),
        }
    }

    // ── Bug 12b：projects / task_categories / tasks 三组的 pull
    //
    // 顺序很重要：
    //   1) task_categories  — tasks 可能引用 category_id
    //   2) projects         — tasks 可能引用 project_id
    //   3) tasks            — 引用以上 + 可能引用 parent_task_id（同批，按 uuid 解析两遍）
    //
    // 整体策略：上面 diff_manifests 已经按 last-write-wins 把要 pull 的条目筛进
    // diff.projects_to_pull / tasks_to_pull / task_categories_to_pull。
    // 这里只负责把每条远端 entry 实际落到本地（create or update）。
    apply_pulled_task_categories(db, &diff.task_categories_to_pull, &mut result);
    apply_pulled_projects(db, &diff.projects_to_pull, &mut result);
    apply_pulled_tasks(db, &diff.tasks_to_pull, &mut result);

    // v72：卡片在笔记之后（note_uuid 要能解析）、复习记录之前（记录要挂到卡片上）
    use super::content_sync as cs;
    cs::apply_pulled_cards(db, &diff.cards_to_pull, &mut result);
    cs::apply_pulled_card_logs(db, &diff.card_logs_to_pull, &mut result);
    cs::apply_pulled_prompts(db, &diff.prompts_to_pull, &mut result);
    cs::apply_pulled_note_templates(db, &diff.note_templates_to_pull, &mut result);
    // v75：AI 对话放在笔记 / 文件夹 / 提示词之后：挂载的笔记、限定的文件夹、角色预设要能按 uuid 找到
    super::ai_sync::apply_pulled(db, backend, &diff.ai_conversations_to_pull, &mut result);

    if !dangling.is_empty() {
        drop_dangling_from_remote(backend, &dangling, &mut result);
    }

    db.touch_sync_backend_pull(backend_id)?;

    // 拉取走的是主连接，data_version 轮询（见 lib.rs start_db_change_watcher）感知不到；
    // 借同一个事件让前端把笔记 / 文件夹 / 标签 / 待办都重拉一遍。以前各个同步入口只刷新笔记列表，
    // 拉下来的文件夹要切走再切回才显示；手动、自动、局域网同步都走这里，一处补齐
    let _ = emitter.emit("db:external-changed", ());

    let _ = emitter.emit(
        event_name,
        ProgressEvent {
            backend_id,
            phase: "done".into(),
            current: 0,
            total: 0,
            message: format!(
                "拉取完成: 下载 {} / 删本地 {} / 冲突 {} / 错误 {}",
                result.downloaded,
                result.deleted_local,
                result.conflicts,
                result.errors.len()
            ),
        },
    );

    Ok(result)
}

/// 把 pull 时发现的悬空条目（manifest 登记了、.md 不存在）从远端 manifest 摘掉。
///
/// 重新读一次远端再摘：pull 期间别的设备可能补传了新版本，`drop_dangling_entries` 只摘 hash 未变的。
/// 不做 push 那样的写后重读校验：这里和别的设备并发写 manifest 时，最坏是吞掉对方刚写进的条目，
/// 而对方下次 push 会当成「仅本地有」再写回来 —— 与摘悬空条目本身同一套自愈路径。
fn drop_dangling_from_remote(
    backend: &dyn SyncBackendImpl,
    dangling: &[(String, String)],
    result: &mut SyncPullResult,
) {
    let mut remote = match backend.read_manifest() {
        Ok(Some(m)) => m,
        Ok(None) => return,
        Err(e) => {
            result.errors.push(format!("清理云端清单失败（读取）: {}", e));
            return;
        }
    };
    let dropped = super::manifest::drop_dangling_entries(&mut remote, dangling);
    if dropped == 0 {
        return;
    }
    remote.generated_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    match backend.write_manifest(&remote) {
        Ok(()) => log::warn!("[sync_v1] 已从远端 manifest 摘掉 {} 条缺 .md 的悬空条目", dropped),
        Err(e) => result.errors.push(format!("清理云端清单失败（写入）: {}", e)),
    }
}

/// pull → 任务分类：远端独有 → create_with_uuid；双方都有 → update_synced（按 name 等字段对齐）。
fn apply_pulled_task_categories(
    db: &Database,
    entries: &[crate::models::TaskCategoryManifestEntry],
    result: &mut SyncPullResult,
) {
    for e in entries {
        let icon_ref = e.icon.as_deref();
        match db.get_task_category_id_by_stable_uuid(&e.stable_id) {
            Ok(Some(local_id)) => {
                if let Err(err) =
                    db.update_task_category_synced(local_id, &e.name, &e.color, icon_ref, e.sort_order)
                {
                    result
                        .errors
                        .push(format!("更新本地任务分类 {} 失败: {}", e.name, err));
                }
            }
            Ok(None) => {
                if let Err(err) = db.create_task_category_with_uuid(
                    &e.stable_id,
                    &e.name,
                    &e.color,
                    icon_ref,
                    e.sort_order,
                ) {
                    result
                        .errors
                        .push(format!("创建本地任务分类 {} 失败: {}", e.name, err));
                }
            }
            Err(err) => result
                .errors
                .push(format!("查任务分类 UUID 失败 {}: {}", e.name, err)),
        }
    }

    // 第二轮挂父子关系：父分类可能在本批里才刚建出来，第一轮建的时候还查不到
    for e in entries {
        let Ok(Some(local_id)) = db.get_task_category_id_by_stable_uuid(&e.stable_id) else {
            continue;
        };
        let parent_local = match &e.parent_stable_id {
            Some(pu) => match db.get_task_category_id_by_stable_uuid(pu) {
                Ok(Some(pid)) if pid != local_id => Some(pid),
                // 父级在本端不存在（被删 / 还没同步到）→ 先放顶层，别挂到不存在的 id 上
                _ => None,
            },
            None => None,
        };
        if let Err(err) = db.set_task_category_parent(local_id, parent_local) {
            result
                .errors
                .push(format!("设置任务分类 {} 的父级失败: {}", e.name, err));
        }
    }
}

/// pull → 项目：远端独有 → create_with_uuid（含 tombstone：直接以 is_deleted=1 创建占位行，
/// 这样后续 task 拉到本端时 project_uuid → project_id 解析仍然能命中）；
/// 双方都有 → update_project_synced 全字段对齐。
fn apply_pulled_projects(
    db: &Database,
    entries: &[crate::models::ProjectManifestEntry],
    result: &mut SyncPullResult,
) {
    use crate::models::CreateProjectInput;
    for e in entries {
        let input = CreateProjectInput {
            name: e.name.clone(),
            description: e.description.clone(),
            color: Some(e.color.clone()),
            start_date: e.start_date.clone(),
            end_date: e.end_date.clone(),
        };
        match db.get_project_id_by_stable_uuid(&e.stable_id) {
            Ok(Some(local_id)) => {
                if let Err(err) = db.update_project_synced(
                    local_id,
                    &input,
                    e.archived,
                    e.sort_order,
                    e.tombstone,
                    &e.updated_at,
                ) {
                    result
                        .errors
                        .push(format!("更新本地项目 {} 失败: {}", e.name, err));
                }
            }
            Ok(None) => {
                match db.create_project_with_uuid(
                    &input,
                    &e.stable_id,
                    e.archived,
                    e.sort_order,
                    Some(&e.updated_at),
                ) {
                    Ok(new_id) if e.tombstone => {
                        // 远端是 tombstone → 本地创建后立刻软删，保持 UUID 占位但不可见
                        if let Err(err) = db.update_project_synced(
                            new_id,
                            &input,
                            e.archived,
                            e.sort_order,
                            true,
                            &e.updated_at,
                        ) {
                            result.errors.push(format!(
                                "对新建项目 {} 落 tombstone 失败: {}",
                                e.name, err
                            ));
                        }
                    }
                    Ok(_) => {}
                    Err(err) => result
                        .errors
                        .push(format!("创建本地项目 {} 失败: {}", e.name, err)),
                }
            }
            Err(err) => result
                .errors
                .push(format!("查项目 UUID 失败 {}: {}", e.name, err)),
        }
    }
}

/// pull → 任务：分两轮处理（解决 parent_task_uuid 同批引用问题）
/// - Pass 1：先创建/更新所有任务（parent_task_id 暂置 None）
/// - Pass 2：再回填 parent_task_id（此时所有 uuid 都已有 local_id）
///
/// project_uuid / category_uuid 在 Pass 1 中按需查找本地表（前置 apply_pulled_projects
/// / apply_pulled_task_categories 已保证此时它们已落库）。
fn apply_pulled_tasks(
    db: &Database,
    entries: &[crate::models::TaskManifestEntry],
    result: &mut SyncPullResult,
) {
    use crate::models::CreateTaskInput;
    if entries.is_empty() {
        return;
    }
    // Pass 1：写入主字段
    for e in entries {
        // project_uuid → project_id
        let project_id = match e.project_uuid.as_deref() {
            Some(u) => match db.get_project_id_by_stable_uuid(u) {
                Ok(id) => id,
                Err(err) => {
                    result.errors.push(format!(
                        "任务 {} 查 project_uuid 失败: {}",
                        e.title, err
                    ));
                    None
                }
            },
            None => None,
        };
        // category_uuid → category_id
        let category_id = match e.category_uuid.as_deref() {
            Some(u) => match db.get_task_category_id_by_stable_uuid(u) {
                Ok(id) => id,
                Err(err) => {
                    result.errors.push(format!(
                        "任务 {} 查 category_uuid 失败: {}",
                        e.title, err
                    ));
                    None
                }
            },
            None => None,
        };

        let input = CreateTaskInput {
            title: e.title.clone(),
            description: e.description.clone(),
            priority: Some(e.priority),
            important: Some(e.important),
            due_date: e.due_date.clone(),
            remind_before_minutes: e.remind_before_minutes,
            links: None,
            repeat_kind: Some(e.repeat_kind.clone()),
            repeat_interval: Some(e.repeat_interval),
            repeat_weekdays: e.repeat_weekdays.clone(),
            repeat_until: e.repeat_until.clone(),
            repeat_count: e.repeat_count,
            source_batch_id: None,
            category_id,
            parent_task_id: None, // Pass 2 回填
            project_id,
            start_date: e.start_date.clone(),
        };

        match db.get_task_id_by_stable_uuid(&e.stable_id) {
            Ok(Some(local_id)) => {
                if let Err(err) = db.update_task_synced(
                    local_id,
                    &e.title,
                    e.description.as_deref(),
                    e.priority,
                    e.important,
                    e.status,
                    e.due_date.as_deref(),
                    e.start_date.as_deref(),
                    e.completed_at.as_deref(),
                    &e.kanban_stage,
                    category_id,
                    project_id,
                    None, // Pass 2 回填
                    &e.repeat_kind,
                    e.repeat_interval,
                    e.repeat_weekdays.as_deref(),
                    e.repeat_until.as_deref(),
                    e.repeat_count,
                    e.tombstone,
                    &e.updated_at,
                ) {
                    result
                        .errors
                        .push(format!("更新本地任务 {} 失败: {}", e.title, err));
                }
            }
            Ok(None) => {
                match db.create_task_with_uuid(
                    &input,
                    &e.stable_id,
                    &e.updated_at,
                    e.status,
                    e.completed_at.as_deref(),
                    &e.kanban_stage,
                ) {
                    Ok(new_id) if e.tombstone => {
                        // 远端 tombstone → 本端创建后立刻软删（保留 UUID 占位）
                        if let Err(err) = db.update_task_synced(
                            new_id,
                            &e.title,
                            e.description.as_deref(),
                            e.priority,
                            e.important,
                            e.status,
                            e.due_date.as_deref(),
                            e.start_date.as_deref(),
                            e.completed_at.as_deref(),
                            &e.kanban_stage,
                            category_id,
                            project_id,
                            None,
                            &e.repeat_kind,
                            e.repeat_interval,
                            e.repeat_weekdays.as_deref(),
                            e.repeat_until.as_deref(),
                            e.repeat_count,
                            true,
                            &e.updated_at,
                        ) {
                            result.errors.push(format!(
                                "对新建任务 {} 落 tombstone 失败: {}",
                                e.title, err
                            ));
                        }
                    }
                    Ok(_) => {}
                    Err(err) => result
                        .errors
                        .push(format!("创建本地任务 {} 失败: {}", e.title, err)),
                }
            }
            Err(err) => result
                .errors
                .push(format!("查任务 UUID 失败 {}: {}", e.title, err)),
        }
    }
    // 提前量 + 已提醒标记：建 / 改都走这里，过期的不补弹，见 apply_synced_task_reminder
    let base_time = crate::services::task_reminder::all_day_base_time(db);
    for e in entries.iter().filter(|e| !e.tombstone) {
        if let Ok(Some(local_id)) = db.get_task_id_by_stable_uuid(&e.stable_id) {
            if let Err(err) =
                db.apply_synced_task_reminder(local_id, e.remind_before_minutes, &base_time)
            {
                result
                    .errors
                    .push(format!("同步任务 {} 的提醒设置失败: {}", e.title, err));
            }
        }
    }
    // Pass 2：回填 parent_task_id（拿到所有 task 的 local_id 后再处理）
    for e in entries {
        let parent_uuid = match e.parent_task_uuid.as_deref() {
            Some(u) if !u.is_empty() => u,
            _ => continue,
        };
        let parent_local = match db.get_task_id_by_stable_uuid(parent_uuid) {
            Ok(Some(id)) => id,
            Ok(None) => {
                result.errors.push(format!(
                    "任务 {} 的父任务 UUID {} 本地未找到（同批未拉到？）",
                    e.title, parent_uuid
                ));
                continue;
            }
            Err(err) => {
                result.errors.push(format!(
                    "查父任务 UUID {} 失败: {}",
                    parent_uuid, err
                ));
                continue;
            }
        };
        if let Ok(Some(local_id)) = db.get_task_id_by_stable_uuid(&e.stable_id) {
            // 只回写 parent_task_id 列（避免覆盖 Pass 1 已写的内容 / 触发 updated_at 变动用远端值）
            if let Err(err) = db.set_task_parent_synced(local_id, Some(parent_local), &e.updated_at)
            {
                result.errors.push(format!(
                    "回填任务 {} 的 parent_task_id 失败: {}",
                    e.title, err
                ));
            }
        }
    }
}

/// T-S051: 判定一条 to_pull 笔记是否"本地远端各改各的"
///
/// 条件：本地当前 hash 已知 + 上次同步 hash 已知 + 本地 ≠ 上次同步（本地有未推送改动）
///       + 本地 ≠ 远端（远端确实带来了不同内容）→ 真分歧。
/// 任一信息缺失（如该笔记从未同步过、本地刚 create）→ 不算分歧（按原 last-write-wins 走）。
fn is_divergence(local_hash: Option<&str>, last_synced_hash: Option<&str>, remote_hash: &str) -> bool {
    match (local_hash, last_synced_hash) {
        (Some(lh), Some(ls)) => lh != ls && lh != remote_hash,
        _ => false,
    }
}

/// 方案 C：pull 时是否该用远端标签覆盖本地标签。
///
/// 标签变更已冒泡 `updated_at`（见 `database::tags` 的 `bump_note_updated_at`），故按
/// last-write-wins：远端 entry 的 `updated_at` 不旧于本地 → 覆盖；本地较新 → 保留本地
/// （这条 entry 多半是因 is_daily / is_hidden 恢复被一起拉下来的，标签不该跟着回滚）。
/// 本地 `updated_at` 缺失（理论上不会发生）→ 兜底覆盖。
fn should_overwrite_tags(remote_updated_at: &str, local_updated_at: Option<&str>) -> bool {
    match local_updated_at {
        Some(lua) => remote_updated_at >= lua,
        None => true,
    }
}

/// 处理远端 tombstone（删除）时：本地是否有"未推送的新编辑"。
///
/// 判据：本地当前 content_hash 已知 + 上次同步 hash 已知 + 两者不同
///（说明本地在上次同步之后改过、但还没推上去）。
/// 缺信息（该笔记从未成功同步过 / 本地 manifest 无此条）→ 返回 false，按原 delete-wins 走。
///
/// 返回 true 时调用方应**保留本地、跳过软删**（edit-wins）：本地这条非 tombstone 且 hash 已变，
/// 下次 push 的 diff 会把它当作 to_push 重新上传，相当于本地编辑"复活"被删的笔记，
/// 避免"在别端删除前后本地刚改的内容被静默软删进回收站"。
fn local_has_unpushed_change(local_hash: Option<&str>, last_synced_hash: Option<&str>) -> bool {
    match (local_hash, last_synced_hash) {
        (Some(lh), Some(ls)) => lh != ls,
        _ => false,
    }
}

/// 拉下来的笔记放进哪个文件夹：有 `folder_uuid` 且本地找得到就用它，否则按路径找 / 补建。
///
/// 远端清单里没重新上传的笔记，路径还是文件夹改名前写的；只按路径找会多建一个旧名文件夹。
/// 保留本地位置时调用方传 `folder_uuid = None`，直接按本地路径找
fn resolve_pulled_note_folder(
    db: &Database,
    folder_path: &str,
    folder_uuid: Option<&str>,
) -> Result<Option<i64>, AppError> {
    if let Some(u) = folder_uuid {
        if let Some(id) = db.get_folder_id_by_stable_uuid(u)? {
            return Ok(Some(id));
        }
    }
    ensure_folder_path(db, folder_path)
}

/// 把 "工作/周报" 风格的路径递归展平成 folder_id
///
/// 复用 `FolderService::ensure_path`（T-006 阶段已实现）
fn ensure_folder_path(db: &Database, path: &str) -> Result<Option<i64>, AppError> {
    if path.is_empty() {
        return Ok(None);
    }
    crate::services::folder::FolderService::ensure_path(db, path)
}

#[cfg(test)]
mod mass_delete_tests {
    use super::*;

    #[test]
    fn mass_delete_thresholds() {
        assert!(!is_mass_delete(19, 20), "不到 20 篇不拦：小库删几篇很正常");
        assert!(is_mass_delete(20, 20), "整库被删");
        assert!(is_mass_delete(31, 100));
        assert!(!is_mass_delete(30, 100), "刚好 30% 不算");
        assert!(!is_mass_delete(25, 1000), "大库删 25 篇是正常清理");
        assert!(is_mass_delete(400, 1000));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulled_note_follows_folder_uuid_not_stale_path() {
        let db = Database::init(":memory:").unwrap();
        let f = db.create_folder("新名", None).unwrap();
        let uuid: String = db
            .conn_lock()
            .unwrap()
            .query_row("SELECT stable_uuid FROM folders WHERE id = ?1", [f.id], |r| r.get(0))
            .unwrap();
        // 远端条目还带着改名前的路径，但 folder_uuid 对得上 → 放进现有文件夹，不新建「旧名」
        assert_eq!(resolve_pulled_note_folder(&db, "旧名", Some(&uuid)).unwrap(), Some(f.id));
        assert_eq!(db.find_folder_by_name(None, "旧名").unwrap(), None);
        // 旧客户端写的条目没有 folder_uuid / 找不到 → 照旧按路径补建
        let by_path = resolve_pulled_note_folder(&db, "别处/子", Some("不存在")).unwrap();
        assert!(by_path.is_some());
        assert_eq!(resolve_pulled_note_folder(&db, "", None).unwrap(), None);
    }

    #[test]
    fn divergence_only_when_both_changed_and_differ() {
        // 本地改了（≠ 上次同步），远端也带来不同内容（≠ 本地）→ 分歧
        assert!(is_divergence(Some("localH"), Some("syncedH"), "remoteH"));
        // 本地没改（== 上次同步）→ 不是分歧，正常 last-write-wins 拉远端
        assert!(!is_divergence(Some("syncedH"), Some("syncedH"), "remoteH"));
        // 本地改了，但改成的内容恰好和远端一样 → 不算分歧（只需更新时间戳）
        assert!(!is_divergence(Some("sameH"), Some("syncedH"), "sameH"));
        // 该笔记从未同步过 / 信息缺失 → 不算分歧
        assert!(!is_divergence(Some("localH"), None, "remoteH"));
        assert!(!is_divergence(None, Some("syncedH"), "remoteH"));
    }

    #[test]
    fn missing_manifest_explains_snapshot_archive_mixup() {
        let files = vec!["kb-sync-PC1.zip.enc".to_string(), "readme.txt".to_string()];
        let msg = explain_missing_manifest(Some(&files)).unwrap();
        assert!(msg.contains("快照归档"), "{}", msg);
        assert!(msg.contains("kb-sync-PC1.zip.enc"), "应点名是哪个文件: {}", msg);
    }

    #[test]
    fn missing_manifest_explains_empty_dir_and_unknown() {
        let msg = explain_missing_manifest(Some(&[])).unwrap();
        assert!(msg.contains("空的"), "{}", msg);
        let other = vec!["foo.md".to_string()];
        assert!(explain_missing_manifest(Some(&other)).unwrap().contains("manifest.json"));
        // 不支持列举（S3）也要给一句可读提示，不能静默返回空成功
        assert!(explain_missing_manifest(None).is_some());
    }

    /// 测试连接后的追加检查：空目录 / 只有快照归档 → 给原因
    #[test]
    fn remote_data_hint_flags_dirs_without_manifest() {
        let dir = std::env::temp_dir().join(format!("kb-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let b = super::super::backend_local::LocalPathBackend::new(dir.to_str().unwrap());

        let empty = remote_data_hint(&b).unwrap().expect("空目录应提示");
        assert!(empty.contains("空的") || empty.contains("manifest.json"), "{}", empty);

        std::fs::write(dir.join("kb-sync-PC1.zip"), b"x").unwrap();
        let snap = remote_data_hint(&b).unwrap().expect("快照目录应提示");
        assert!(snap.contains("快照归档"), "{}", snap);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用户反馈「远端 manifest 有 notes/x.md 但 .md 文件丢失」：pull 收尾把悬空条目从远端 manifest 摘掉，
    /// 写回后其他条目原样保留；同一条再报一次时已无可摘，不重复写
    #[test]
    fn drop_dangling_from_remote_rewrites_manifest_once() {
        use crate::models::{ManifestEntry, SyncManifestV1};
        let dir = std::env::temp_dir().join(format!("kb-dangling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let b = super::super::backend_local::LocalPathBackend::new(dir.to_str().unwrap());

        let mk = |id: &str, hash: &str| ManifestEntry {
            stable_id: id.into(),
            title: id.into(),
            content_hash: hash.into(),
            updated_at: "2026-11-18 10:00:00".into(),
            remote_path: format!("notes/{}.md", id),
            tombstone: false,
            folder_path: String::new(),
            encrypted: false,
            is_daily: false,
            daily_date: None,
            is_hidden: false,
            is_scratch: false,
            tags: None,
            note_type: None,
            folder_moved_at: None,
            folder_uuid: None,
            created_at: None,
        };
        let manifest = SyncManifestV1 {
            manifest_version: SyncManifestV1::VERSION,
            app_version: "t".into(),
            device: "pc".into(),
            generated_at: String::new(),
            entries: vec![mk("gone", "h1"), mk("keep", "h2")],
            hash_algo: Some(SyncManifestV1::HASH_ALGO_V2.into()),
            vault: None,
            attachments: vec![],
            projects: vec![],
            tasks: vec![],
            task_categories: vec![],
            cards: vec![],
            card_review_logs: vec![],
            prompts: vec![],
            note_templates: vec![],
            folders: vec![],
            ai_conversations: vec![],
        };
        b.write_manifest(&manifest).unwrap();

        let dangling = vec![("gone".to_string(), "h1".to_string())];
        let mut result = SyncPullResult::default();
        drop_dangling_from_remote(&b, &dangling, &mut result);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let after = b.read_manifest().unwrap().unwrap();
        let ids: Vec<&str> = after.entries.iter().map(|e| e.stable_id.as_str()).collect();
        assert_eq!(ids, vec!["keep"]);

        // 无可摘时不该再写：先放一个标记值，再跑一次看它还在不在
        let mut marked = after;
        marked.generated_at = "SENTINEL".into();
        b.write_manifest(&marked).unwrap();
        drop_dangling_from_remote(&b, &dangling, &mut result);
        assert_eq!(b.read_manifest().unwrap().unwrap().generated_at, "SENTINEL", "无可摘时不该再写");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwrite_tags_only_when_remote_not_older() {
        // 远端 entry 较新 → 用远端标签覆盖本地
        assert!(should_overwrite_tags("2026-02-01 00:00:00", Some("2026-01-01 00:00:00")));
        // updated_at 持平 → 覆盖（标签冲突极小概率，远端赢，结果确定）
        assert!(should_overwrite_tags("2026-01-01 00:00:00", Some("2026-01-01 00:00:00")));
        // 本地较新 → 保留本地标签，不回滚（P0-1 核心）
        assert!(!should_overwrite_tags("2026-01-01 00:00:00", Some("2026-02-01 00:00:00")));
        // 本地 updated_at 缺失 → 兜底覆盖
        assert!(should_overwrite_tags("2026-01-01 00:00:00", None));
    }

    #[test]
    fn local_unpushed_change_blocks_remote_delete() {
        // 本地 hash 偏离上次同步 hash（本地有未推送改动）→ 远端删除应被跳过（保留本地，edit-wins）
        assert!(local_has_unpushed_change(Some("localNew"), Some("synced")));
        // 本地未改（== 上次同步）→ 允许删除（delete-wins 原行为）
        assert!(!local_has_unpushed_change(Some("synced"), Some("synced")));
        // 从未同步过 / 信息缺失 → 不阻止删除（按原 delete-wins，避免误判保留）
        assert!(!local_has_unpushed_change(Some("local"), None));
        assert!(!local_has_unpushed_change(None, Some("synced")));
        assert!(!local_has_unpushed_change(None, None));
    }

    // ───────── Bug 12b：apply_pulled_* 端到端测试 ─────────

    use crate::models::{
        ProjectManifestEntry, TaskCategoryManifestEntry, TaskManifestEntry,
    };

    fn mk_project_entry(uuid: &str, name: &str, ts: &str, tombstone: bool) -> ProjectManifestEntry {
        ProjectManifestEntry {
            stable_id: uuid.into(),
            name: name.into(),
            content_hash: format!("h-{}", uuid),
            updated_at: ts.into(),
            description: None,
            color: "#ff0000".into(),
            start_date: None,
            end_date: None,
            archived: false,
            sort_order: 0,
            tombstone,
        }
    }

    fn mk_task_entry(
        uuid: &str,
        title: &str,
        ts: &str,
        project_uuid: Option<&str>,
        category_uuid: Option<&str>,
        parent_uuid: Option<&str>,
        tombstone: bool,
    ) -> TaskManifestEntry {
        TaskManifestEntry {
            stable_id: uuid.into(),
            title: title.into(),
            content_hash: format!("h-{}", uuid),
            updated_at: ts.into(),
            description: None,
            priority: 1,
            important: false,
            status: 0,
            due_date: None,
            start_date: None,
            completed_at: None,
            kanban_stage: "todo".into(),
            parent_task_uuid: parent_uuid.map(String::from),
            project_uuid: project_uuid.map(String::from),
            category_uuid: category_uuid.map(String::from),
            repeat_kind: "none".into(),
            repeat_interval: 1,
            repeat_weekdays: None,
            repeat_until: None,
            repeat_count: None,
            tombstone,
            remind_before_minutes: None,
        }
    }

    fn mk_category_entry(uuid: &str, name: &str) -> TaskCategoryManifestEntry {
        TaskCategoryManifestEntry {
            stable_id: uuid.into(),
            name: name.into(),
            content_hash: format!("h-{}", uuid),
            color: "#1677ff".into(),
            icon: None,
            sort_order: 0,
            parent_stable_id: None,
        }
    }

    /// 多级分类：子分类排在父分类前面也能挂上父级（第二轮再解析 parent_stable_id）
    #[test]
    fn apply_pulled_task_categories_links_parent_in_second_pass() {
        let db = Database::init(":memory:").unwrap();
        let mut result = SyncPullResult::default();
        let mut child = mk_category_entry("uuid-child", "周会");
        child.parent_stable_id = Some("uuid-parent".into());
        apply_pulled_task_categories(
            &db,
            &[child, mk_category_entry("uuid-parent", "工作")],
            &mut result,
        );
        let cats = db.list_task_categories().unwrap();
        let parent = cats.iter().find(|c| c.name == "工作").unwrap();
        let child = cats.iter().find(|c| c.name == "周会").unwrap();
        assert_eq!(child.parent_id, Some(parent.id));
        assert!(result.errors.is_empty(), "应无错误: {:?}", result.errors);
    }

    /// apply_pulled_task_categories：远端独有 → 本地创建；本地已有 → 改名对齐
    #[test]
    fn apply_pulled_task_categories_creates_then_updates() {
        let db = Database::init(":memory:").unwrap();
        let mut result = SyncPullResult::default();

        // 1) 首次：远端独有 → 本地新建
        apply_pulled_task_categories(
            &db,
            &[mk_category_entry("uuid-c1", "工作")],
            &mut result,
        );
        let cats = db.list_task_categories().unwrap();
        let c1 = cats
            .iter()
            .find(|c| c.stable_uuid.as_deref() == Some("uuid-c1"))
            .expect("uuid-c1 应已创建");
        assert_eq!(c1.name, "工作");

        // 2) 同 uuid 再次拉到（改名）→ 本端更新
        let mut entry = mk_category_entry("uuid-c1", "学习");
        entry.color = "#00ff00".into();
        apply_pulled_task_categories(&db, &[entry], &mut result);
        let cats2 = db.list_task_categories().unwrap();
        let c2 = cats2
            .iter()
            .find(|c| c.stable_uuid.as_deref() == Some("uuid-c1"))
            .unwrap();
        assert_eq!(c2.name, "学习");
        assert_eq!(c2.color, "#00ff00");
        assert!(result.errors.is_empty(), "应无错误: {:?}", result.errors);
    }

    /// apply_pulled_projects：远端独有 → 本地创建，updated_at 用远端值；
    /// 远端 tombstone 项目 → 本地占位但 is_deleted=1
    #[test]
    fn apply_pulled_projects_creates_with_remote_ts_and_handles_tombstone() {
        let db = Database::init(":memory:").unwrap();
        let mut result = SyncPullResult::default();

        apply_pulled_projects(
            &db,
            &[
                mk_project_entry("uuid-p1", "项目A", "2026-03-01 10:00:00", false),
                mk_project_entry("uuid-p2", "项目B", "2026-03-02 10:00:00", true), // 远端已删
            ],
            &mut result,
        );

        // p1 应正常出现在 list_projects 里
        let p1_id = db.get_project_id_by_stable_uuid("uuid-p1").unwrap();
        assert!(p1_id.is_some(), "uuid-p1 应已创建");
        let live = db.list_projects(true).unwrap();
        assert!(
            live.iter().any(|p| p.stable_uuid.as_deref() == Some("uuid-p1")),
            "p1 应在 live list（is_deleted=0）"
        );

        // p2 应在 _for_sync 里（含墓碑）但不在 list_projects（过滤了 is_deleted=1）
        let p2_id = db.get_project_id_by_stable_uuid("uuid-p2").unwrap();
        assert!(p2_id.is_some(), "uuid-p2 应占位创建");
        let live_p2 = live.iter().any(|p| p.stable_uuid.as_deref() == Some("uuid-p2"));
        assert!(!live_p2, "p2 在 live list 中应不可见（tombstone）");
        let all_for_sync = db.list_projects_for_sync().unwrap();
        let p2 = all_for_sync
            .iter()
            .find(|p| p.stable_uuid.as_deref() == Some("uuid-p2"))
            .unwrap();
        assert!(p2.is_deleted, "p2 应为 tombstone（is_deleted=1）");

        // updated_at 应用远端值
        let p1 = all_for_sync
            .iter()
            .find(|p| p.stable_uuid.as_deref() == Some("uuid-p1"))
            .unwrap();
        assert_eq!(p1.updated_at, "2026-03-01 10:00:00");

        assert!(result.errors.is_empty(), "应无错误: {:?}", result.errors);
    }

    /// apply_pulled_tasks：完整链路 — 先拉 categories + projects，再拉 task，
    /// 验证 category_id / project_id / parent_task_id（同批引用） 全部解析正确
    #[test]
    fn apply_pulled_tasks_resolves_uuid_references_and_parent_in_same_batch() {
        let db = Database::init(":memory:").unwrap();
        let mut result = SyncPullResult::default();

        // 1) 先准备好 category + project（pull 顺序保证）
        apply_pulled_task_categories(&db, &[mk_category_entry("c-uuid", "工作")], &mut result);
        apply_pulled_projects(
            &db,
            &[mk_project_entry("p-uuid", "项目A", "2026-03-01 10:00:00", false)],
            &mut result,
        );

        // 2) 同批两条任务：父 + 子
        let parent = mk_task_entry(
            "tk-parent",
            "父任务",
            "2026-03-01 11:00:00",
            Some("p-uuid"),
            Some("c-uuid"),
            None,
            false,
        );
        // 子任务在数组中出现在父任务之前 → 验证 Pass 2 回填能跨顺序工作
        let child = mk_task_entry(
            "tk-child",
            "子任务",
            "2026-03-01 11:00:01",
            Some("p-uuid"),
            None,
            Some("tk-parent"),
            false,
        );
        apply_pulled_tasks(&db, &[child, parent], &mut result);

        assert!(result.errors.is_empty(), "应无错误: {:?}", result.errors);

        // 3) 验证
        let p_local_id = db.get_project_id_by_stable_uuid("p-uuid").unwrap().unwrap();
        let c_local_id = db
            .get_task_category_id_by_stable_uuid("c-uuid")
            .unwrap()
            .unwrap();
        let parent_local = db.get_task_id_by_stable_uuid("tk-parent").unwrap().unwrap();

        let all = db.list_tasks_for_sync().unwrap();
        let parent_t = all
            .iter()
            .find(|t| t.stable_uuid.as_deref() == Some("tk-parent"))
            .unwrap();
        assert_eq!(parent_t.project_id, Some(p_local_id));
        assert_eq!(parent_t.category_id, Some(c_local_id));
        assert_eq!(parent_t.parent_task_id, None);
        assert_eq!(parent_t.updated_at, "2026-03-01 11:00:00");

        let child_t = all
            .iter()
            .find(|t| t.stable_uuid.as_deref() == Some("tk-child"))
            .unwrap();
        assert_eq!(child_t.project_id, Some(p_local_id));
        assert_eq!(
            child_t.parent_task_id,
            Some(parent_local),
            "Pass 2 应已回填 parent_task_id"
        );
    }

    /// 远端 tombstone 任务 → 本地占位 + is_deleted=1
    #[test]
    fn apply_pulled_tasks_handles_remote_tombstone() {
        let db = Database::init(":memory:").unwrap();
        let mut result = SyncPullResult::default();

        let t = mk_task_entry(
            "tk-x",
            "被删的任务",
            "2026-04-01 10:00:00",
            None,
            None,
            None,
            true, // tombstone
        );
        apply_pulled_tasks(&db, &[t], &mut result);

        let all = db.list_tasks_for_sync().unwrap();
        let row = all
            .iter()
            .find(|t| t.stable_uuid.as_deref() == Some("tk-x"))
            .expect("应占位创建");
        assert!(row.is_deleted, "远端 tombstone → 本地软删");
        assert!(result.errors.is_empty(), "应无错误: {:?}", result.errors);
    }

    /// 提前量跟着同步：未到点的保持待提醒，早已过期的记为已提醒（升级后不一口气弹一堆）
    #[test]
    fn apply_pulled_tasks_carries_reminder_and_suppresses_past_ones() {
        let db = Database::init(":memory:").unwrap();
        let mut result = SyncPullResult::default();
        let mut future = mk_task_entry("tk-future", "下周的会", "2026-03-01 10:00:00", None, None, None, false);
        future.due_date = Some("2099-01-01 10:00".into());
        future.remind_before_minutes = Some(30);
        let mut past = mk_task_entry("tk-past", "去年的事", "2026-03-01 10:00:00", None, None, None, false);
        past.due_date = Some("2020-01-01 10:00".into());
        past.remind_before_minutes = Some(30);
        apply_pulled_tasks(&db, &[future.clone(), past], &mut result);
        assert!(result.errors.is_empty(), "应无错误: {:?}", result.errors);

        let get = |uuid: &str| {
            let id = db.get_task_id_by_stable_uuid(uuid).unwrap().unwrap();
            db.get_task(id).unwrap().unwrap()
        };
        let f = get("tk-future");
        assert_eq!(f.remind_before_minutes, Some(30));
        assert!(f.reminded_at.is_none(), "未到点 → 等着提醒");
        assert_eq!(f.updated_at, "2026-03-01 10:00:00", "不冒泡 updated_at");
        let p = get("tk-past");
        assert_eq!(p.remind_before_minutes, Some(30));
        assert!(p.reminded_at.is_some(), "已过期 → 不补弹");

        // 已存在的任务（本地还是旧版拉下来的 None）再拉一次也补上提前量
        let mut changed = future;
        changed.remind_before_minutes = Some(60);
        apply_pulled_tasks(&db, &[changed], &mut result);
        assert_eq!(get("tk-future").remind_before_minutes, Some(60));
    }
}
