//! T-024 同步 V1 — Tauri Commands
//!
//! 暴露给前端的接口：
//! - sync_v1_list_backends / get_backend / create / update / delete
//! - sync_v1_test_connection
//! - sync_v1_push / pull
//!
//! 注意：所有 Command 都需要在 lib.rs 的 generate_handler! 注册。

use tauri::{Manager, State};

use crate::error::AppError;
use crate::models::{
    SyncBackend, SyncBackendInput, SyncManifestV1, SyncPullResult, SyncPushResult,
};
use crate::services::sync_v1::backend;
use crate::state::AppState;

/// 按 backend id 建出远端实现（读配置 + 解析鉴权）。
///
/// 内含 DB 读，且调用方后面紧跟着的都是网络 IO —— 因此**只在 `spawn_blocking` 里调用**。
fn build_backend(
    app: &tauri::AppHandle,
    id: i64,
) -> Result<Box<dyn backend::SyncBackendImpl>, String> {
    let state = app.state::<AppState>();
    let cfg = state
        .db
        .get_sync_backend(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("backend {} 不存在", id))?;
    let auth = backend::parse_auth(cfg.kind, &cfg.config_json).map_err(|e| e.to_string())?;
    backend::create_backend(auth).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn sync_v1_list_backends(state: State<'_, AppState>) -> Result<Vec<SyncBackend>, String> {
    state.db.list_sync_backends().map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn sync_v1_get_backend(
    state: State<'_, AppState>,
    id: i64,
) -> Result<Option<SyncBackend>, String> {
    state.db.get_sync_backend(id).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn sync_v1_create_backend(
    state: State<'_, AppState>,
    input: SyncBackendInput,
) -> Result<i64, String> {
    state
        .db
        .create_sync_backend(&input)
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn sync_v1_update_backend(
    state: State<'_, AppState>,
    id: i64,
    input: SyncBackendInput,
) -> Result<(), String> {
    state
        .db
        .update_sync_backend(id, &input)
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn sync_v1_delete_backend(state: State<'_, AppState>, id: i64) -> Result<bool, String> {
    state.db.delete_sync_backend(id).map_err(|e| e.to_string())
}

/// 测试连接（网络 IO → async，理由同 [`sync_v1_push`]）
#[tauri::command]
pub async fn sync_v1_test_connection(app: tauri::AppHandle, id: i64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_backend(&app, id)?
            .test_connection()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("连接测试任务异常终止: {}", e))?
}

/// 测试连接成功后调：远端没有多端同步数据时返回原因（目录空 / 只有快照归档 / 可能填错目录），
/// 有数据返回 None。网络 IO → async
#[tauri::command]
pub async fn sync_v1_remote_data_hint(
    app: tauri::AppHandle,
    id: i64,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let b = build_backend(&app, id)?;
        crate::services::sync_v1::pull::remote_data_hint(b.as_ref()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("检查远端数据任务异常终止: {}", e))?
}

/// 读远端 manifest（前端调试用；网络 IO → async）
#[tauri::command]
pub async fn sync_v1_read_remote_manifest(
    app: tauri::AppHandle,
    id: i64,
) -> Result<Option<SyncManifestV1>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_backend(&app, id)?
            .read_manifest()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取远端 manifest 任务异常终止: {}", e))?
}

/// 远端「设置同步」文件：正文排版 / 界面偏好 / 应用行为 / 模型服务（不含 Key）。
///
/// 后端只原样存取：哪些设置可以同步、怎么比对、要不要先让用户确认，全在前端
/// （`src/lib/settingsSync.ts`）—— 这些设置大半就存在前端的 settings store 里。
/// 和笔记 manifest 是不同的文件，不走同步互斥锁也不会互相踩。
const SETTINGS_SYNC_PATH: &str = "settings/profile.json";

/// 设置文件上限：正常只有几 KB，超过多半是前端出 bug 把别的东西塞了进来
const SETTINGS_SYNC_MAX_BYTES: usize = 1024 * 1024;

/// 读远端设置文件，没有返回 None（网络 IO → async）
#[tauri::command]
pub async fn sync_v1_read_settings(app: tauri::AppHandle, id: i64) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        build_backend(&app, id)?
            .get_note(SETTINGS_SYNC_PATH)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取远端设置任务异常终止: {}", e))?
}

/// 整份写远端设置文件（网络 IO → async）
#[tauri::command]
pub async fn sync_v1_write_settings(
    app: tauri::AppHandle,
    id: i64,
    content: String,
) -> Result<(), String> {
    if content.len() > SETTINGS_SYNC_MAX_BYTES {
        return Err(format!("设置文件过大（{} 字节）", content.len()));
    }
    serde_json::from_str::<serde_json::Value>(&content)
        .map_err(|e| format!("设置文件不是合法 JSON: {}", e))?;
    tauri::async_runtime::spawn_blocking(move || {
        build_backend(&app, id)?
            .put_note(SETTINGS_SYNC_PATH, &content)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("写远端设置任务异常终止: {}", e))?
}

/// 推送
///
/// **必须是 `async` + `spawn_blocking`**：Tauri 把**非 async** 的 Command 放在**主线程**上执行，
/// 而 push 内部是重量级同步阻塞流程（全库 manifest 计算 + N 次 WebDAV 往返 + 逐条 DB 写）。
/// 早期这里写成 `pub fn`，导致点一次同步整个窗口冻结几十秒到几分钟（Windows 会直接标"未响应"）——
/// 尤其启动自动 pull / 退出前 push 都走这条路，用户体感就是"软件死机 / 打不开"。
///
/// 具体流程复用 `sync_v1_scheduler::run_push_blocking`（后台调度器用的同一份），
/// 避免两处各写一遍"取配置 → 建 backend → 调 push"而其中一处再次漏掉 spawn_blocking。
#[tauri::command]
pub async fn sync_v1_push(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: i64,
) -> Result<SyncPushResult, String> {
    // 同步互斥：同一 backend 同时只跑一个 pull/push，防并发互踩（见 services::sync_v1::lock）
    // guard 在本函数作用域内持有（跨 await），任务结束 / 出错 Drop 时自动释放。
    let _sync_guard = state
        .sync_v1_gate
        .try_acquire(id)
        .ok_or_else(|| "该同步源正在同步中，请等当前同步结束再试".to_string())?;

    tauri::async_runtime::spawn_blocking(move || {
        crate::services::sync_v1_scheduler::run_push_blocking(&app, id)
    })
    .await
    .map_err(|e| format!("推送任务异常终止: {}", e))?
}

/// 拉取（同 [`sync_v1_push`]：async + spawn_blocking，绝不可退回同步 Command）
#[tauri::command]
pub async fn sync_v1_pull(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: i64,
    // 用户已确认跟着远端批量删除（见 SyncPullResult::deletions_held）
    allow_mass_delete: Option<bool>,
) -> Result<SyncPullResult, String> {
    // 同步互斥：同一 backend 同时只跑一个 pull/push，防并发互踩（见 services::sync_v1::lock）
    let _sync_guard = state
        .sync_v1_gate
        .try_acquire(id)
        .ok_or_else(|| "该同步源正在同步中，请等当前同步结束再试".to_string())?;

    tauri::async_runtime::spawn_blocking(move || {
        crate::services::sync_v1_scheduler::run_pull_blocking(
            &app,
            id,
            allow_mass_delete.unwrap_or(false),
        )
    })
    .await
    .map_err(|e| format!("拉取任务异常终止: {}", e))?
}

/// 后台同步：立即返回，同步（先拉后推）在后台 tokio task 里跑，完成/失败通过 `sync_v1:auto-triggered` 事件回报。
#[tauri::command(async)]
pub fn sync_v1_trigger_background_sync(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    id: i64,
) -> Result<(), String> {
    // 先校验 backend 存在，免得在后台静默 noop
    state
        .db
        .get_sync_backend(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("backend {} 不存在", id))?;
    // 已经在同步中 → 当作"已经在跑了"，不再 spawn 重复 task（用户连点按钮 / 调度器撞上来时）
    if state.sync_v1_gate.is_busy(id) {
        log::info!("[sync_v1] backend #{} 已在同步中，忽略本次后台同步触发", id);
        return Ok(());
    }
    crate::services::sync_v1_scheduler::trigger_background_sync(&app, id);
    Ok(())
}

/// 拿当前本地 manifest（调试 / UI 状态展示用）
///
/// 全库扫描（notes + folders + tags + attachments + tasks），大库耗时可观 → async。
#[tauri::command]
pub async fn sync_v1_get_local_manifest(app: tauri::AppHandle) -> Result<SyncManifestV1, String> {
    let app_version = app.package_info().version.to_string();
    let device = hostname_short();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::services::sync_v1::compute_local_manifest(&state.db, &app_version, &device)
            .map_err(|e: AppError| e.to_string())
    })
    .await
    .map_err(|e| format!("计算本地 manifest 任务异常终止: {}", e))?
}

/// T-S024: 重建附件索引
///
/// 扫描所有活跃笔记的 content，提取 markdown 图片/链接/wiki 嵌入中的本地资产引用，
/// 计算 sha256 并 upsert 到 `note_attachments` 表。
///
/// 触发场景：
/// - 用户在设置页点"重建附件索引"按钮（首次启用 V1 同步时建议跑一次）
/// - 笔记大批量导入后（外部工具导入的笔记 content 已经写好但索引表是空的）
///
/// 性能：O(笔记数 × 资产读取 IO)。1 万条笔记约几秒（取决于附件数和磁盘速度）→ 必须 async。
#[tauri::command]
pub async fn sync_v1_rebuild_attachment_index(app: tauri::AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        // 用户主动点"重建附件索引" → 走 force_full（忽略 attachment_scan_at），把所有笔记都重扫一遍。
        // push 前自动跑的是增量版本（scan_all_active_notes），靠 attachment_scan_at < updated_at 跳过未变更笔记。
        crate::services::sync_v1::attachment_scan::scan_all_active_notes_force(
            &state.db,
            &state.data_dir,
        )
        .map_err(|e: AppError| e.to_string())
    })
    .await
    .map_err(|e| format!("重建附件索引任务异常终止: {}", e))?
}

