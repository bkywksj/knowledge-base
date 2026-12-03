use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Listener, Manager,
};
use tauri_plugin_autostart::ManagerExt;

use crate::services::sync_scheduler;
use crate::services::updater_download::{self, Phase};

/// 托盘「更新状态」项的 id；平时不在菜单里，有更新时插到「检查更新…」上方
const UPDATE_ITEM_ID: &str = "update-status";
const CHECK_UPDATE_ID: &str = "check-update";

/// `updater://state` 载荷里托盘用得到的几个字段
#[derive(Deserialize)]
struct UpdaterBrief {
    phase: String,
    version: Option<String>,
    downloaded: u64,
    total: u64,
}

/// 托盘「更新状态」项的文字和能否点击；`None` = 没有更新，这一项不出现。
fn update_tray_label(phase: &str, version: Option<&str>, downloaded: u64, total: u64) -> Option<(String, bool)> {
    let percent = if total > 0 { format!(" {}%", (downloaded.min(total) * 100 / total)) } else { String::new() };
    match phase {
        // 下载中只是告知进度，点了也没什么可做的
        "downloading" => Some((format!("正在下载更新{percent}"), false)),
        "verifying" => Some(("正在校验更新包…".into(), false)),
        "paused" => Some((format!("更新下载已暂停{percent}，继续…"), true)),
        "ready" => Some((format!("重启更新到 {}", version.unwrap_or("新版本")), true)),
        "error" => Some(("更新下载失败，查看…".into(), true)),
        _ => None,
    }
}

/// 让托盘「更新状态」项跟着 Rust 侧的更新状态走：只在文字 / 可点状态真的变了时才动菜单。
fn sync_update_item(app: &tauri::AppHandle, menu: Menu<tauri::Wry>, item: MenuItem<tauri::Wry>) {
    let shown: Arc<Mutex<Option<(String, bool)>>> = Arc::new(Mutex::new(None));
    let handle = app.clone();
    app.listen(updater_download::STATE_EVENT, move |event| {
        let Ok(brief) = serde_json::from_str::<UpdaterBrief>(event.payload()) else { return };
        let next = update_tray_label(&brief.phase, brief.version.as_deref(), brief.downloaded, brief.total);
        {
            let mut guard = shown.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == next {
                return;
            }
            *guard = next.clone();
        }
        let (menu, item) = (menu.clone(), item.clone());
        // ⚠️ macOS：托盘菜单的写操作必须在主线程（同上面置顶勾选的处理）
        let _ = handle.run_on_main_thread(move || {
            let in_menu = menu.get(UPDATE_ITEM_ID).is_some();
            match next {
                Some((text, enabled)) => {
                    let _ = item.set_text(text);
                    let _ = item.set_enabled(enabled);
                    if !in_menu {
                        let items = menu.items().unwrap_or_default();
                        let pos = items.iter().position(|i| i.id() == CHECK_UPDATE_ID).unwrap_or(items.len());
                        let _ = menu.insert(&item, pos);
                    }
                }
                None if in_menu => {
                    let _ = menu.remove(&item);
                }
                None => {}
            }
        });
    });
}

