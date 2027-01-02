// 开发版 / 正式版区分：给前端注入同一结论、检查 identifier、搬迁旧的开发版偏好文件
mod app_flavor;
mod commands;
// 关闭请求看门狗：WebView 死掉时保证进程仍退得掉（否则唯一出路是任务管理器）
#[cfg(desktop)]
mod close_watchdog;
#[cfg(desktop)]
mod crash_handler;
// 纯函数加密工具（无状态、不碰 DB / 业务），放顶层供 database 与 services 共同依赖；
// 若留在 services/ 下，database 层解密字段就成了「下层反向依赖上层」。
mod crypto;
mod database;
mod error;
mod models;
mod services;
mod state;
#[cfg(desktop)]
mod tray;
#[cfg(desktop)]
mod window_memory;

use std::fs::File;
use std::path::{Path, PathBuf};

use state::AppState;
use tauri::{Emitter, Manager, WindowEvent};

/// 构建 macOS 风格的中文应用菜单（仅 macOS 实际挂载；Windows/Linux 默认不显示 menu bar）。
/// 桌面三平台都能编译验证语法；移动端（Android/iOS）无 `tauri::menu`（menu feature 桌面专属），故 cfg gate。
#[cfg(desktop)]
#[allow(dead_code)]
fn build_chinese_app_menu(
    handle: &tauri::AppHandle,
) -> Result<tauri::menu::Menu<tauri::Wry>, tauri::Error> {
    use tauri::menu::{AboutMetadata, MenuBuilder, PredefinedMenuItem, SubmenuBuilder};

    let app_name = handle.package_info().name.clone();
    let about_meta = AboutMetadata {
        name: Some(app_name.clone()),
        version: Some(handle.package_info().version.to_string()),
        ..Default::default()
    };

    // 应用菜单（macOS 第一个 Submenu 标题被系统替换为 app 名）
    let app_submenu = SubmenuBuilder::new(handle, &app_name)
        .item(&PredefinedMenuItem::about(
            handle,
            Some(&format!("关于 {}", app_name)),
            Some(about_meta),
        )?)
        .separator()
        .item(&PredefinedMenuItem::services(handle, Some("服务"))?)
        .separator()
        .item(&PredefinedMenuItem::hide(
            handle,
            Some(&format!("隐藏 {}", app_name)),
        )?)
        .item(&PredefinedMenuItem::hide_others(handle, Some("隐藏其他"))?)
        .item(&PredefinedMenuItem::show_all(handle, Some("全部显示"))?)
        .separator()
        .item(&PredefinedMenuItem::quit(
            handle,
            Some(&format!("退出 {}", app_name)),
        )?)
        .build()?;

    let edit_submenu = SubmenuBuilder::new(handle, "编辑")
        .item(&PredefinedMenuItem::undo(handle, Some("撤销"))?)
        .item(&PredefinedMenuItem::redo(handle, Some("重做"))?)
        .separator()
        .item(&PredefinedMenuItem::cut(handle, Some("剪切"))?)
        .item(&PredefinedMenuItem::copy(handle, Some("复制"))?)
        .item(&PredefinedMenuItem::paste(handle, Some("粘贴"))?)
        .item(&PredefinedMenuItem::select_all(handle, Some("全选"))?)
        .build()?;

    let view_submenu = SubmenuBuilder::new(handle, "视图")
        .item(&PredefinedMenuItem::fullscreen(handle, Some("进入全屏"))?)
        .build()?;

    let window_submenu = SubmenuBuilder::new(handle, "窗口")
        .item(&PredefinedMenuItem::minimize(handle, Some("最小化"))?)
        .item(&PredefinedMenuItem::maximize(handle, Some("最大化"))?)
        .separator()
        .item(&PredefinedMenuItem::close_window(handle, Some("关闭窗口"))?)
        .build()?;

    MenuBuilder::new(handle)
        .item(&app_submenu)
        .item(&edit_submenu)
        .item(&view_submenu)
        .item(&window_submenu)
        .build()
}

/// 应用 identifier，必须与 tauri.conf.json 中的 identifier 一致
/// 用于在 Tauri Builder 启动前估算 app_data_dir（提前判断锁、投递 md 等）
const IDENTIFIER: &str = app_flavor::PROD_IDENTIFIER;
/// .md 文件投递文件名（单实例守护的轮询 watcher 监听此文件）
const DELIVER_FILE: &str = "deliver-md.txt";

/// 当前进程使用的 SQLite 文件名。
///
/// dev 与 prod 用不同文件（`dev-app.db` / `app.db`），避免开发时把生产数据写坏。
/// 抽成函数是因为不止 setup 需要它 —— MCP HTTP 服务另开连接时也要拿到同一个路径，
/// 两处各写一遍 `if cfg!(debug_assertions)` 迟早会分叉。
pub(crate) fn db_file_name() -> String {
    let prefix = if cfg!(debug_assertions) { "dev-" } else { "" };
    format!("{prefix}app.db")
}

// ───────── 单实例守护 ─────────

/// 从命令行参数中提取 .md / .markdown / .txt 文件路径（仅桌面端：移动端无 CLI 参数）
#[cfg(desktop)]
fn extract_md_paths_from_args<I: IntoIterator<Item = String>>(args: I) -> Vec<String> {
    args.into_iter()
        .filter(|a| !a.starts_with('-'))
        .filter(|a| {
            let lo = a.to_lowercase();
            lo.ends_with(".md") || lo.ends_with(".markdown") || lo.ends_with(".txt")
        })
        .collect()
}

/// macOS 冷启动时「双击 / 打开方式」带来的 md 路径的早期暂存。
///
/// macOS 在 applicationDidFinishLaunching **之前**就投递 application:openURLs:，
/// tao 收到后立刻派发 RunEvent::Opened（不排队），此时 Tauri 还没跑 setup，
/// AppState 尚未 manage —— try_state 拿到 None，路径若不先存在这里就直接丢了，
/// 表现为「双击 md 只打开知识库主界面」。setup 建好 AppState 后会把这里的值搬进
/// pending_open_md_path，前端挂载后照常 take_pending_open_md_path 取走。
#[cfg(target_os = "macos")]
static EARLY_OPENED_MD: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 在 Tauri 主进程内启动一份 in-memory MCP server (kb-core)，返回 client 端。
///
/// 架构：
/// ```text
///   主应用 setup
///       ├── tokio::io::duplex(64KB) → (server_io, client_io)
///       ├── tokio::spawn KbServer::serve(server_io)   [后台 task 永驻]
///       └── ().serve(client_io).await               [拿 client]
///                  ↓
///            存到 AppState.mcp_internal
/// ```
///
/// 主应用和 sidecar 各自独立打开 SQLite Connection，WAL + busy_timeout 保证并发安全。
/// `writable=true`：自家应用本身就有完整写权限，写工具默认开启。
fn setup_internal_mcp(
    db_path: &Path,
) -> Result<
    (std::sync::Arc<state::InternalMcpClient>, std::sync::Arc<kb_core::KbDb>),
    Box<dyn std::error::Error + Send + Sync>,
> {
    use rmcp::ServiceExt;

    let db_path = db_path.to_path_buf();

    // setup 闭包不在 tokio runtime 上下文里，用 tauri::async_runtime::block_on 同步等待
    tauri::async_runtime::block_on(async move {
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);

        let kb_db = kb_core::KbDb::open(&db_path, /* writable */ true)
            .map_err(|e| Box::<dyn std::error::Error + Send + Sync>::from(e.to_string()))?;
        // 工具白名单（#5）：构造时按 app_config 裁剪工具集（改白名单后重启应用生效）
        let keep = kb_db.read_tool_whitelist();
        let kb_db = std::sync::Arc::new(kb_db);
        let kb_server =
            kb_core::KbServer::new_shared(kb_db.clone(), /* writable */ true, keep);

        // 后台 task：跑 server，永远不退出（除非 client 断开）
        tauri::async_runtime::spawn(async move {
            match kb_server.serve(server_io).await {
                Ok(running) => {
                    if let Err(e) = running.waiting().await {
                        log::warn!("[mcp-internal] server waiting error: {e}");
                    }
                }
                Err(e) => log::error!("[mcp-internal] server start failed: {e}"),
            }
        });

        // client 端用 () handler（不响应 server-initiated 请求）
        let client = ()
            .serve(client_io)
            .await
            .map_err(|e| Box::<dyn std::error::Error + Send + Sync>::from(e.to_string()))?;

        Ok((std::sync::Arc::new(client), kb_db))
    })
}

/// 当前进程使用的 app_data 子目录名。
///
/// - prod: `com.agilefr.kb`（与 Tauri 默认一致）
/// - dev:  `com.agilefr.kb-dev`（整目录隔离，方便用户备份/清理 dev 数据；
///         比"同目录加 dev- 文件前缀"更直观）
///
/// 注意：Tauri 内置的 `app.path().app_data_dir()` 永远返回 prod 名（因为它读
/// `tauri.conf.json` 的 identifier）。setup 中需要在这个返回值上手动改写到
/// `app_data_dir_name()`，所有依赖 framework_app_data_dir 的下游都跟着走。
fn app_data_dir_name() -> String {
    if cfg!(debug_assertions) {
        format!("{}-dev", IDENTIFIER)
    } else {
        IDENTIFIER.to_string()
    }
}

/// 取当前进程实际使用的 framework_app_data_dir（dev 已隔离到 `-dev` 目录）。
///
/// Tauri 内置 `app.path().app_data_dir()` 永远返回 prod 名（基于 tauri.conf.json
/// 的 identifier），所有运行期 Command 拿 framework_app_data_dir 都要经过本函数，
/// 否则 dev 单实例锁 / multi_instance flag / 指针文件 等会落到 prod 目录里。
pub(crate) fn framework_app_data_dir(handle: &tauri::AppHandle) -> Result<PathBuf, tauri::Error> {
    let from_tauri = handle.path().app_data_dir()?;
    // 桌面端：dev 模式重写到 -dev 兄弟目录（应用对 OS 的 app_data_dir 父目录有写权限）
    // 移动端：Android 沙盒只允许应用写自己的 files/，不能在 parent 下建兄弟目录
    //         直接返回 tauri 给的（dev/prod 用同一个目录，反正每次卸载重装都重置）
    #[cfg(desktop)]
    if cfg!(debug_assertions) {
        return Ok(from_tauri
            .parent()
            .map(|parent| parent.join(app_data_dir_name()))
            .unwrap_or(from_tauri));
    }
    Ok(from_tauri)
}