/// T-S025: 清理远端孤儿附件
///
/// 列出指定 backend 的远端 `attachments/` 下所有附件，与远端 manifest 引用的 hash 算差集，
/// 孤儿走"7 天宽限期标记 → 超期才删"流程。
///
/// 返回 GcResult（删除数 / 新标记数 / 移除标记数 / 远端附件总数 / 错误清单）。
///
/// 注意：
/// - Local / S3 / WebDAV 均支持（个别禁用 PROPFIND infinity 的 WebDAV 服务器会自动跳过）
/// - 远端无 manifest 时为安全起见不删任何东西
///
/// 遍历远端全部附件 + 逐个删除 → 大量网络往返，必须 async。
#[tauri::command]
pub async fn sync_v1_gc_attachments(
    app: tauri::AppHandle,
    id: i64,
) -> Result<crate::services::sync_v1::attachment_gc::GcResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let backend_impl = build_backend(&app, id)?;
        let state = app.state::<AppState>();
        crate::services::sync_v1::attachment_gc::gc_attachments(&state.db, backend_impl.as_ref())
            .map_err(|e: AppError| e.to_string())
    })
    .await
    .map_err(|e| format!("附件清理任务异常终止: {}", e))?
}

// ─── T-S051: 同步冲突解决 ──────────────────────────────────