/// 初始化系统托盘
pub fn setup_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    // 快捷操作
    let new_note = MenuItem::with_id(app, "new-note", "新建笔记", true, Some("Ctrl+N"))?;
    let quick_add = MenuItem::with_id(
        app,
        "quick-add",
        "快速记一笔",
        true,
        Some("Ctrl+Alt+Space"),
    )?;
    // 待办桌面便签：有便签显示着就全部收起，否则全部打开（一张都没有时新建「今天」）
    let task_widgets = MenuItem::with_id(
        app,
        "task-widgets",
        "显示 / 收起桌面便签",
        true,
        None::<&str>,
    )?;
    let open_daily = MenuItem::with_id(app, "open-daily", "打开今日日记", true, None::<&str>)?;
    let open_search = MenuItem::with_id(app, "open-search", "全局搜索", true, Some("Ctrl+K"))?;
    let sep1 = PredefinedMenuItem::separator(app)?;

    // 同步
    let sync_now = MenuItem::with_id(app, "sync-now", "立即同步到云端", true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;

    // 偏好 / 更新
    // 窗口置顶：初始默认关闭（Tauri 没有"读取当前 always-on-top"的 API，以托盘状态为准）
    let always_on_top =
        CheckMenuItem::with_id(app, "always-on-top", "窗口置顶", true, false, None::<&str>)?;
    // 开机自启：从 autolaunch 插件读真实状态作为初值，保证与系统一致
    let autostart_enabled = app.autolaunch().is_enabled().unwrap_or(false);
    let autostart = CheckMenuItem::with_id(
        app,
        "autostart",
        "开机自启",
        true,
        autostart_enabled,
        None::<&str>,
    )?;
    let check_update = MenuItem::with_id(app, CHECK_UPDATE_ID, "检查更新…", true, None::<&str>)?;
    // 更新状态项：先建好不放进菜单，由 sync_update_item 按更新状态插入 / 移除
    let update_item = MenuItem::with_id(app, UPDATE_ITEM_ID, "", false, None::<&str>)?;
    let sep3 = PredefinedMenuItem::separator(app)?;

    // 窗口 & 退出
    let show = MenuItem::with_id(app, "show", "显示窗口", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    // 🔴 逃生门：不经前端的强制退出。
    // 其余所有退出路径（窗口关闭按钮 / Alt+F4 / 上面这个「退出」）最终都要靠 WebView 里的
    // React 组件走完流程才会调 exit(0) —— 一旦 WebView 白屏 / 渲染进程崩掉，就一条都走不通，
    // 用户只能开任务管理器杀进程（v1.1.0 起一直如此）。这一项直接在 Rust 侧 exit，
    // 是 WebView 死掉后唯一还能用的退出入口（托盘菜单是 Win32 原生的，不依赖 WebView）。
    // 代价：跳过未保存草稿检查与退出前同步 —— 但 WebView 已死时那些本来也执行不了。
    let force_quit = MenuItem::with_id(app, "force-quit", "强制退出（不保存）", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &new_note,
            &quick_add,
            &task_widgets,
            &open_daily,
            &open_search,
            &sep1,
            &sync_now,
            &sep2,
            &always_on_top,
            &autostart,
            &check_update,
            &sep3,
            &show,
            &quit,
            &force_quit,
        ],
    )?;

    sync_update_item(app.handle(), menu.clone(), update_item);

    // clone 给事件闭包使用（内部是 Arc，开销极小）
    let always_on_top_ref = always_on_top.clone();
    let autostart_ref = autostart.clone();

    // 监听前端发来的置顶状态变化，同步 CheckMenuItem 勾选
    // （右上角按钮点击 → Zustand → emit 此事件）
    // ⚠️ macOS：NSStatusItem 的写操作必须在 main thread；listen 回调跑在 IPC worker
    // 线程，直接调 set_checked 在 mac 上有崩溃风险。用 run_on_main_thread 投递到主线程。
    let always_on_top_for_sync = always_on_top.clone();
    let app_for_sync = app.handle().clone();
    app.listen("ui:always-on-top-changed", move |event| {
        if let Ok(enabled) = serde_json::from_str::<bool>(event.payload()) {
            let item = always_on_top_for_sync.clone();
            let _ = app_for_sync.run_on_main_thread(move || {
                let _ = item.set_checked(enabled);
            });
        }
    });

    // 开发环境：给托盘图标右下角叠加一个橙色小圆点角标，方便和正式安装版的实例区分
    let base_icon = app.default_window_icon().ok_or("应用图标未配置")?;
    let icon: tauri::image::Image<'static> = if cfg!(debug_assertions) {
        add_dev_badge(base_icon)
    } else {
        tauri::image::Image::new_owned(
            base_icon.rgba().to_vec(),
            base_icon.width(),
            base_icon.height(),
        )
    };

    let tooltip: &str = if cfg!(debug_assertions) {
        "知识库 [DEV]"
    } else {
        "知识库"
    };

    TrayIconBuilder::new()
        .icon(icon)
        .tooltip(tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "new-note" => {
                bring_main_to_front(app);
                let _ = app.emit("tray:new-note", ());
            }
            "quick-add" => {
                // 快速记一笔悬浮窗：不前置主窗，直接弹独立小窗（应用在后台也能记）
                let _ = crate::services::popout_window::open_quick_add(app);
            }
            "task-widgets" => {
                let data_dir = app.state::<crate::state::AppState>().data_dir.clone();
                if let Err(e) = crate::services::task_widget::toggle_all(app, &data_dir) {
                    log::warn!("[tray] 切换桌面便签失败: {}", e);
                }
            }
            "open-daily" => {
                bring_main_to_front(app);
                let _ = app.emit("tray:open-daily", ());
            }
            "open-search" => {
                bring_main_to_front(app);
                let _ = app.emit("tray:open-search", ());
            }
            "sync-now" => {
                // 不需要主窗口在前台也能同步；结果通过 sync:manual-push-result 广播
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    sync_scheduler::push_once(&app_handle, "tray").await;
                });
            }
            "always-on-top" => {
                // CheckMenuItem 点击后 Tauri 会先自动翻转 checked 状态，这里读到的是新状态
                let checked = always_on_top_ref.is_checked().unwrap_or(false);
                if let Some(window) = app.get_webview_window("main") {
                    if let Err(e) = window.set_always_on_top(checked) {
                        log::error!("[tray] 设置窗口置顶失败: {}", e);
                        // 状态回滚
                        let _ = always_on_top_ref.set_checked(!checked);
                        return;
                    }
                }
                // 通知前端同步 Zustand + 右上角按钮 UI
                let _ = app.emit("rust:always-on-top-changed", checked);
            }
            "autostart" => {
                let checked = autostart_ref.is_checked().unwrap_or(false);
                let result = if checked {
                    app.autolaunch().enable()
                } else {
                    app.autolaunch().disable()
                };
                if let Err(e) = result {
                    log::error!("[tray] 切换开机自启失败: {}", e);
                    // 失败回滚 UI
                    let _ = autostart_ref.set_checked(!checked);
                }
            }
            CHECK_UPDATE_ID => {
                bring_main_to_front(app);
                let _ = app.emit("tray:check-update", ());
            }
            UPDATE_ITEM_ID => {
                bring_main_to_front(app);
                // 已就绪直接装：交给前端走「先刷设置到磁盘 → 安装 → 重启」，和弹窗里的「立即重启」同一条路；
                // 其它状态（暂停 / 失败）打开更新弹窗
                let event = if updater_download::snapshot(app).phase == Phase::Ready {
                    "tray:install-update"
                } else {
                    "tray:open-update"
                };
                let _ = app.emit(event, ());
            }
            "show" => {
                bring_main_to_front(app);
            }
            "quit" => {
                // 走前端确认流程：让 React 检查未保存草稿，弹 Modal 给用户三选一
                // 前端确认后通过 tauri-plugin-process 的 exit() 真正退出
                bring_main_to_front(app);
                let _ = app.emit("tray:request-exit", ());
            }
            "force-quit" => {
                // 不 emit、不等前端、不做任何 IPC —— WebView 已经死了才会用到这一项。
                log::warn!("[tray] 用户选择强制退出（跳过草稿检查与退出同步）");
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键点击：切换主窗口可见性（可见且未最小化 → 隐藏回托盘；否则 → 显示并聚焦）
            //
            // ⚠️ 不要再用 is_focused 作为「隐藏」的判定条件：Windows 上点击托盘图标会把焦点
            // 从主窗口夺走（转给 shell/任务栏），等 MouseButton::Up 事件到达时主窗口
            // is_focused() 已经是 false → 永远走不到 hide 分支，表现为「再单击不隐藏，反而重新
            // 聚焦」。改为纯按可见性切换，保证「单击显示、再单击隐藏」的预期行为。
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let is_visible = window.is_visible().unwrap_or(false);
                    let is_minimized = window.is_minimized().unwrap_or(false);

                    if is_visible && !is_minimized {
                        let _ = window.hide();
                    } else {
                        // 唤回前台，并把窗口纠回用户上次所在的显示器
                        crate::window_memory::show_main(app, "托盘左键");
                    }
                }
            }
        })
        .build(app)?;

    Ok(())
}