/// 在 Tauri Builder 启动前估算 app data 目录（用于早期投递判断）
/// 必须与 setup 里的 framework_app_data_dir 保持一致：dev 走 `-dev` 隔离目录
/// 仅桌面端：移动端没有"启动前 estimate"概念
#[cfg(desktop)]
fn early_app_data_dir() -> PathBuf {
    let name = app_data_dir_name();
    #[cfg(windows)]
    {
        if let Ok(p) = std::env::var("APPDATA") {
            return PathBuf::from(p).join(&name);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library/Application Support")
                .join(&name);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(p) = std::env::var("XDG_DATA_HOME") {
            return PathBuf::from(p).join(&name);
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local/share").join(&name);
        }
    }
    std::env::temp_dir().join(name)
}

/// 尝试以独占方式打开锁文件
/// Windows: FILE_FLAG_DELETE_ON_CLOSE + share_mode(0)，进程退出时锁文件自动删除
/// Unix (macOS / Linux / *BSD): flock LOCK_EX | LOCK_NB —— 内核在 fd 关闭时自动释放，
///   进程崩溃 / 被 kill 也会释放，避免锁文件残留导致下次启动误判"已运行"
///
/// ⚠️ flock 在 NFS / SMB 等网络文件系统上语义不可靠（老内核根本不跨节点）。
///    本应用 data_dir 默认 `~/.local/share`，本地 ext4/btrfs 没问题；
///    如果用户把 data_dir 改到网络挂载，单实例语义可能退化。
#[cfg(desktop)]
fn try_exclusive_lock(path: &Path) -> Result<File, ()> {
    use std::fs::OpenOptions;

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(0x04000000) // FILE_FLAG_DELETE_ON_CLOSE
            .share_mode(0) // 独占，第二个进程打开会失败
            .open(path)
            .map_err(|_| ())
    }

    // Unix 一律走 flock：文件存在与否不重要（create:true 兜底），关键是 advisory lock。
    // 历史教训：Linux 之前用 create_new(true)，进程退出后锁文件不会消失，导致用户每次
    // 启动都被误判成"默认实例已运行"，要么走 ping_default_to_focus 直接退出（看不到窗口），
    // 要么不停往后分配 instance-N（zombie 实例堆积）。
    #[cfg(unix)]
    {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|_| ())?;
        use std::os::fd::AsRawFd;
        let ret = unsafe {
            extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            flock(file.as_raw_fd(), 2 /* LOCK_EX */ | 4 /* LOCK_NB */)
        };
        if ret == 0 {
            Ok(file)
        } else {
            Err(())
        }
    }

    #[cfg(not(any(windows, unix)))]
    {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| ())
    }
}

/// 获取单实例独占锁（默认锁）。
/// 正常情况下早期路径已保证第二个进程退出，这里能稳定拿到；拿不到也只返回 None
/// （锁是辅助约束，拿不到不阻断启动）。
/// 仅桌面端：移动端天然单实例。
#[cfg(desktop)]
fn acquire_default_lock(data_dir: &Path, prefix: &str) -> Option<File> {
    let default_lock = data_dir.join(format!("{}default.lock", prefix));
    try_exclusive_lock(&default_lock).ok()
}

/// 探测默认实例锁是否被占（不持有结果）
/// 试拿一次锁，立即 drop（在 Windows 上由于 FILE_FLAG_DELETE_ON_CLOSE，
/// 若拿到了锁文件会被自动删除，但此时本来就没有占用者，无副作用）
#[cfg(desktop)]
fn is_default_lock_busy(lock_path: &Path) -> bool {
    try_exclusive_lock(lock_path).is_err()
}

/// 把 .md 路径写入投递文件，给已运行的默认实例读取（仅桌面端）
#[cfg(desktop)]
fn deliver_md_to_default(app_data_dir: &Path, md_paths: &[String]) -> std::io::Result<()> {
    use std::io::Write;
    let path = app_data_dir.join(DELIVER_FILE);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    for p in md_paths {
        writeln!(f, "{}", p)?;
    }
    Ok(())
}

/// 仅写一个空行到投递文件，触发已运行实例的 watcher 唤起主窗。
/// 用于第二个进程启动时退出前把焦点让给已运行的实例（单实例守护）。
/// 仅桌面端
#[cfg(desktop)]
fn ping_default_to_focus(app_data_dir: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let path = app_data_dir.join(DELIVER_FILE);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    writeln!(f)?; // 空行 → mtime 变化 → watcher 唤起窗口
    Ok(())
}

/// 单实例投递监听线程：轮询 deliver 文件 mtime。
/// 检测到 mtime 变化即唤起主窗（前置 + 取消最小化），如果文件里有 .md 路径
/// 则同时 emit `open-md-file` 事件。
///
/// 第二个进程启动时会用 `ping_default_to_focus` 写空行触发这个唤起 ——
/// 所以即使没有 .md 内容也要把窗口前置。
/// 仅桌面端：移动端单实例 + 无 unminimize/show/set_focus 等 WebviewWindow 方法
#[cfg(desktop)]
fn start_md_deliver_watcher(handle: tauri::AppHandle, app_data_dir: PathBuf) {
    tauri::async_runtime::spawn(async move {
        let path = app_data_dir.join(DELIVER_FILE);
        // 启动时清空文件，避免上次残留被误处理；
        // baseline mtime 取清空后的值，防止首轮把"自己刚清空"误认成"有人投递"造成自唤起。
        let _ = std::fs::write(&path, "");
        let mut last_mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let Ok(mtime) = meta.modified() else { continue };
            if mtime <= last_mtime {
                continue;
            }
            last_mtime = mtime;
            let content = std::fs::read_to_string(&path).unwrap_or_default();
            // 处理 .md 路径（如有）——空行只用于"唤起窗口"，会被 trim 跳过
            for line in content.lines() {
                let p = line.trim();
                if p.is_empty() {
                    continue;
                }
                log::info!("[deliver] 收到 md: {}", p);
                let _ = handle.emit("open-md-file", p.to_string());
            }
            // 清空文件准备下一轮投递
            let _ = std::fs::write(&path, "");
            last_mtime = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .unwrap_or(last_mtime);
            // mtime 变化即视为"有人想唤起这个窗口"——把主窗前置（含显示器纠偏）
            crate::window_memory::show_main(&handle, "投递 md");
        }
    });
}

/// 侦测「外部写入」并通知前端刷新列表（修复：外部 agent 写笔记后列表不刷新）。
///
/// 背景：外部 agent 通过 kb-mcp.exe（独立进程）或自家 AI 的 in-memory MCP（独立连接）
/// 写笔记/任务后，前端列表不会自动刷新（用户需切走再切回才更新）。这些写入都不经前端 IPC，
/// 无法在写入处 bump 前端的 refreshTick。
///
/// 方案：用 `PRAGMA data_version` 轮询。该值只在**其他连接**写库后递增（主连接 state.db 自身
/// 写入不变），因此能跨进程侦测外部 kb-mcp 写入、以及 in-memory MCP（独立连接）写入；
/// 前端 IPC 走主连接、自身写入不触发轮询 → 不会与前端就地 bump 造成重复刷新。
/// 轮询极轻（单条 pragma 读、无表扫描），间隔 1.5s。
fn start_db_change_watcher(handle: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        // 基线：读不到就用 0（首轮可能多发一次 emit，无害）
        let mut last: i64 = handle
            .try_state::<AppState>()
            .and_then(|s| s.db.data_version().ok())
            .unwrap_or(0);
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let Some(state) = handle.try_state::<AppState>() else {
                continue;
            };
            let cur = match state.db.data_version() {
                Ok(v) => v,
                Err(_) => continue,
            };
            if cur != last {
                last = cur;
                // 外部写入可能改了笔记/文件夹/标签/任务任意一种 → 让相关列表都重拉
                let _ = handle.emit("db:external-changed", ());
            }
        }
    });
}

