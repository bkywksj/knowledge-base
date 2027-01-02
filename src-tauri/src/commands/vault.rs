//! T-007 笔记加密 / Vault Commands（IPC 入口）
//!
//! 分两组：
//! - Vault 管理：`vault_status` / `vault_setup` / `vault_unlock` / `vault_lock`
//! - 笔记加密：`encrypt_note` / `decrypt_note` / `disable_note_encrypt`
//!
//! Vault 派生 key 耗时 50~200ms（Argon2id），因此 `vault_setup` / `vault_unlock`
//! 声明为 async，避免在 IPC 主线程 block。

use tauri::State;

use crate::models::VaultStatus;
use crate::services::folder_encrypt::{FolderEncryptResult, FolderEncryptService};
use crate::services::note::NoteService;
use crate::services::vault::VaultService;
use crate::state::AppState;

// ─── Vault 管理 ────────────────────────────────

#[tauri::command]
pub fn vault_status(state: State<'_, AppState>) -> Result<VaultStatus, String> {
    VaultService::status(&state.db, &state.vault).map_err(|e| e.to_string())
}

/// 首次设置主密码；成功后自动解锁。若已 setup 过会返回错误。
#[tauri::command]
pub async fn vault_setup(state: State<'_, AppState>, password: String) -> Result<(), String> {
    // 同步调 Argon2id 会阻塞主线程；这里 async fn 里直接调，tokio 会自己把 Command
    // 任务调度到 worker 线程，不会阻塞 webview。相对于手工 spawn_blocking，
    // 简单且够用（派生 < 300ms）。
    VaultService::setup(&state.db, &state.vault, &password).map_err(|e| e.to_string())
}

/// 解锁后把加密文件夹里还是明文的笔记补加密（锁着时新建 / 同步来的）。失败只记日志，不影响解锁结果
fn sweep_after_unlock(state: &AppState) {
    match FolderEncryptService::sweep(&state.db, &state.vault, &state.data_dir) {
        Ok(r) if r.done > 0 || r.failed > 0 => {
            log::info!("[folder-encrypt] 解锁后补加密 {} 篇，失败 {} 篇", r.done, r.failed)
        }
        Ok(_) => {}
        Err(e) => log::warn!("[folder-encrypt] 解锁后补加密失败：{}", e),
    }
}

/// 用主密码解锁 vault
#[tauri::command]
pub async fn vault_unlock(state: State<'_, AppState>, password: String) -> Result<(), String> {
    VaultService::unlock(&state.db, &state.vault, &password).map_err(|e| e.to_string())?;
    sweep_after_unlock(&state);
    Ok(())
}

/// 锁定 vault（清空内存 key）
#[tauri::command]
pub fn vault_lock(state: State<'_, AppState>) -> Result<(), String> {
    VaultService::lock(&state.vault).map_err(|e| e.to_string())
}

// ─── 笔记加密 ─────────────────────────────────

/// 把一篇笔记切换到加密态：读明文 content → vault 加密 → 写 blob + 占位。
/// 还要合并全文索引清掉旧明文，大库上可能要几百毫秒，故不占主线程
#[tauri::command(async)]
pub fn encrypt_note(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    NoteService::encrypt_note(&state.db, &state.vault, &state.data_dir, id)
        .map_err(|e| e.to_string())
}

/// 解密一篇加密笔记（不改库，仅读明文给前端展示）
#[tauri::command]
pub fn decrypt_note(state: State<'_, AppState>, id: i64) -> Result<String, String> {
    NoteService::decrypt_note(&state.db, &state.vault, id).map_err(|e| e.to_string())
}

/// 取消加密：解密后把明文写回 content，清空 blob
#[tauri::command]
pub fn disable_note_encrypt(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    NoteService::disable_encrypt(&state.db, &state.vault, &state.data_dir, id)
        .map_err(|e| e.to_string())
}

// ─── v74 加密文件夹 ─────────────────────────────

/// 加密文件夹：打标记 + 子树里的笔记全部加密。笔记多时要几秒（每篇还要迁移图片），故 async
#[tauri::command]
pub async fn encrypt_folder(
    state: State<'_, AppState>,
    id: i64,
) -> Result<FolderEncryptResult, String> {
    FolderEncryptService::encrypt_folder(&state.db, &state.vault, &state.data_dir, id)
        .map_err(|e| e.to_string())
}

/// 还有多少篇隐藏笔记是明文、可以加密（隐藏页「全部加密」按钮用）
#[tauri::command(async)]
pub fn count_plain_hidden_notes(state: State<'_, AppState>) -> Result<usize, String> {
    state
        .db
        .list_plain_hidden_note_ids()
        .map(|ids| ids.len())
        .map_err(|e| e.to_string())
}

/// 把还是明文的隐藏笔记全部加密。需保险库已解锁
#[tauri::command(async)]
pub fn encrypt_hidden_notes(state: State<'_, AppState>) -> Result<FolderEncryptResult, String> {
    FolderEncryptService::encrypt_hidden(&state.db, &state.vault, &state.data_dir)
        .map_err(|e| e.to_string())
}

/// 取消文件夹加密：清标记 + 子树里的加密笔记还原成普通笔记
#[tauri::command]
pub async fn decrypt_folder(
    state: State<'_, AppState>,
    id: i64,
) -> Result<FolderEncryptResult, String> {
    FolderEncryptService::decrypt_folder(&state.db, &state.vault, &state.data_dir, id)
        .map_err(|e| e.to_string())
}
