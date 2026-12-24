//! 局域网同步（本机当主机）Commands。桌面常驻；手机在「当主机」页面开着时临时开启、离开页面即关闭。
//! 业务逻辑在 `services::lan_sync`，这里只做参数校验和转调。

use tauri::State;

use crate::services::lan_sync::{self, LanSyncStatus};
use crate::state::AppState;

/// 当前状态（开关 / 是否在跑 / 端口 / 本机地址 / 证书指纹）
#[tauri::command]
pub async fn lan_sync_status(state: State<'_, AppState>) -> Result<LanSyncStatus, String> {
    Ok(state.lan_sync.status(&state.db).await)
}

/// 开启：保存端口和开关后起服务（并确保「本机中转」同步源存在）。
/// 先落库再启动：启动失败（端口被占）用户改过的端口也留住
#[tauri::command]
pub async fn lan_sync_enable(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    port: u16,
) -> Result<LanSyncStatus, String> {
    if port < 1024 {
        return Err("端口请用 1024 以上".into());
    }
    state.db.set_config(lan_sync::KEY_PORT, &port.to_string()).map_err(|e| e.to_string())?;
    state.db.set_config(lan_sync::KEY_ENABLED, "1").map_err(|e| e.to_string())?;
    start(&app, &state).await?;
    Ok(state.lan_sync.status(&state.db).await)
}

/// 按库里的配置起服务，挂上「合并手机改动」和「记录来连设备」两个回调
pub async fn start(app: &tauri::AppHandle, state: &AppState) -> Result<(), String> {
    state
        .lan_sync
        .start(
            &state.db,
            &state.data_dir,
            Some(lan_sync::merge_trigger(app.clone())),
            Some(lan_sync::client_recorder(app.clone())),
        )
        .await
        .map_err(|e| e.to_string())
}

/// 关闭：停服务、记开关。「本机中转」同步源保留（用户可在同步列表里自己删）
#[tauri::command]
pub async fn lan_sync_disable(state: State<'_, AppState>) -> Result<LanSyncStatus, String> {
    let _ = state.db.set_config(lan_sync::KEY_ENABLED, "0");
    state.lan_sync.stop().await;
    Ok(state.lan_sync.status(&state.db).await)
}

/// 配对二维码内容（含令牌，只给界面渲染二维码用）
#[tauri::command]
pub fn lan_sync_pairing_payload(state: State<'_, AppState>) -> Result<String, String> {
    lan_sync::pairing_payload(&state.db).map_err(|e| e.to_string())
}

/// 指定给手机连的网卡（多网卡电脑用）；传 None / 空串 = 自动。
/// 服务监听的是 0.0.0.0，换网卡不用重启服务，只影响二维码和界面上显示的地址
#[tauri::command]
pub async fn lan_sync_set_interface(
    state: State<'_, AppState>,
    name: Option<String>,
) -> Result<LanSyncStatus, String> {
    lan_sync::set_selected_iface(&state.db, name.as_deref()).map_err(|e| e.to_string())?;
    Ok(state.lan_sync.status(&state.db).await)
}

/// 重新生成配对码：已配对的设备全部失效、需重新扫码。服务在跑就按新令牌重启
#[tauri::command]
pub async fn lan_sync_reset_pairing(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<LanSyncStatus, String> {
    lan_sync::reset_token(&state.db).map_err(|e| e.to_string())?;
    if state.lan_sync.status(&state.db).await.running {
        start(&app, &state).await?;
    }
    Ok(state.lan_sync.status(&state.db).await)
}

/// 从「已配对设备」里移除一台（只是不显示；要让它连不上得重新生成配对码）
#[tauri::command]
pub async fn lan_sync_forget_client(
    state: State<'_, AppState>,
    name: String,
    ip: String,
) -> Result<LanSyncStatus, String> {
    lan_sync::forget_client(&state.db, &name, &ip).map_err(|e| e.to_string())?;
    Ok(state.lan_sync.status(&state.db).await)
}