/// T-013 完整版：检测到迁移 marker 时，开 splash 窗口跑迁移
///
/// 流程：
/// 1. 创建 `migration-splash` 独立窗口，URL = `index.html#/migration-splash`（同一个 React 包，HashRouter 路由）
/// 2. 主窗口此时还是 visible:false，splash 是用户唯一可见的窗口
/// 3. setup 阻塞跑 `run_migration`，进度通过 `data_dir:migrate_progress` emit 到 splash
/// 4. 迁移完毕 → close splash → setup 继续往下走 → 末尾 show 主窗
/// 仅桌面端：移动端无多窗口 + 无 WebviewWindowBuilder.title() 方法
#[cfg(desktop)]
fn run_data_dir_migration_with_splash(
    app: &tauri::App,
    framework_app_data_dir: &std::path::Path,
    marker: &services::data_dir::MigrationMarker,
) -> Result<(), crate::error::AppError> {
    use tauri::{Emitter, WebviewUrl, WebviewWindowBuilder};

    log::info!(
        "[migration] 检测到 marker: {} → {} (status={:?})",
        marker.from,
        marker.to,
        marker.status
    );

    // 创建 splash 窗口
    let splash = WebviewWindowBuilder::new(
        app,
        "migration-splash",
        WebviewUrl::App("index.html#/migration-splash".into()),
    )
    .title("正在迁移数据…")
    .inner_size(560.0, 360.0)
    .resizable(false)
    .center()
    .decorations(false)
    .always_on_top(true)
    .visible(true)
    .build()
    .map_err(|e| crate::error::AppError::Custom(format!("splash 窗口创建失败: {}", e)))?;

    // 让 splash 内 JS 有机会订阅事件（首屏 React 渲染 + listen 调用大约 100ms）
    std::thread::sleep(std::time::Duration::from_millis(300));

    let app_handle = app.handle().clone();
    let emit_progress = move |p: &services::data_dir::MigrationProgress| {
        let _ = app_handle.emit_to("migration-splash", "data_dir:migrate_progress", p);
    };

    let result = services::data_dir::DataDirResolver::run_migration(
        framework_app_data_dir,
        marker,
        &emit_progress,
    );

    // 失败画面停留久一点：这是用户唯一能看到失败原因的地方（主窗口那边的
    // 「上次迁移未完成」提示是兜底，但错误全文只在这里）。
    let linger_ms = match &result {
        Ok(_) => {
            log::info!("[migration] 迁移完成");
            800
        }
        Err(e) => {
            log::error!("[migration] 迁移失败: {}", e);
            // 🔴 必须 emit 一条 error 进度：splash 页面的失败 UI 全靠这个事件驱动。
            // 以前失败时直接 return Err 让 setup 崩掉，那段失败 UI 从来没被触发过，
            // 用户只看到进度条停在 0% + 一个 panic 弹窗。
            emit_progress(&services::data_dir::MigrationProgress {
                phase: "error".into(),
                current_file: String::new(),
                item_index: 0,
                item_total: 0,
                bytes_done: 0,
                bytes_total: 0,
                message: e.to_string(),
            });
            6000
        }
    };

    std::thread::sleep(std::time::Duration::from_millis(linger_ms));
    let _ = splash.close();

    result
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 全局 panic 兜底：必须在任何业务代码之前安装，杜绝 release(windows_subsystem=windows)
    // 下"窗口闪一下就消失、却无任何日志"的静默闪退。崩溃日志写到 <app_data>/crash；
    // 路径推导失败时 early_app_data_dir 内部已回退到临时目录。
    #[cfg(desktop)]
    crash_handler::install(early_app_data_dir().join("crash"));

    // Linux WebKitGTK 2.42+ 默认走 DMA-BUF 渲染器，在 NVIDIA 闭源驱动 / 部分 Wayland /
    // 虚拟机上会退化成极慢的路径：点菜单、切面板一卡一卡。Tauri 官方文档推荐关掉它。
    // 必须在 GTK/WebKit 初始化前设置；用户自己显式设过就尊重用户的值。
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    // 桌面端早期路径：单实例守护 + .md 投递（移动端无此概念，整段跳过）
    #[cfg(desktop)]
    let lock_prefix = if cfg!(debug_assertions) { "dev-" } else { "" };

    // 早期路径：已有实例正在运行时（默认锁被占）的处理 —— 单实例守护。
    // - 有 .md 投递 → 转给已有实例打开 + 退出（双击 .md 的直觉行为，不开新窗）
    // - 否则       → 让已有实例把窗口前置 + 退出（避免误开第二个进程并发写坏 SQLite）
    #[cfg(desktop)]
    {
        let app_data_dir = early_app_data_dir();
        let _ = std::fs::create_dir_all(&app_data_dir);
        let default_lock = app_data_dir.join(format!("{}default.lock", lock_prefix));
        if is_default_lock_busy(&default_lock) {
            let md_paths = extract_md_paths_from_args(std::env::args().skip(1));
            if !md_paths.is_empty() {
                let _ = deliver_md_to_default(&app_data_dir, &md_paths);
            } else {
                let _ = ping_default_to_focus(&app_data_dir);
            }
            return;
        }
    }

    // ─── 跨平台共享插件 ────────────────────────
    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default();

    // 单实例守护（桌面端 **release** 专用）。**必须是第一个注册的插件**（官方要求：
    // 它要在其它插件初始化前抢先判定并退出重复进程）。
    //
    // 这不只是"少开一个窗口"的体验问题。多实例下两份进程各持一份内存设置，
    // 早期 saveThemeToStore() 是**全量覆写**——A 进程随便改个侧栏宽度，就会把自己那份
    // 陈旧的 editorHeadingNumber 一起刷下去，抹掉 B 进程刚打开的编号设置。
    // 用户反馈的"重启后标题编号没有了、要重新设置"就是这么来的。
    // （该根因已由「设置增量写盘」根治，见 store/index.ts 的 _lastPersisted。）
    //
    // 🔴 **debug 构建不注册**：插件的互斥体名是 `{identifier}-sim`，而 dev 与 prod
    // 用的是同一个 identifier（com.agilefr.kb）→ 装了正式版的机器上 `tauri dev`
    // 会被正式版的互斥体挡掉，二进制起来就立刻退出（实测：Running target\debug\...
    // 之后进程直接 exit 0），根本调不了。
    // 而本项目**自带**的那道锁（下方 early 路径的 `{dev-}default.lock`）本来就带
    // `dev-` 前缀 + dev 独立数据目录，dev/prod 天然隔离，且同样会把已有窗口前置。
    // 所以 debug 下交给它就够了，不需要也不能再叠一层不隔离的插件。
    #[cfg(all(desktop, not(debug_assertions)))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            // 第二次启动：把已有主窗口唤到前台（被最小化 / 缩到托盘时也能拉回来），
            // 而不是无声无息地退出——否则用户双击图标"没反应"，会以为程序坏了。
            // 顺带把窗口纠回用户上次所在的显示器（见 crate::window_memory）。
            crate::window_memory::show_main(app, "双开唤回");
        }));
    }

    builder = builder
        .plugin(app_flavor::plugin())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(
            tauri_plugin_log::Builder::default()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init());

    // ─── 桌面专属插件（移动端不可用：autostart / updater / global-shortcut）────
    #[cfg(desktop)]
    {
        builder = builder
            // 开机启动：传 `--start-minimized` 给系统注册项，启动时由下方 setup 判断是否隐藏窗口
            .plugin(tauri_plugin_autostart::init(
                tauri_plugin_autostart::MacosLauncher::LaunchAgent,
                Some(vec!["--start-minimized"]),
            ))
            .plugin(tauri_plugin_updater::Builder::new().build())
            // 更新下载状态（只此一份，各窗口通过 updater://state 事件同步）
            .manage(services::updater_download::UpdaterState::default())
            .plugin(tauri_plugin_global_shortcut::Builder::new().build());
    }

    // ─── macOS 应用菜单中文化 ─────────────────────
    // 不引入 i18n 框架，直接硬编码中文。Windows/Linux 默认不显示 menu bar，不受影响。
    // 不设置 menu 时 Tauri 在 macOS 上走 muda 内置英文常量（About/Services/Hide/Quit 等）。
    #[cfg(target_os = "macos")]
    {
        builder = builder.menu(build_chinese_app_menu);
    }

    let run_result = builder
        // ─── 应用初始化 ─────────────────────────────
        .setup(move |app| {
            // ⚠️ 第一步：立即显示主窗口，不依赖任何后续初始化成败。
            // 历史教训：tauri.conf.json 的 visible:false 启动隐藏窗口，靠 setup 末尾的
            // window.show() 显示。但 setup 闭包前面有 ~10 个 ? 错误传播点（fs/db/tray/...），
            // 任意一个失败都会让 setup 提前 Err return，window.show() 永远不调 → mac 白屏。
            // 改为 setup 第一行就 show，setup 中段失败也只是功能退化，不会黑屏。
            // 唯一例外：autostart --start-minimized 模式下面会重新 hide。
            // 仅桌面端：移动端 WebviewWindow 不提供 show/hide（系统管理可见性）
            #[cfg(desktop)]
            if let Some(window) = app.get_webview_window("main") {
                // 启动尺寸智能化：**首次启动**按主显示器逻辑分辨率给一个合适的默认尺寸。
                // 公式在 services::window_size::default_window_size（纯函数 + 单测锁住边界），
                // 「恢复窗口默认大小」Command 复用同一份，两处不会漂移。
                //
                // 高度系数 0.77 → 0.88（用户反馈"窗口再高点"）：1080p 上原来只有 832，而系统
                // 工作区是 1032（1080 减 48 任务栏），底下白空 200px；编辑器垂直开销（标签栏 +
                // 工具栏 + 标题 + 标签行 + 编辑器工具栏 3 行 + 链接状态条）实测约 434px，正文
                // 只剩 400px。抬到 950 后正文 516px（+29%），且 center() 后窗口占 65..1015，
                // 仍在工作区内不压任务栏。没敢再高：0.93 会到 1004，居中后底边 1042 越过工作区。
                // 2026-11-04 再 0.88 → 0.91 并加「≤ 屏高 − 96」：首页要一屏放下热力图（见 window_size）。
                //
                // 验证（w×h，括号内为该配置下的约束）：
                // - 1080p 100%      (logical 1920×1080): 1524×983   宽撞 floor，高走 91%
                // - 27" 2K 150% Win (logical 1707×960):  1524×864   宽走 floor 兜底，高走「屏高 − 96」
                // - 27" 2K 125% Win (logical 2048×1152): 1536×1048  适度放大
                // - 27" 2K 100%     (logical 2560×1440): 1700×1050  双向撞上限
                // - 旧本 1366×768  (logical 1366×768):  1297×730   屏幕 95%（屏比默认还小时退让）
                //
                // 取不到 monitor 时静默回落到 conf.json 默认尺寸。
                //
                // 这里先摆好「第一次见到这个显示器组合」时的默认几何：有逻辑尺寸基准就用基准，
                // 否则用公式，都在工作区内居中。见过的组合由下面的 window_memory::init 覆盖。
                if let Some(monitor) = window
                    .current_monitor()
                    .ok()
                    .flatten()
                    .or_else(|| window.primary_monitor().ok().flatten())
                {
                    let phys = monitor.size();
                    let scale = monitor.scale_factor().max(0.1);
                    let (target_w, target_h) = services::window_size::default_window_size(
                        phys.width as f64 / scale,
                        phys.height as f64 / scale,
                    );
                    let _ = window.set_size(tauri::LogicalSize::new(target_w, target_h));
                }
                commands::window::rescue_after_restore(&window);
                commands::window::fit_into_work_area(&window, true);

                // 位置记忆：按显示器组合分别记（见 window_memory）。旧版记录的文件名和新的不同，读出来给它打底。
                let legacy_placement = app.handle().path().app_config_dir().ok().and_then(|dir| {
                    let name = if cfg!(debug_assertions) { ".window-monitor-dev.json" } else { ".window-monitor.json" };
                    std::fs::read_to_string(dir.join(name)).ok()
                });
                crate::window_memory::init(
                    app.handle(),
                    true,
                    crate::window_memory::Options { legacy: legacy_placement, ..Default::default() },
                );

                // 记录存的是物理尺寸：上次退出时若缩放不对，这里按逻辑尺寸基准拉回来，再夹进工作区。
                // 必须在 show() 之前做完，否则用户会看到窗口先歪一下再跳正。
                commands::window::rescue_after_restore(&window);
                commands::window::fit_into_work_area(&window, false);

                // 几何全部落定后再建立「逻辑尺寸基准」——它是运行期跨 DPI 自愈的唯一依据
                // （副屏开关导致的缩放漂移靠它纠正，详见 commands/window.rs 顶部注释）。
                // 必须在 fit 之后调：基准要的是「用户想要的尺寸」，函数内部会优先采信存档，
                // 不会把 fit clamp 出来的结果误记成用户意图。
                commands::window::init_desired_logical_size(&window);

                // 🔴 Alt 键防护：必须在 show() 之前挂上。
                // 本窗口是无边框（decorations:false），而 tao 0.34 不拦 SC_KEYMENU ——
                // 按一下 Alt 就会让 Windows 进入系统菜单模态循环，把键鼠输入全截走、
                // WebView2 停止调度，表现为「白屏 + 任何按键没反应 + 关不掉，只能杀进程」。
                // 微信输入法的语音输入是长按 Alt，一晚上能撞四五次。详见 win_msg_guard。
                #[cfg(target_os = "windows")]
                services::win_msg_guard::install(&window);

                let _ = window.show();
                // 首次显示后补记一次所在屏（没有历史记录时，这就是第一条）
                crate::window_memory::capture_now(app.handle(), "启动显示后");
            }

            // framework 默认 app_data_dir：单实例锁 + 指针文件 + 迁移 marker 永远在这里。
            // dev 模式重定向到 `-dev` 隔离目录（见 `framework_app_data_dir` helper 注释）。
            let framework_app_data_dir = framework_app_data_dir(&app.handle())?;
            std::fs::create_dir_all(&framework_app_data_dir)?;

            // T-013 完整版：检测迁移 marker → 弹 splash 窗口跑迁移 → close splash
            // 必须放在 db init 之前（迁移会动 db 文件）
            // 仅桌面端：移动端无多窗口（splash），按 T-M013 重做迁移流程
            //
            // 🔴 迁移失败**绝不能**中断启动（历史教训，v1.52.0 线上事故）：
            // 这里原来是 `?` 直接上抛，setup 返 Err → Tauri 内部 expect → panic。
            // 用户旧数据目录在网盘挂载盘上、重装系统后客户端没运行，迁移一读源目录就报
            // `os error 362`，于是每次启动都崩、每次 marker 都还在，形成死循环 ——
            // 连进应用取消迁移的机会都没有。现在改为：失败只降级，marker 标 Crashed，
            // 指针按进度回滚，应用照常起来，让用户在界面里决定重试还是放弃。
            //
            // 用 read_startup_migration 而非 read_migration_marker：前者按状态过滤，
            // 把 `Crashed` 的 marker 挡在门外（失败原因多是环境性的，无脑重跑只会让用户
            // 每次开机白等一次失败画面），交由主窗口的 MigrationCrashNotice 让用户决策。
            #[cfg(desktop)]
            if let Ok(Some(marker)) =
                services::data_dir::DataDirResolver::read_startup_migration(&framework_app_data_dir)
            {
                if let Err(e) =
                    run_data_dir_migration_with_splash(app, &framework_app_data_dir, &marker)
                {
                    log::error!("[migration] 迁移失败，降级继续启动: {}", e);
                    match services::data_dir::DataDirResolver::mark_migration_crashed(
                        &framework_app_data_dir,
                        &e.to_string(),
                    ) {
                        // 一个文件都没搬走 → 指针回滚到源目录，本次启动仍旧用老数据
                        // （老数据完好无损，用户至少能正常干活）。
                        // 已经搬走一部分 → 数据分散在两处，回滚只会让用户看到"少了一半"，
                        // 此时保持指针指向新目录，由界面提示用户重试把剩下的搬完。
                        Ok(Some(m)) if m.completed_items.is_empty() => {
                            if let Err(e2) =
                                services::data_dir::DataDirResolver::rollback_pointer_to(
                                    &framework_app_data_dir,
                                    &m.from,
                                )
                            {
                                log::error!("[migration] 指针回滚失败: {}", e2);
                            }
                        }
                        Ok(Some(m)) => log::warn!(
                            "[migration] 已迁移 {} 项后失败，指针保持指向新目录 {}，等用户在界面里重试",
                            m.completed_items.len(),
                            m.to
                        ),
                        Ok(None) => {}
                        Err(e2) => log::error!("[migration] 标记迁移失败状态时出错: {}", e2),
                    }
                }
            }

            // T-013: 解析最终数据根目录（env > 指针文件 > 默认）
            // 注意 dev 模式旧数据迁移、单实例锁仍在 framework_app_data_dir 上做
            let resolved_data_dir =
                services::data_dir::DataDirResolver::resolve(&framework_app_data_dir)
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;
            log::info!(
                "[data_dir] 当前数据根: {} (source={:?})",
                resolved_data_dir.current_dir,
                resolved_data_dir.source
            );
            let data_dir_root = std::path::PathBuf::from(&resolved_data_dir.current_dir);
            std::fs::create_dir_all(&data_dir_root)?;

            // 单实例守护锁：仅桌面端有此概念（移动端天然单实例，无锁）
            #[cfg(desktop)]
            let lock_file = {
                // dev 模式旧数据迁移到 dev- 前缀目录
                if cfg!(debug_assertions) {
                    migrate_to_dev_prefix(&data_dir_root);
                }
                // 拿默认锁（这次真持有，存活到进程结束）
                // ⚠️ 锁文件刻意放 framework_app_data_dir（不是 data_dir_root）：
                //    用户改数据目录不应该突破单例约束
                let lock_file = acquire_default_lock(&framework_app_data_dir, lock_prefix);
                log::info!("单实例模式");
                lock_file
            };
            #[cfg(mobile)]
            let lock_file: Option<std::fs::File> = None;

            std::fs::create_dir_all(&data_dir_root)?;

            let db_path = data_dir_root.join(db_file_name());
            let db_path_str = db_path.to_string_lossy().to_string();

            // 数据库打开失败是"应用完全不可用"级别的故障，但**不能**直接 `?` 让 setup 返回 Err ——
            // 那样只会 exit(1)，用户看到一句错误就没有任何自救手段（历史上整库导入被中断
            // 写坏 app.db 后就是这个下场）。
            //
            // 改为：先尝试自动从导入前的自动备份恢复（`app.db.bak-*`，由 sync 导入流程滚动保留），
            // 恢复成功就照常启动；实在没救才把损坏库改名留档 + 用空库启动，
            // 让用户至少能进到界面里做导入 / 反馈，原始损坏文件也还留在磁盘上可送修。
            //
            // 🔴 但恢复流程**不是对所有失败都适用**：`SchemaTooNew`（用户装回了旧版应用）
            // 的库是完好的，走恢复只会把它改名留档 + 起个空库 —— 用户打开看到零笔记，
            // 以为数据全丢了。这类情况必须原样退出并说清楚"数据没动，去升级应用"。
            let db = match database::Database::init(&db_path_str) {
                Ok(db) => db,
                Err(e) if !services::db_recovery::should_attempt_recovery(&e) => {
                    log::error!("数据库打不开但不是文件损坏，拒绝进入恢复流程（数据未被改动）: {}", e);
                    // 文案不能带 Markdown：MessageBoxW 是纯文本，`**强调**` 会把星号原样显示出来
                    //
                    // `crash_handler` 整个模块是 `#[cfg(desktop)]`（见文件头 mod 声明），
                    // 这里漏了 gate 会让 Android target 直接 E0433 编不过。
                    // 移动端暂时只有上面那行日志 + 下面的退出：核心语义（拒绝恢复流程、
                    // 绝不动用户数据）两端一致，缺的只是那个原生提示框——移动端要弹什么、
                    // 用什么弹（notification？启动页？）是待定的产品决策。
                    #[cfg(desktop)]
                    if let crate::error::AppError::SchemaTooNew { db, app } = e {
                        // 常见于用户还原系统 / 装回旧版：手边未必有新安装包，
                        // 所以给出官网地址并提供一键打开（用户反馈）。
                        // 不再直接展示 `{e}` 里的 schema 编号——用户对不上号，
                        // 改说应用版本；编号留在末尾供反馈排查。
                        const SITE_URL: &str = "https://kb.ruoyi.plus/";
                        let ver = env!("CARGO_PKG_VERSION");
                        // MessageBoxW 只有「是 / 否」按钮，正文得说清点哪个；其它平台按钮带文字
                        let action_hint = if cfg!(windows) {
                            "点「是」打开官网下载最新版，点「否」关闭。"
                        } else {
                            "点「打开官网下载」即可前往下载最新版。"
                        };
                        crash_handler::show_startup_notice_with_link(
                            "知识库 - 需要升级应用",
                            &format!(
                                "你的数据是用更新版本的知识库保存的，当前安装的 v{ver} 打不开。\n\
                                 （常见于还原系统或装回了旧版本）\n\n\
                                 你的数据没有被改动，仍完整保存在：\n\
                                 {db_path_str}\n\n\
                                 请安装最新版本的知识库后再打开，官网：\n\
                                 {SITE_URL}\n\
                                 若确实要用旧版，请先整体备份上面这个目录。\n\n\
                                 {action_hint}\n\n\
                                 （数据格式版本 {db}，当前应用最高支持 {app}）"
                            ),
                            "打开官网下载",
                            SITE_URL,
                        );
                    } else {
                        // 迁移脚本出错、库被其他程序占用、磁盘满、没权限……库文件本身没坏，
                        // 不能换成空库，否则用户看到的就是笔记全没了
                        crash_handler::show_startup_notice(
                            "知识库 - 暂时无法打开数据库",
                            &format!(
                                "{e}\n\n\
                                 你的笔记没有被删除，数据库仍保存在：\n\
                                 {db_path_str}\n\n\
                                 可以先关闭其他可能占用它的程序（如接入了知识库的 AI 工具）、检查磁盘空间后重试。\n\
                                 如果升级后一直打不开，请把这段内容发给开发者，并先不要删除这个目录。\n\
                                 该目录下名为 app.db.before-upgrade-… 的文件是升级前的备份。"
                            ),
                        );
                    }
                    // 🔴 直接退出，不 `return Err`：setup 返回 Err 会被 Tauri
                    // `expect("Failed to setup app")` 变成 panic，于是用户在刚看完
                    // 那个友好提示之后，紧接着又吃一个"程序遇到问题，很抱歉"的崩溃框
                    // （crash_handler 里对此还有一层兜底，这里是第一道）。
                    std::process::exit(1);
                }
                Err(e) => {
                    log::error!("数据库打开失败: {}（进入恢复流程）", e);
                    match services::db_recovery::recover_or_fresh(&db_path, &e) {
                        Ok(db) => db,
                        Err(recover_err) => {
                            // 恢复本身做不下去（如 WAL 被占用无法安全留档）：已撤回改动，说明后退出。
                            // 不能 `?` 往上抛 —— setup 返回 Err 会变成崩溃框（见上一个分支的说明）
                            log::error!("数据库恢复失败，已放弃（数据未改动）: {}", recover_err);
                            #[cfg(desktop)]
                            crash_handler::show_startup_notice(
                                "知识库 - 暂时无法打开数据库",
                                &format!(
                                    "数据库文件损坏，自动恢复也没能进行：\n{recover_err}\n\n\
                                     你的数据库文件没有被删除，仍在：\n{db_path_str}\n\n\
                                     请先不要删除这个目录。"
                                ),
                            );
                            std::process::exit(1);
                        }
                    }
                }
            };
            log::info!("数据库初始化完成: {}", db_path_str);

            // 发现文件：把本次解析出的库路径和 sidecar 路径写到框架目录的 kb-mcp.json，
            // 外部客户端里不带 --db-path 的 kb-mcp、以及智码的「知识库助手」都靠它定位。
            // 每次启动都重写，用户迁移数据目录（需要重启）后自然跟上。写失败不影响启动。
            #[cfg(desktop)]
            {
                let d = kb_core::discovery::Discovery {
                    version: kb_core::discovery::DISCOVERY_VERSION,
                    db_path: db_path_str.clone(),
                    sidecar_path: commands::mcp::locate_sidecar_binary()
                        .map(|p| p.to_string_lossy().into_owned()),
                    app_version: app.package_info().version.to_string(),
                };
                if let Err(e) = kb_core::discovery::write(&framework_app_data_dir, &d) {
                    log::warn!("写 MCP 发现文件失败（外部 AI 客户端可能定位不到知识库）: {e}");
                }
            }

            // 资产目录均基于 data_dir_root（service 内部仍叫 app_data_dir，语义是"数据根"）。
            // 这三类素材目录属「可降级」初始化：创建失败只记 error 不中断启动——应用主体
            // （笔记 / 搜索 / 数据库）仍可用，仅对应的图片 / 附件 / PDF 功能在用到时各自报错。
            // 历史教训：此前用 ? 传播，任一目录创建失败就让 setup 返回 Err → 整个应用起不来。
            match services::image::ImageService::ensure_dir(&data_dir_root) {
                Ok(p) => log::info!("图片存储目录: {}", p.display()),
                Err(e) => log::error!("图片目录创建失败（图片功能降级，不影响启动）: {}", e),
            }
            match services::attachment::AttachmentService::ensure_dir(&data_dir_root) {
                Ok(p) => log::info!("附件存储目录: {}", p.display()),
                Err(e) => log::error!("附件目录创建失败（附件功能降级，不影响启动）: {}", e),
            }
            match services::pdf::PdfService::ensure_dir(&data_dir_root) {
                Ok(p) => log::info!("PDF 存储目录: {}", p.display()),
                Err(e) => log::error!("PDF 目录创建失败（PDF 功能降级，不影响启动）: {}", e),
            }

            // 绑定 PDFium 动态库（资源目录与实例无关）。各平台用各自的动态库格式：
            //   Windows: pdfium.dll  / macOS: libpdfium.dylib  / Linux: libpdfium.so
            // 如果 resources/pdfium/ 下缺对应平台的库文件，仅 log warn —— pdf-extract
            // 主路径仍可工作，只是失去 PDFium fallback 这条防扫描件兜底。
            // 仅桌面端：移动端 NDK 加载动态库受沙盒限制，不引入 PDFium
            #[cfg(desktop)]
            {
                #[cfg(target_os = "windows")]
                const PDFIUM_LIB: &str = "resources/pdfium/pdfium.dll";
                #[cfg(target_os = "macos")]
                const PDFIUM_LIB: &str = "resources/pdfium/libpdfium.dylib";
                #[cfg(target_os = "linux")]
                const PDFIUM_LIB: &str = "resources/pdfium/libpdfium.so";

                match app
                    .path()
                    .resolve(PDFIUM_LIB, tauri::path::BaseDirectory::Resource)
                {
                    Ok(lib_path) => match services::pdf::init_pdfium(&lib_path) {
                        Ok(()) => log::info!("PDFium 绑定成功: {}", lib_path.display()),
                        Err(e) => log::warn!(
                            "PDFium 绑定失败（fallback 不可用，仅 pdf-extract 路径可用）: {}",
                            e
                        ),
                    },
                    Err(e) => log::warn!("PDFium 资源路径解析失败: {}", e),
                }

                // #9 本地 OCR 引擎路径解析（RapidOCR-json sidecar，桌面端，跨平台）。
                // RapidOCR-json 三平台协议一致，仅二进制文件名不同：Windows 带 .exe，mac/Linux 无扩展名。
                // 各平台只需把对应二进制放进 resources/ocr/ 即可（当前仓库仅含 Windows exe，
                // mac/Linux 二进制见 resources/ocr/README.md）。解析不到 / 文件缺失 → OCR 优雅禁用。
                #[cfg(target_os = "windows")]
                const OCR_ENGINE: &str = "resources/ocr/RapidOCR-json.exe";
                #[cfg(not(target_os = "windows"))]
                const OCR_ENGINE: &str = "resources/ocr/RapidOCR-json";
                let ocr_exe = app
                    .path()
                    .resolve(OCR_ENGINE, tauri::path::BaseDirectory::Resource)
                    .ok()
                    .filter(|p| p.exists());
                match &ocr_exe {
                    Some(p) => log::info!("[ocr] 本地 OCR 引擎就绪: {}", p.display()),
                    None => log::info!(
                        "[ocr] 本地 OCR 引擎未随包分发（当前平台无 RapidOCR-json 二进制，OCR 功能不可用）"
                    ),
                }
                services::ocr::set_engine_path(ocr_exe);
            }

            match services::source_file::SourceFileService::ensure_dir(&data_dir_root) {
                Ok(p) => log::info!("源文件存储目录: {}", p.display()),
                Err(e) => log::error!("源文件目录创建失败（源文件写回降级，不影响启动）: {}", e),
            }

            // 把当前数据目录加进 asset protocol scope（递归）。
            // 静态 tauri.conf.json 里的 `$APPDATA/**` 只覆盖 OS 默认 app_data_dir，
            // 用户改自定义数据目录 / KB_DATA_DIR 后 kb_assets/pdfs/sources
            // 都会落到这条静态 scope 之外，导致 `convertFileSrc()` 出来的 asset URL 被 WebView 拒绝
            // → 图片/视频/PDF/附件全部加载失败。
            // 失败仅 log warn：素材渲染降级，不阻断启动。
            if let Err(e) = app
                .asset_protocol_scope()
                .allow_directory(&data_dir_root, true)
            {
                log::warn!(
                    "[asset_scope] 注册数据目录到 asset 协议失败（图片/PDF 可能无法显示）: {} ({})",
                    data_dir_root.display(),
                    e
                );
            } else {
                log::info!(
                    "[asset_scope] 已允许 asset 协议读取: {}",
                    data_dir_root.display()
                );
            }

            // ─── 启动 in-memory MCP server（kb-core）─────────────
            // tokio::io::duplex 当 transport，KbServer 跑在后台 task，
            // client 端存到 AppState 供 commands::mcp::* 用。
            // 失败不阻断启动 —— 用 Option 包装，commands 拿不到时报"未就绪"
            let mcp_internal = setup_internal_mcp(&db_path).map_or_else(
                |e| {
                    log::warn!(
                        "[mcp-internal] 初始化失败，自家 AI 对话页将无法用 MCP 内置工具: {e}"
                    );
                    None
                },
                |c| {
                    log::info!("[mcp-internal] in-memory MCP server 就绪（kb-core 27 工具）");
                    Some(c)
                },
            );
            let (mcp_internal, mcp_internal_db) = match mcp_internal {
                Some((client, db)) => (Some(client), Some(db)),
                None => (None, None),
            };

            // 注册全局状态
            let state = AppState::new(
                db,
                data_dir_root.clone(),
                mcp_internal,
                mcp_internal_db,
                lock_file,
            );

            // 若由"双击 md 文件"启动，暂存路径到 state，
            // 等前端 mount 完成后通过 take_pending_open_md_path 取走并打开
            // 仅桌面端：移动端无双击文件启动概念
            #[cfg(desktop)]
            if let Some(md_path) = extract_md_paths_from_args(std::env::args().skip(1))
                .into_iter()
                .next()
            {
                log::info!("[launch] 启动参数带入 md: {}", md_path);
                if let Ok(mut guard) = state.pending_open_md_path.lock() {
                    *guard = Some(md_path);
                }
            }

            // macOS 冷启动：Opened 事件早于 setup 到达时暂存在 EARLY_OPENED_MD，这里搬进 pending
            #[cfg(target_os = "macos")]
            if let Some(md_path) = EARLY_OPENED_MD
                .lock()
                .ok()
                .and_then(|mut g| g.take())
            {
                log::info!("[launch] macOS 冷启动 Opened 带入 md: {}", md_path);
                if let Ok(mut guard) = state.pending_open_md_path.lock() {
                    *guard = Some(md_path);
                }
            }

            app.manage(state);

            // 启动期清理 .sync-tmp-* 孤儿（上次崩溃 / kill 可能残留 VACUUM 副本 / push-zip / pull-zip）
            // 顶层扫，严格前缀匹配，不递归子目录 → 不会误删任何业务资产
            let cleaned = services::sync::SyncService::cleanup_orphan_temp_files(&data_dir_root);
            if cleaned > 0 {
                log::info!("[startup] 清理 {} 个同步临时孤儿文件", cleaned);
            }

            // 修复旧版本同步留下的"同一天两篇日记"（以后由每次 pull 收尾时合并）
            match services::daily_import::DailyImportService::merge_duplicate_dailies(
                &app.state::<AppState>().db,
            ) {
                Ok(n) if n > 0 => log::info!("[startup] 合并同日日记，{} 篇移入回收站", n),
                Ok(_) => {}
                Err(e) => log::warn!("[startup] 合并同日日记失败: {}", e),
            }

            // 窗口标题：dev build 追加 [DEV]，prod 保留 conf.json 默认标题
            // 仅桌面端：移动端无窗口标题概念（标题栏由系统/状态栏管理）
            #[cfg(desktop)]
            if cfg!(debug_assertions) {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.set_title("知识库 [DEV]");
                }
            }

            // 启动 .md 投递监听，接管双击 .md 文件转来的打开请求
            // ⚠️ 投递文件刻意走 framework_app_data_dir（不是 data_dir_root）：
            //    其他进程不知道当前用户配的自定义路径，必须用 OS 给的固定位置约定
            // 仅桌面端：移动端没有"双击 .md 启动"路径
            #[cfg(desktop)]
            {
                start_md_deliver_watcher(app.handle().clone(), framework_app_data_dir.clone());

                // 全局快捷键注册。单条注册失败只 log warn，不阻断启动；用户可在设置页改键/禁用
                services::shortcut::ShortcutService::register_all(
                    app.handle(),
                    &app.state::<AppState>().db,
                );
            }

            // 系统托盘（仅桌面端；移动端无托盘概念）
            // 用 if let Err 兜底而非 ?：tray 是辅助功能，失败不该让整个应用启动崩。
            // 历史教训：tray::setup_tray 在 mac 上失败（如 default_window_icon 返回 None）
            // 会让 setup 闭包提前 Err return，主窗永远 visible:false 导致白屏。
            #[cfg(desktop)]
            {
                if let Err(e) = tray::setup_tray(app) {
                    log::error!("[tray] 初始化失败（不影响主窗运行）: {}", e);
                } else {
                    log::info!("系统托盘初始化完成");
                }
            }

            // 恢复上次贴在桌面的待办便签（不抢焦点；单张失败只记日志）。
            // 开了「应用启动锁」就不自动恢复：便签不走锁屏门禁，启动即恢复等于没解锁就把待办
            // 摆在桌面上。这种情况用户进应用后从托盘 / 待办页手动打开。
            #[cfg(desktop)]
            {
                let state = app.state::<AppState>();
                let locked = services::app_lock::is_set(&state.db).unwrap_or(true);
                if locked {
                    log::info!("[task-widget] 已开启应用启动锁，跳过自动恢复桌面便签");
                } else {
                    services::task_widget::open_all(app.handle(), &state.data_dir, false);
                }
            }

            // 开机启动时若带 --start-minimized 参数 且 用户在设置里开启了"启动最小化到托盘"，
            // 则隐藏主窗口到托盘
            // 仅桌面端：移动端无 --start-minimized + 无托盘 + 无 window.hide
            #[cfg(desktop)]
            if std::env::args().any(|a| a == "--start-minimized") {
                let start_minimized = app
                    .state::<AppState>()
                    .db
                    .get_config("start_minimized")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1");
                if start_minimized {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.hide();
                        log::info!("[autostart] 启动最小化已启用，主窗口已隐藏到托盘");
                    }
                }
            }

            // 自动同步调度器
            // 仅桌面端：移动端按 T-M014/T-M026 走"手动同步 + 一键同步按钮"，后台常驻定时
            // 任务在移动端受系统限制（需 WorkManager 另做），故调度器暂桌面专属。
            // 注：S3 backend 本身已跨平台（rusty-s3，见 backend_s3.rs），此处 gate 与 S3 无关。
            #[cfg(desktop)]
            {
                let app_handle_sched = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    services::sync_scheduler::run_scheduler(app_handle_sched).await;
                });
                // V1 多端同步调度器：每分钟扫到期 backend 跑双向（pull → push）
                let app_handle_v1 = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    services::sync_v1_scheduler::run_v1_scheduler(app_handle_v1).await;
                });
            }

            // 待办定时提醒
            let app_handle_reminder = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                services::task_reminder::run_reminder_loop(app_handle_reminder).await;
            });

            // MCP HTTP 服务：上次用户开着的话，启动时按存的配置自动拉起，
            // 否则用户重启应用后要手动再开一次，很反直觉。
            #[cfg(desktop)]
            {
                let app_handle_mcp_http = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use crate::services::mcp_http as h;
                    let Some(state) = app_handle_mcp_http.try_state::<AppState>() else {
                        return;
                    };
                    let get = |k: &str| state.db.get_config(k).ok().flatten().unwrap_or_default();
                    if get(h::KEY_ENABLED) != "1" {
                        return;
                    }
                    let token = get(h::KEY_TOKEN);
                    if token.trim().is_empty() {
                        log::warn!("[mcp-http] 已启用但没有 Token，跳过自动启动");
                        return;
                    }
                    let port = get(h::KEY_PORT).parse::<u16>().unwrap_or(h::DEFAULT_PORT);
                    let db_path = state.data_dir.join(db_file_name());
                    let params = h::StartParams {
                        db_path,
                        port,
                        token,
                        writable: get(h::KEY_WRITABLE) == "1",
                        bind_lan: get(h::KEY_BIND_LAN) == "1",
                    };
                    if let Err(e) = h::start(&state.mcp_http, params).await
                    {
                        log::warn!("[mcp-http] 自动启动失败: {e}");
                    }
                });
            }

            // 局域网同步：上次开着的话启动时自动拉起（同 MCP HTTP）。
            // 只在桌面端：手机当主机是临时的，只在「当主机」页面开着时提供服务（离开页面就停），
            // 冷启动不该自己开监听端口
            #[cfg(desktop)]
            {
                let app_handle_lan = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let Some(state) = app_handle_lan.try_state::<AppState>() else {
                        return;
                    };
                    let enabled = state
                        .db
                        .get_config(crate::services::lan_sync::KEY_ENABLED)
                        .ok()
                        .flatten()
                        .as_deref()
                        == Some("1");
                    if !enabled {
                        return;
                    }
                    if let Err(e) = commands::lan_sync::start(&app_handle_lan, &state).await {
                        log::warn!("[lan-sync] 自动启动失败: {e}");
                    }
                });
            }

            // 文件夹自动导入：盯住用户指定目录，新落地的 .md 自动进库
            // （浏览器剪藏插件把网页存成 Markdown 后不用再手动导入）。
            // 默认关闭，循环里读 app_config 判断，没开启就空转。
            #[cfg(desktop)]
            {
                let app_handle_watch = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    services::folder_watch::run_folder_watch_loop(app_handle_watch).await;
                });
            }

            // 回收站自动清理：删除满 N 天（默认 30，回收站页可改）的笔记永久删除
            let app_handle_purge = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                services::trash::run_auto_purge_loop(app_handle_purge).await;
            });

            // 定时推送调度器（独立于待办提醒，骨架同源）
            let app_handle_push = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                services::push::scheduler::run_push_loop(app_handle_push).await;
            });

            // 外部写入侦测：外部 agent（kb-mcp 独立进程）/ in-memory MCP 写笔记后，
            // 轮询 PRAGMA data_version 感知变化并 emit("db:external-changed")，前端据此刷新列表。
            start_db_change_watcher(app.handle().clone());

            // setup 末尾再 show + set_focus 抢焦点：
            // - 主窗已在 setup 第一步 show 过，这里 show 是幂等的
            // - 真正作用是 set_focus：迁移 splash 关闭后 / 多窗口创建后把焦点拉回主窗
            // - autostart --start-minimized 模式下用户已选择隐藏到托盘，跳过此步
            // 仅桌面端：移动端 WebviewWindow 不提供 show/set_focus 方法
            #[cfg(desktop)]
            {
                let did_start_minimized = std::env::args().any(|a| a == "--start-minimized")
                    && app
                        .state::<AppState>()
                        .db
                        .get_config("start_minimized")
                        .ok()
                        .flatten()
                        .as_deref()
                        == Some("1");
                if !did_start_minimized {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                }
            }

            Ok(())
        })
        // ─── Command 注册 ───────────────────────────
        .invoke_handler(tauri::generate_handler![
            // MCP 内置 server（kb-core 27 工具）
            commands::mcp::mcp_internal_list_tools,
            commands::mcp::mcp_internal_call_tool,
            // #5 工具白名单（按需裁剪工具集省 token）
            commands::mcp::mcp_list_all_tools,
            commands::mcp::mcp_get_tool_whitelist,
            commands::mcp::mcp_set_tool_whitelist,
            commands::mcp::mcp_runtime_info,
            commands::mcp::mcp_get_claude_md_template,
            commands::mcp::mcp_list_servers,
            commands::mcp::mcp_create_server,
            commands::mcp::mcp_update_server,
            commands::mcp::mcp_delete_server,
            commands::mcp::mcp_set_server_enabled,
            // #8 插件层（插件 = 外部 MCP server）
            commands::mcp::plugin_install_from_manifest,
            commands::mcp::plugin_install_from_file,
            commands::mcp::plugin_scaffold,
            // #9 本地 OCR（RapidOCR sidecar，仅桌面端）
            #[cfg(desktop)]
            commands::ocr::ocr_available,
            #[cfg(desktop)]
            commands::ocr::ocr_image,
            #[cfg(desktop)]
            commands::ocr::ocr_pdf,
            // 软件更新（仅桌面端）
            #[cfg(desktop)]
            commands::updater::updater_check,
            #[cfg(desktop)]
            commands::updater::updater_state,
            #[cfg(desktop)]
            commands::updater::updater_start,
            #[cfg(desktop)]
            commands::updater::updater_pause,
            #[cfg(desktop)]
            commands::updater::updater_cancel,
            #[cfg(desktop)]
            commands::updater::updater_install,
            // 外部 MCP server 子进程仅桌面端
            #[cfg(desktop)]
            commands::mcp::mcp_external_list_tools,
            #[cfg(desktop)]
            commands::mcp::mcp_external_call_tool,
            commands::mcp::mcp_install_to_client,
            commands::mcp::mcp_uninstall_from_client,
            commands::mcp::mcp_check_install_status,
            // Claude Code / Codex 多实例接入 + CLAUDE.md / AGENTS.md 规则托管区
            commands::mcp::mcp_list_cli_instances,
            commands::mcp::mcp_install_cli_instance,
            commands::mcp::mcp_uninstall_cli_instance,
            commands::mcp::mcp_preview_cli_guidance,
            commands::mcp::mcp_apply_cli_guidance,
            commands::mcp::mcp_auto_update_clients,
            commands::mcp::mcp_get_setup_doc,
            commands::mcp::mcp_get_ai_writable,
            commands::mcp::mcp_set_ai_writable,
            commands::mcp::mcp_get_external_writable,
            commands::mcp::mcp_set_external_writable,
            // MCP HTTP 服务（桌面端专属：移动端不开监听端口）
            #[cfg(desktop)]
            commands::mcp::get_mcp_http_config,
            #[cfg(desktop)]
            commands::mcp::get_mcp_http_status,
            #[cfg(desktop)]
            commands::mcp::regenerate_mcp_http_token,
            #[cfg(desktop)]
            commands::mcp::start_mcp_http,
            #[cfg(desktop)]
            commands::mcp::stop_mcp_http,
            // 局域网同步（本机当主机）：桌面常驻；手机在「当主机」页面开着时临时开启
            commands::lan_sync::lan_sync_status,
            commands::lan_sync::lan_sync_enable,
            commands::lan_sync::lan_sync_disable,
            commands::lan_sync::lan_sync_pairing_payload,
            commands::lan_sync::lan_sync_reset_pairing,
            commands::lan_sync::lan_sync_forget_client,
            commands::lan_sync::lan_sync_set_interface,
            // 系统模块
            commands::system::greet,
            commands::system::get_system_info,
            commands::system::get_dashboard_stats,
            commands::system::get_writing_trend,
            commands::system::list_notes_written_on,
            commands::system::write_text_file,
            commands::system::read_text_file,
            commands::system::write_binary_file,
            commands::system::resolve_asset_absolute_path,
            commands::system::resolve_content_asset_rel,
            commands::system::copy_theme_bg,
            commands::system::clear_theme_bg,
            commands::system::path_exists,
            commands::system::export_diagnostics,
            commands::system::check_db_text_health,
            // 系统字体枚举（设置页自选字体，仅桌面端）
            #[cfg(desktop)]
            commands::font::list_system_fonts,
            // 配置模块
            commands::config::get_all_config,
            commands::config::get_config,
            commands::config::set_config,
            commands::config::delete_config,
            // 待办提醒自定义提示音（音频文件导入 / 列举 / 解析 / 删除）
            commands::reminder_sound::import_reminder_sound,
            commands::reminder_sound::list_reminder_sounds,
            commands::reminder_sound::resolve_reminder_sound,
            commands::reminder_sound::delete_reminder_sound,
            // 笔记模块
            commands::notes::create_note,
            commands::notes::update_note,
            commands::snapshot::list_note_snapshots,
            commands::snapshot::get_note_snapshot,
            commands::snapshot::create_note_snapshot,
            commands::scratch_policy::get_scratch_policy,
            commands::scratch_policy::set_scratch_policy,
            commands::snapshot::restore_note_snapshot,
            commands::snapshot::get_snapshot_usage,
            commands::snapshot::clear_note_snapshots,
            commands::snapshot::clear_snapshots_older_than,
            commands::snapshot::clear_all_snapshots,
            commands::notes::delete_note,
            commands::notes::get_note,
            commands::notes::get_notes_images,
            commands::notes::list_notes,
            commands::notes::toggle_pin,
            commands::notes::move_note_to_folder,
            commands::notes::reorder_notes,
            commands::notes::list_note_ids_for_reorder,
            commands::notes::move_notes_batch,
            commands::notes::trash_notes_batch,
            commands::notes::add_tags_to_notes_batch,
            commands::notes::set_note_hidden,
            // 白板模块（白板 = note_type='whiteboard' 的笔记，其余操作复用笔记命令）
            commands::whiteboard::create_whiteboard,
            commands::whiteboard::get_whiteboard_scene,
            commands::whiteboard::save_whiteboard_scene,
            commands::whiteboard::save_embedded_whiteboard,
            commands::whiteboard::load_embedded_whiteboard,
            commands::whiteboard::list_whiteboard_snapshots,
            commands::whiteboard::get_whiteboard_snapshot_scene,
            commands::whiteboard::create_whiteboard_snapshot,
            commands::whiteboard::restore_whiteboard_snapshot,
            commands::whiteboard::get_whiteboard_library,
            commands::whiteboard::save_whiteboard_library,
            commands::whiteboard::get_note_excerpts,
            commands::whiteboard::list_embedded_whiteboard_snapshots,
            commands::whiteboard::get_embedded_whiteboard_snapshot_scene,
            commands::whiteboard::restore_embedded_whiteboard_snapshot,
            commands::notes::list_hidden_notes,
            commands::notes::list_hidden_folder_ids,
            commands::notes::list_scratch_notes,
            commands::notes::set_note_scratch,
            // 隐藏笔记 PIN（UX 门禁，非真加密）
            commands::hidden_pin::is_hidden_pin_set,
            commands::hidden_pin::set_hidden_pin,
            commands::hidden_pin::verify_hidden_pin,
            commands::hidden_pin::clear_hidden_pin,
            commands::hidden_pin::get_hidden_pin_hint,
            // 应用启动锁（软锁 / 全局进入密码，非真加密）
            commands::app_lock::app_lock_status,
            commands::app_lock::app_lock_set_password,
            commands::app_lock::app_lock_verify,
            commands::app_lock::app_lock_disable,
            commands::app_lock::app_lock_get_hint,
            commands::app_lock::app_lock_set_auto_minutes,
            // T-014 网页剪藏
            commands::notes::clip_url_to_note,
            commands::notes::clip_url_to_html,
            // 多窗口 pop-out（笔记对照 / 双显示器分屏）
            #[cfg(desktop)]
            commands::notes::open_note_in_new_window,
            #[cfg(desktop)]
            commands::notes::open_mindmap_in_new_window,
            // T-007 笔记加密 / Vault
            commands::vault::vault_status,
            commands::vault::vault_setup,
            commands::vault::vault_unlock,
            commands::vault::vault_lock,
            commands::vault::encrypt_note,
            commands::vault::decrypt_note,
            commands::vault::disable_note_encrypt,
            // v74 加密文件夹
            commands::vault::encrypt_folder,
            commands::vault::decrypt_folder,
            commands::vault::count_plain_hidden_notes,
            commands::vault::encrypt_hidden_notes,
            // T-013 自定义数据目录
            commands::data_dir::get_data_dir_info,
            commands::data_dir::set_pending_data_dir,
            commands::data_dir::clear_pending_data_dir,
            commands::data_dir::set_pending_data_dir_with_migration,
            commands::data_dir::inspect_data_dir,
            commands::data_dir::get_db_recovery_notice,
            commands::data_dir::dismiss_db_recovery_notice,
            commands::data_dir::get_first_run_data_hint,
            commands::data_dir::dismiss_first_run_data_hint,
            commands::data_dir::cancel_pending_migration,
            commands::data_dir::retry_pending_migration,
            commands::data_dir::get_migration_marker,
            // T-024 同步 V1（多端真同步 + 多 backend）
            commands::sync_v1::sync_v1_list_backends,
            commands::sync_v1::sync_v1_get_backend,
            commands::sync_v1::sync_v1_create_backend,
            commands::sync_v1::sync_v1_update_backend,
            commands::sync_v1::sync_v1_delete_backend,
            commands::sync_v1::sync_v1_test_connection,
            commands::sync_v1::sync_v1_remote_data_hint,
            commands::sync_v1::sync_v1_read_remote_manifest,
            commands::sync_v1::sync_v1_read_settings,
            commands::sync_v1::sync_v1_write_settings,
            commands::sync_v1::sync_v1_push,
            commands::sync_v1::sync_v1_pull,
            commands::sync_v1::sync_v1_trigger_background_sync,
            commands::sync_v1::sync_v1_get_local_manifest,
            commands::sync_v1::sync_v1_rebuild_attachment_index,
            commands::sync_v1::sync_v1_gc_attachments,
            commands::sync_v1::sync_v1_list_conflicts,
            commands::sync_v1::sync_v1_resolve_conflict,
            // 文件夹模块
            commands::folders::create_folder,
            commands::folders::rename_folder,
            commands::folders::delete_folder,
            commands::folders::folder_subtree_stats,
            commands::folders::delete_folder_cascade,
            commands::folders::list_empty_folders,
            commands::folders::cleanup_empty_folders,
            commands::folders::list_folders,
            commands::folders::move_folder,
            commands::folders::reorder_folders,
            commands::folders::sort_child_folders,
            commands::folders::ensure_folder_path,
            commands::folders::set_folder_color,
            // 搜索模块
            commands::search::search_notes,
            // 回收站模块
            commands::trash::soft_delete_note,
            commands::trash::restore_note,
            commands::trash::permanent_delete_note,
            commands::trash::list_trash,
            commands::trash::empty_trash,
            commands::trash::restore_notes_batch,
            commands::trash::permanent_delete_notes_batch,
            commands::trash::get_trash_auto_purge,
            commands::trash::set_trash_auto_purge,
            // 每日笔记模块
            commands::daily::get_daily,
            commands::daily::get_or_create_daily,
            commands::daily::list_daily_dates,
            commands::daily::get_daily_neighbors,
            commands::daily::list_all_dailies,
            commands::daily::append_quick_capture,
            commands::daily::scan_daily_convert,
            commands::daily::apply_daily_convert,
            // 标签模块
            commands::tags::create_tag,
            commands::tags::list_tags,
            commands::tags::rename_tag,
            commands::tags::set_tag_color,
            commands::tags::set_tag_parent,
            commands::tags::reorder_tags,
            commands::tags::delete_tag,
            commands::tags::add_tag_to_note,
            commands::tags::remove_tag_from_note,
            commands::tags::get_note_tags,
            commands::tags::get_tags_for_notes,
            commands::tags::list_notes_by_tag,
            // 链接模块
            commands::links::sync_note_links,
            commands::links::get_backlinks,
            commands::links::get_backlink_counts,
            commands::links::get_note_link_summary,
            commands::links::rebuild_note_links,
            commands::links::search_link_targets,
            commands::links::find_note_id_by_title_loose,
            commands::links::get_graph_data,
            // AI 模块
            commands::ai::list_ai_models,
            commands::ai::create_ai_model,
            commands::ai::update_ai_model,
            commands::ai::delete_ai_model,
            commands::ai::set_default_ai_model,
            commands::ai::test_ai_model,
            // P0-1b：Key 不回显后，已保存模型的测试与分享各自走显式入口
            commands::ai::test_saved_ai_model,
            commands::ai::list_ai_provider_presets,
            commands::ai::verify_ai_model_endpoint,
            commands::ai::parse_ai_profile_text,
            commands::ai::ai_model_to_ai_profile,
            commands::ai::fix_legacy_ai_model,
            commands::ai::get_ai_model_api_key,
            commands::ai::list_ai_conversations,
            commands::ai::create_ai_conversation,
            commands::ai::delete_ai_conversation,
            commands::ai::delete_ai_conversations_before,
            commands::ai::rename_ai_conversation,
            commands::ai::update_ai_conversation_model,
            commands::ai::list_ai_messages,
            commands::ai::delete_ai_messages_from,
            commands::ai::send_ai_message,
            commands::ai::cancel_ai_generation,
            commands::ai::ai_write_assist,
            commands::ai::ai_suggest_prompt,
            commands::ai::cancel_ai_write_assist,
            commands::ai::ai_plan_today,
            commands::ai::ai_extract_task_from_text,
            commands::ai::ai_recognize_task,
            commands::ai::ai_plan_from_goal,
            // Excel 解析仅桌面端（calamine 移动端编译失败，T-M013 后再决策）
            #[cfg(desktop)]
            commands::ai::ai_plan_from_excel,
            #[cfg(desktop)]
            commands::ai::ai_parse_excel,
            commands::ai::ai_parse_attachment,
            commands::ai::undo_task_batch,
            commands::ai::ai_draft_note,
            commands::ai::set_ai_conversation_attached_notes,
            commands::ai::set_ai_conversation_scope_folder,
            commands::ai::set_ai_conversation_preset,
            commands::ai::get_ai_standing_notes,
            commands::ai::set_ai_standing_notes,
            commands::ai::archive_ai_conversation_to_note,
            commands::ai::fork_ai_conversation,
            commands::ai::get_ai_conversation_markdown,
            commands::ai::set_ai_conversation_pinned,
            commands::ai::get_or_create_companion_conversation,
            commands::ai::ai_resolve_import,
            // 提示词库模块
            commands::prompt::list_prompts,
            commands::prompt::get_prompt,
            commands::prompt::create_prompt,
            commands::prompt::update_prompt,
            commands::prompt::delete_prompt,
            commands::prompt::set_prompt_enabled,
            // 定时推送
            commands::push::list_push_jobs,
            commands::push::get_push_job,
            commands::push::create_push_job,
            commands::push::update_push_job,
            commands::push::delete_push_job,
            commands::push::set_push_job_enabled,
            commands::push::run_push_job_now,
            commands::push::list_push_run_logs,
            commands::push::get_push_popup_data,
            // 导入模块
            commands::import::scan_markdown_folder,
            commands::import::import_selected_files,
            commands::import::open_markdown_file,
            commands::import::take_pending_open_md_path,
            // 导出模块
            commands::export::export_notes,
            commands::export::export_folder_merged,
            commands::export::export_single_note,
            // T-020 导出 Word / HTML
            // Word 导出仅桌面端（docx_rs 移动端编译失败）
            #[cfg(desktop)]
            commands::export::export_single_note_to_word,
            commands::export::export_single_note_to_html,
            // R-005 PDF 导出：渲染 HTML 字符串供前端 iframe 打印
            commands::export::render_note_html_for_pdf,
            // R-005b 所见即所得打印：内嵌前端编辑器实时 DOM 的本地资源为 base64
            commands::export::inline_note_html_assets,
            commands::export::resolve_asset_data_urls,
            // 通用：前端生成的 PNG 落盘到用户选定路径（如表格导出图片）
            commands::export::export_png_to_file,
            // 笔记批量操作
            commands::notes::trash_all_notes,
            // 图片模块
            commands::image::save_note_image,
            commands::image::save_note_image_from_path,
            commands::image::download_image_to_assets,
            commands::image::delete_note_images,
            commands::image::get_images_dir,
            commands::image::get_image_blob,
            commands::image::copy_image_to_clipboard,
            // 孤儿素材统一清理（替代旧的 scan_orphan_images / clean_orphan_images）
            commands::orphan::scan_orphan_assets,
            commands::orphan::clean_orphan_assets,
            // 视频模块
            commands::videos::save_video,
            commands::videos::save_video_from_path,
            commands::videos::delete_note_videos,
            commands::videos::get_videos_dir,
            commands::videos::probe_video,
            commands::videos::transcode_video,
            // 附件模块（PDF/Office/ZIP/音视频等通用文件）
            commands::attachment::save_note_attachment,
            commands::attachment::save_note_attachment_from_path,
            commands::attachment::delete_note_attachments,
            commands::attachment::get_attachments_dir,
            #[cfg(desktop)]
            commands::attachment::preview_excel_attachment,
            commands::attachment::preview_text_attachment,
            // Excel 二维数据集（P1-3b）：解析入库 + 结构/行查询。
            // 仅桌面端 —— 依赖 calamine，Android target 编译失败
            #[cfg(desktop)]
            commands::dataset::import_attachment_datasets,
            #[cfg(desktop)]
            commands::dataset::list_attachment_datasets,
            #[cfg(desktop)]
            commands::dataset::get_dataset_schema,
            #[cfg(desktop)]
            commands::dataset::preview_dataset_rows,
            // 模板模块
            commands::template::list_templates,
            commands::template::get_template,
            commands::template::create_template,
            commands::template::update_template,
            commands::template::delete_template,
            commands::template::create_note_from_template,
            commands::template::create_template_from_note,
            commands::template::render_template_content,
            // Excel / ODS / CSV 导入为笔记（仅桌面端，依赖 calamine）
            #[cfg(desktop)]
            commands::excel_import::import_excel_files,
            // PDF 模块
            commands::pdf::import_pdfs,
            commands::pdf::get_pdf_absolute_path,
            // 通用源文件 / Word 模块
            commands::source_file::get_converter_status,
            commands::source_file::diagnose_doc_converter,
            commands::source_file::convert_doc_to_docx_base64,
            commands::source_file::attach_source_file,
            commands::source_file::get_source_file_absolute_path,
            commands::source_file::read_file_as_base64,
            // 外部 .md 写回（保存即同步原文件）
            commands::source_writeback::write_back_source_md,
            commands::source_writeback::clear_source_md_link,
            // 同步模块（V1/V2：本地 ZIP + WebDAV 全量快照）
            commands::sync::sync_export_to_file,
            commands::sync::sync_import_from_file,
            commands::sync::sync_webdav_test,
            commands::sync::sync_webdav_push,
            commands::sync::sync_webdav_pull,
            commands::sync::sync_webdav_preview,
            commands::sync::sync_webdav_list_snapshots,
            commands::sync::sync_save_webdav_password,
            commands::sync::sync_has_webdav_password,
            commands::sync::sync_get_webdav_password,
            commands::sync::sync_delete_webdav_password,
            commands::sync::sync_save_backup_password,
            commands::sync::sync_has_backup_password,
            commands::sync::sync_get_backup_password,
            commands::sync::sync_delete_backup_password,
            commands::sync::sync_list_history,
            commands::sync::sync_scheduler_reload,
            // 闪卡 + FSRS 复习
            commands::cards::create_card,
            commands::cards::list_cards,
            commands::cards::get_card,
            commands::cards::list_due_cards,
            commands::cards::update_card_content,
            commands::cards::delete_card,
            commands::cards::review_card,
            commands::cards::get_card_stats,
            commands::cards::list_card_review_logs,
            // 待办附件
            commands::task_attachment::list_task_attachments,
            commands::task_attachment::add_task_attachment,
            commands::task_attachment::add_task_attachment_from_path,
            commands::task_attachment::add_task_attachment_from_url,
            commands::task_attachment::load_paste_image,
            commands::task_attachment::delete_task_attachment,
            commands::task_attachment::reorder_task_attachments,
            // 待办模块
            commands::tasks::list_tasks,
            commands::tasks::get_task,
            commands::tasks::list_subtasks,
            commands::tasks::create_task,
            commands::tasks::update_task,
            commands::tasks::toggle_task_status,
            commands::tasks::abandon_task,
            commands::tasks::restore_abandoned_task,
            commands::tasks::set_task_kanban_stage,
            commands::tasks::delete_task,
            commands::tasks::delete_tasks_batch,
            commands::tasks::restore_deleted_tasks,
            commands::tasks::complete_tasks_batch,
            commands::tasks::add_task_link,
            commands::tasks::remove_task_link,
            commands::tasks::get_task_stats,
            commands::tasks::snooze_task_reminder,
            commands::tasks::complete_task_occurrence,
            commands::tasks::search_tasks,
            // 笔记任务：汇总笔记里的 - [ ]，勾选写回
            commands::note_tasks::list_note_tasks,
            commands::note_tasks::toggle_note_task,
            // 待办桌面便签（仅桌面端）
            #[cfg(desktop)]
            commands::task_widget::task_widget_list,
            #[cfg(desktop)]
            commands::task_widget::task_widget_get,
            #[cfg(desktop)]
            commands::task_widget::task_widget_create,
            #[cfg(desktop)]
            commands::task_widget::task_widget_update,
            #[cfg(desktop)]
            commands::task_widget::task_widget_save_bounds,
            #[cfg(desktop)]
            commands::task_widget::task_widget_close,
            #[cfg(desktop)]
            commands::task_widget::task_widget_toggle_all,
            #[cfg(desktop)]
            commands::task_widget::task_widget_set_dock_busy,
            // 全局快捷键（仅桌面端；移动端无此概念）
            #[cfg(desktop)]
            commands::shortcut::list_shortcut_bindings,
            #[cfg(desktop)]
            commands::shortcut::set_shortcut_binding,
            #[cfg(desktop)]
            commands::shortcut::reset_shortcut_binding,
            #[cfg(desktop)]
            commands::shortcut::disable_shortcut_binding,
            // 窗口尺寸（仅桌面端；移动端窗口由系统管理）
            #[cfg(desktop)]
            commands::window::reset_window_size,
            #[cfg(desktop)]
            commands::window::show_main_window,
            // 待办分类
            commands::tasks::list_task_categories,
            commands::tasks::create_task_category,
            commands::tasks::update_task_category,
            commands::tasks::delete_task_category,
            // 项目（v41，配合甘特图）
            commands::projects::list_projects,
            commands::projects::get_project,
            commands::projects::create_project,
            commands::projects::update_project,
            commands::projects::delete_project,
            // Dataview 块（v1.12 最简，5 个固定模板查询）
            commands::dataview::dataview_recent_notes,
            commands::dataview::dataview_notes_by_tag,
            commands::dataview::dataview_notes_by_folder,
            commands::dataview::dataview_pending_tasks,
            commands::dataview::dataview_tasks_by_project,
            // 语音识别（ASR）
            commands::asr::asr_get_config,
            commands::asr::asr_save_config,
            commands::asr::asr_test_connection,
            commands::asr::asr_transcribe_audio,
            // 移动端"检查更新"（桌面端走 tauri-plugin-updater，无此命令）
            #[cfg(mobile)]
            commands::mobile_update::check_mobile_update,
            #[cfg(mobile)]
            commands::mobile_update::download_mobile_update,
            #[cfg(mobile)]
            commands::mobile_update::install_mobile_update,
            #[cfg(mobile)]
            commands::mobile_update::can_install_mobile_update,
            #[cfg(mobile)]
            commands::mobile_update::open_install_permission_settings,
        ])
        // ─── 窗口事件处理 ─────────────────────────
        .on_window_event(|window, event| {
            // ─── 跨 DPI / 显示器热插拔的几何自愈（仅主窗口）───
            // 只有主窗口参与：子窗口（popout-* / push-popup-* / emergency-*）的几何
            // 各自由 builder 决定，不该被基准机制接管。
            #[cfg(desktop)]
            if window.label() == "main" {
                // 显示器记忆：位置记录 / 拓扑变化 / 最小化恢复纠偏 + [winpos] 诊断日志
                // （只处理 Moved / Resized / ScaleFactorChanged）
                {
                    use tauri::Manager;
                    crate::window_memory::on_window_event(window.app_handle(), event);
                }
                // on_window_event 给的是 `&Window`，而几何工具函数统一收 `&WebviewWindow`
                // （与 fit_into_work_area 同口径），这里按 label 取一次。
                let resolve = || {
                    use tauri::Manager;
                    window.app_handle().get_webview_window("main")
                };
                match event {
                    WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                        if let Some(w) = resolve() {
                            commands::window::schedule_geometry_reconcile(&w, *scale_factor);
                        }
                    }
                    WindowEvent::Resized(_) => {
                        if let Some(w) = resolve() {
                            commands::window::note_user_resize(&w);
                        }
                    }
                    _ => {}
                }
            }

            if let WindowEvent::CloseRequested { api, .. } = event {
                // 关闭决策只对主窗口生效（要读 app_config 里的 window.close_action）。
                // 子窗口（emergency-*、migration-splash 等）的 close 应该自然完成，
                // 否则 emit 出的 app:close-requested 会被主窗 CloseRequestedListener 接到
                // 误弹"关闭/最小化"询问框。
                if window.label() != "main" {
                    return;
                }
                api.prevent_close();
                let _ = window.emit("app:close-requested", ());
                // 🔴 前端探活：prevent_close 把窗口的生死完全交给了 WebView 里的
                // CloseRequestedListener —— 只要 WebView 白屏 / 渲染进程崩了，这个窗口
                // 就再也关不掉（关闭按钮本身也在 WebView 里），用户只剩任务管理器一条路。
                // 这里起一个看门狗：前端收到事件会立刻回一个 app:close-ack，
                // 超时没等到就判定前端已死，直接退出进程。
                //
                // 不怕误杀：ack 是前端监听器的第一行、无任何 await 前置，活着必然秒回；
                // 也不怕丢数据：WebView 都没响应了，草稿本来就已经救不回来
                // （已落库的部分不受影响，autosave 走的是 Rust 侧 DB）。
                #[cfg(desktop)]
                close_watchdog::arm(window.app_handle().clone());
            }
        })
        .build(tauri::generate_context!())
        .map(|app| {
            app.run(|handle, event| {
                // macOS 双击 / "打开方式" 关联文件走 Apple Event（application:openURLs:），
                // 既不进 argv、也不会触发 single-instance，所以 argv 那条路在 Mac 上永远拿不到路径，
                // 表现为只启动应用停在默认页。必须在这里接 RunEvent::Opened。
                #[cfg(target_os = "macos")]
                if let tauri::RunEvent::Opened { urls } = &event {
                    let paths = extract_md_paths_from_args(
                        urls.iter()
                            .filter_map(|u| u.to_file_path().ok())
                            .map(|p| p.to_string_lossy().into_owned()),
                    );
                    if let Some(first) = paths.first() {
                        log::info!("[launch] macOS Opened 事件带入 md: {}", first);
                        // 冷启动：Opened 先于前端 mount，靠 pending 让前端挂载后取走；
                        // 热启动：前端已在监听，靠事件即时打开（前端收到事件时会顺手清掉 pending）。
                        // 注意：冷启动时 Opened 会早于 setup，AppState 还没 manage，
                        // 此时先存进 EARLY_OPENED_MD，由 setup 搬进 pending（否则路径直接丢失）。
                        if let Some(state) = handle.try_state::<AppState>() {
                            if let Ok(mut guard) = state.pending_open_md_path.lock() {
                                *guard = Some(first.clone());
                            }
                        } else if let Ok(mut guard) = EARLY_OPENED_MD.lock() {
                            *guard = Some(first.clone());
                        }
                        for p in &paths {
                            let _ = handle.emit("open-md-file", p.clone());
                        }
                        crate::window_memory::show_main(handle, "macOS 打开文件");
                    }
                }
                // macOS：点 Dock 图标 → 唤回主窗口。
                // 关窗时主窗口被 hide() 收进托盘，macOS 只会自动还原「最小化」的窗口、不管隐藏的 ——
                // 不接这个事件，点 Dock 图标毫无反应，只能去顶部菜单栏的托盘图标唤回。
                // 不看 has_visible_windows：别的子窗口开着时它也是 true，但用户点 Dock 要的是主窗口。
                #[cfg(target_os = "macos")]
                if let tauri::RunEvent::Reopen { .. } = &event {
                    crate::window_memory::show_main(handle, "Dock 图标");
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (handle, event);
            });
        });

    // 不再用 .expect() 把启动 / 运行错误升级成"无日志的静默 panic"——那正是线上
    // "窗口闪一下就消失、却查不到任何原因"的根因之一。改为：记录崩溃日志 + 弹原生对话框，
    // 再以非零码受控退出，保证用户有感知、开发者有据可查。
    #[cfg(desktop)]
    if let Err(err) = run_result {
        crash_handler::report_fatal(
            early_app_data_dir().join("crash"),
            &format!("Tauri 运行 / 初始化失败，应用无法启动：{err}"),
        );
        std::process::exit(1);
    }
    #[cfg(not(desktop))]
    if let Err(err) = run_result {
        eprintln!("Tauri 运行 / 初始化失败，应用无法启动：{err}");
        std::process::exit(1);
    }
}

