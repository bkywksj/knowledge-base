//! 临时打开的外部 .md 的同步 / 历史版本开关。逻辑见 `services::scratch_policy`

use tauri::State;

use crate::services::scratch_policy::{self, ScratchPolicy};
use crate::state::AppState;

#[tauri::command]
pub fn get_scratch_policy(state: State<'_, AppState>) -> Result<ScratchPolicy, String> {
    Ok(scratch_policy::get(&state.db))
}

#[tauri::command]
pub fn set_scratch_policy(state: State<'_, AppState>, policy: ScratchPolicy) -> Result<ScratchPolicy, String> {
    scratch_policy::set(&state.db, &policy).map_err(|e| e.to_string())?;
    Ok(scratch_policy::get(&state.db))
}