/// 给托盘图标右下角叠一个橙色小圆点角标（仅开发环境用，便于区分 dev 实例 / 正式安装版）。
///
/// 直接在图标 RGBA 像素上画一个小实心圆 + 一圈深橙描边（保证任何底色都看得清），
/// 不做半透明混合。半径取短边的 0.18，圆心落在右下角内缩 1px 处。
fn add_dev_badge(icon: &tauri::image::Image<'_>) -> tauri::image::Image<'static> {
    let w = icon.width();
    let h = icon.height();
    let mut rgba = icon.rgba().to_vec();
    if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
        // 数据异常就原样返回，别越界乱画
        return tauri::image::Image::new_owned(rgba, w, h);
    }

    // 角标半径取短边的 0.18（小角标即可，够眼睛分辨就行），圆心落在右下角内缩 1px
    let r = (w.min(h) as f32) * 0.18;
    let cx = w as f32 - r - 1.0;
    let cy = h as f32 - r - 1.0;
    let edge = r * 0.25; // 外圈深橙描边宽度

    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > r {
                continue;
            }
            let idx = ((y * w + x) * 4) as usize;
            // 外缘一圈深橙描边、内部亮橙实心
            let (cr, cg, cb) = if dist >= r - edge {
                (198u8, 80, 0)
            } else {
                (255u8, 149, 0)
            };
            rgba[idx] = cr;
            rgba[idx + 1] = cg;
            rgba[idx + 2] = cb;
            rgba[idx + 3] = 255;
        }
    }

    tauri::image::Image::new_owned(rgba, w, h)
}

/// 把主窗口从最小化/隐藏中恢复并聚焦（含显示器纠偏，见 crate::window_memory）
fn bring_main_to_front(app: &tauri::AppHandle) {
    crate::window_memory::show_main(app, "托盘菜单");
}

#[cfg(test)]
mod tests {
    use super::update_tray_label;

    #[test]
    fn update_item_follows_phase() {
        assert_eq!(update_tray_label("idle", None, 0, 0), None);
        assert_eq!(update_tray_label("available", Some("3.1.0"), 0, 0), None);
        assert_eq!(
            update_tray_label("downloading", Some("3.1.0"), 27, 100),
            Some(("正在下载更新 27%".into(), false))
        );
        // 服务器没给总长度时不显示百分比
        assert_eq!(update_tray_label("downloading", None, 5, 0), Some(("正在下载更新".into(), false)));
        assert_eq!(
            update_tray_label("paused", Some("3.1.0"), 50, 200),
            Some(("更新下载已暂停 25%，继续…".into(), true))
        );
        assert_eq!(update_tray_label("ready", Some("3.1.0"), 1, 1), Some(("重启更新到 3.1.0".into(), true)));
        assert_eq!(update_tray_label("error", Some("3.1.0"), 0, 0), Some(("更新下载失败，查看…".into(), true)));
    }
}