/// 列出所有同步源待解决的冲突（给设置页"冲突待处理"用）
#[tauri::command(async)]
pub fn sync_v1_list_conflicts(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<Vec<crate::services::sync_v1::conflicts::ConflictItem>, String> {
    // 冲突文件由 sync_v1_pull 写在 `app.path().app_data_dir()/sync_conflicts/` 下，
    // 这里必须用同一个基准目录（注意：这是 framework 默认 app_data_dir，dev 模式下与 -dev 隔离目录不同；
    // 若以后改了 sync_v1_pull 的 conflicts_dir 基准，本处需同步改）。
    let base = app.path().app_data_dir().map_err(|e| e.to_string())?;
    crate::services::sync_v1::conflicts::list_conflicts(&state.db, &base)
        .map_err(|e: AppError| e.to_string())
}

/// 解决一条冲突：`keep_local`（保留本地）/ `use_remote`（采用远端）/ `merged`（采用手动合并结果）
#[tauri::command(async)]
pub fn sync_v1_resolve_conflict(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    conflict_file_path: String,
    resolution: crate::services::sync_v1::conflicts::ConflictResolution,
    merged_content: Option<String>,
) -> Result<(), String> {
    let base = app.path().app_data_dir().map_err(|e| e.to_string())?;
    crate::services::sync_v1::conflicts::resolve_conflict(
        &state.db,
        &base,
        &conflict_file_path,
        resolution,
        merged_content.as_deref(),
    )
    .map_err(|e: AppError| e.to_string())
}

/// 取本机 hostname（短名）；失败返回 "unknown-host"
fn hostname_short() -> String {
    // hostname crate 已是项目依赖（services/sync.rs 用了 hostname::get）
    hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .unwrap_or_else(|| "unknown-host".into())
}
