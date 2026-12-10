//! 待办桌面便签 Command（仅桌面端），逻辑在 services::task_widget。
//!
//! 会建窗的 Command 一律 async：Windows 上在同步 Command 里建 WebView 窗口会和事件循环互等卡死
//! （同 open_note_in_new_window）。

use tauri::State;

use crate::services::task_widget::{self, TaskWidget, TaskWidgetPatch};
use crate::services::task_widget_dock;
use crate::state::AppState;

#[tauri::command(async)]
pub fn task_widget_list(state: State<'_, AppState>) -> Vec<TaskWidget> {
    task_widget::list(&state.data_dir)
}

#[tauri::command(async)]
pub fn task_widget_get(state: State<'_, AppState>, id: i64) -> Result<TaskWidget, String> {
    task_widget::get(&state.data_dir, id).map_err(|e| e.to_string())
}

/// 贴一个列表到桌面；同一个列表已贴过就复用那张
#[tauri::command]
pub async fn task_widget_create(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    view: String,
    category_id: Option<i64>,
    color: Option<String>,
) -> Result<TaskWidget, String> {
    task_widget::create(&app, &state.data_dir, &view, category_id, color).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn task_widget_update(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: i64,
    patch: TaskWidgetPatch,
) -> Result<TaskWidget, String> {
    task_widget::update(&app, &state.data_dir, id, patch).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn task_widget_save_bounds(
    state: State<'_, AppState>,
    id: i64,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    // 贴边缩在屏幕外时存展开位置：否则重启后按屏幕外坐标纠偏，便签会被挑回主屏右上角
    let (x, y) = task_widget_dock::shown_pos_if_hidden(id).unwrap_or((x, y));
    task_widget::save_bounds(&state.data_dir, id, x, y, width, height).map_err(|e| e.to_string())
}

/// 便签里正在输入 / 开着设置面板：这期间贴边不自动收起
#[tauri::command(async)]
pub fn task_widget_set_dock_busy(id: i64, busy: bool) {
    task_widget_dock::set_busy(id, busy);
}

#[tauri::command(async)]
pub fn task_widget_close(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: i64,
) -> Result<(), String> {
    task_widget::close(&app, &state.data_dir, id).map_err(|e| e.to_string())
}

/// 显示 / 收起全部便签；返回操作后是否处于显示状态
#[tauri::command]
pub async fn task_widget_toggle_all(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    task_widget::toggle_all(&app, &state.data_dir).map_err(|e| e.to_string())
}