/// dev 模式首次启动时，把旧的无前缀数据自动迁移到 dev- 前缀
/// （只在 cfg!(debug_assertions) 下调用；迁移失败仅记日志，不阻断启动）
#[cfg(debug_assertions)]
fn migrate_to_dev_prefix(data_dir: &std::path::Path) {
    let pairs: &[(&str, &str)] = &[
        ("app.db", "dev-app.db"),
        ("app.db-shm", "dev-app.db-shm"),
        ("app.db-wal", "dev-app.db-wal"),
        ("kb_assets", "dev-kb_assets"),
        ("settings.json", "dev-settings.json"),
    ];
    for (old, new) in pairs {
        let old_p = data_dir.join(old);
        let new_p = data_dir.join(new);
        if old_p.exists() && !new_p.exists() {
            match std::fs::rename(&old_p, &new_p) {
                Ok(_) => log::info!("[dev 迁移] {} → {}", old_p.display(), new_p.display()),
                Err(e) => log::warn!(
                    "[dev 迁移失败] {} → {}: {}",
                    old_p.display(),
                    new_p.display(),
                    e
                ),
            }
        }
    }
}

#[cfg(not(debug_assertions))]
#[allow(dead_code)]
fn migrate_to_dev_prefix(_data_dir: &std::path::Path) {}

// 全局快捷键的注册 / 派发 / 缓存逻辑全部在 services::shortcut 中
