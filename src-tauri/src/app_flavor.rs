//! 开发版 / 正式版的区分 —— 前后端同一个结论。
//!
//! 🔴 判定依据是编译模式 `cfg!(debug_assertions)`：数据目录（`com.agilefr.kb-dev`）、
//! `dev-` 文件前缀、MCP 条目名 `knowledge-base-dev` 等后端逻辑早就按它分，这里不另立标准。
//!
//! 本模块补的是两件以前漏掉的事：
//! 1. **前端拿到同一个结论**：以前前端用 `import.meta.env.DEV`，它只在 Vite 开发服务器下为真 ——
//!    `tauri build --debug` 出来的调试版后端是开发版、前端却当自己是正式版，偏好写进正式版的 `settings.json`。
//!    现在由插件在页面脚本运行前注入 `window.__KB_DEV_BUILD__`，前端以它为准（见 `src/lib/appFlavor.ts`）。
//! 2. **identifier 分开**：开发版用 `tauri.conf.dev.json` 把 identifier 换成 `com.agilefr.kb-dev`
//!    （`pnpm tauri:dev` / `pnpm tauri:build:debug` 自动带上），WebView 存储、插件存储目录都与正式版分开。
//!    以前开发版写的 `dev-settings.json` 落在正式版目录里，首次以新 identifier 启动时搬过来。

use std::path::Path;

use tauri::plugin::{Builder, TauriPlugin};
use tauri::Runtime;

/// 正式版 identifier（与 `tauri.conf.json` 一致，改它会让老用户的数据目录对不上）
pub const PROD_IDENTIFIER: &str = "com.agilefr.kb";
/// 开发版 identifier（与 `tauri.conf.dev.json` 一致，也是开发版数据目录名）
pub const DEV_IDENTIFIER: &str = "com.agilefr.kb-dev";

/// 开发版偏好文件名（前端 store 与 `services::sync` 同口径）
const DEV_SETTINGS_FILE: &str = "dev-settings.json";

/// 本进程是不是开发版
pub fn is_dev_build() -> bool {
    cfg!(debug_assertions)
}

fn init_script() -> String {
    format!("window.__KB_DEV_BUILD__ = {};", is_dev_build())
}

/// 注入前端标识 + 启动检查。插件在建窗口之前初始化，搬迁偏好文件不会和前端读 store 抢跑。
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("kb-flavor")
        .js_init_script(init_script())
        .setup(|app, _api| {
            let identifier = app.config().identifier.clone();
            if let Some(warn) = identifier_mismatch(is_dev_build(), &identifier) {
                log::warn!("[flavor] {warn}");
            }
            #[cfg(desktop)]
            if is_dev_build() && identifier == DEV_IDENTIFIER {
                use tauri::Manager;
                match app.path().app_data_dir() {
                    Ok(dev_dir) => migrate_dev_settings(&dev_dir),
                    Err(e) => log::warn!("[flavor] 取开发版数据目录失败，跳过偏好迁移: {e}"),
                }
            }
            Ok(())
        })
        .build()
}

/// 编译模式与 identifier 对不上时给一句提示（不阻断启动）
fn identifier_mismatch(dev_build: bool, identifier: &str) -> Option<String> {
    match (dev_build, identifier == DEV_IDENTIFIER) {
        (true, false) => Some(format!(
            "调试编译却用了 identifier `{identifier}`：WebView 存储、偏好文件会和正式版混在一起。\
             请用 `pnpm tauri:dev` / `pnpm tauri:build:debug`（带 tauri.conf.dev.json）"
        )),
        (false, true) => Some(format!(
            "正式编译却用了开发版 identifier `{identifier}`，数据目录与正式版不一致"
        )),
        _ => None,
    }
}

/// 把以前落在正式版目录里的 `dev-settings.json` 搬到开发版目录。
///
/// - 正式版目录那份更新（或开发版目录没有）→ 开发版目录原有的改名留底（`.bak-before-dev-id`），再复制过来；
/// - 不管搬没搬，正式版目录那份都改名为 `.moved-to-kb-dev`（留底、且下次不再迁移），不删除任何文件。
fn migrate_dev_settings(dev_dir: &Path) {
    let Some(parent) = dev_dir.parent() else { return };
    let src = parent.join(PROD_IDENTIFIER).join(DEV_SETTINGS_FILE);
    if !src.is_file() {
        return;
    }
    match migrate_file(&src, &dev_dir.join(DEV_SETTINGS_FILE)) {
        Ok(true) => log::info!("[flavor] 已把正式版目录里的 {DEV_SETTINGS_FILE} 搬到开发版目录"),
        Ok(false) => log::info!("[flavor] 开发版目录的 {DEV_SETTINGS_FILE} 更新，保留它；正式版目录那份已改名留底"),
        Err(e) => log::warn!("[flavor] 迁移 {DEV_SETTINGS_FILE} 失败（不影响启动）: {e}"),
    }
}

/// 返回是否用 src 覆盖了 dst
fn migrate_file(src: &Path, dst: &Path) -> std::io::Result<bool> {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let src_newer = match (modified(src), modified(dst)) {
        (_, None) => true,
        (Some(s), Some(d)) => s > d,
        (None, Some(_)) => false,
    };
    if src_newer {
        if let Some(dir) = dst.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if dst.exists() {
            std::fs::rename(dst, with_suffix(dst, ".bak-before-dev-id"))?;
        }
        std::fs::copy(src, dst)?;
    }
    std::fs::rename(src, with_suffix(src, ".moved-to-kb-dev"))?;
    Ok(src_newer)
}

fn with_suffix(p: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kb-flavor-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(PROD_IDENTIFIER)).expect("建测试目录");
        dir
    }

    fn set_mtime(p: &Path, t: SystemTime) {
        let f = fs::File::options().write(true).open(p).expect("打开");
        f.set_modified(t).expect("改 mtime");
    }

    #[test]
    fn identifiers_are_frozen() {
        assert_eq!(PROD_IDENTIFIER, "com.agilefr.kb");
        assert_eq!(DEV_IDENTIFIER, "com.agilefr.kb-dev");
    }

    #[test]
    fn mismatch_detection() {
        assert!(identifier_mismatch(true, PROD_IDENTIFIER).is_some());
        assert!(identifier_mismatch(false, DEV_IDENTIFIER).is_some());
        assert!(identifier_mismatch(true, DEV_IDENTIFIER).is_none());
        assert!(identifier_mismatch(false, PROD_IDENTIFIER).is_none());
    }

    #[test]
    fn init_script_matches_build() {
        assert_eq!(init_script(), format!("window.__KB_DEV_BUILD__ = {};", cfg!(debug_assertions)));
    }

    #[test]
    fn newer_prod_copy_replaces_old_dev_copy_and_keeps_backups() {
        let root = scratch("newer");
        let dev_dir = root.join(DEV_IDENTIFIER);
        fs::create_dir_all(&dev_dir).expect("建开发版目录");
        let src = root.join(PROD_IDENTIFIER).join(DEV_SETTINGS_FILE);
        let dst = dev_dir.join(DEV_SETTINGS_FILE);
        fs::write(&dst, "old").expect("写旧");
        fs::write(&src, "new").expect("写新");
        let now = SystemTime::now();
        set_mtime(&dst, now - Duration::from_secs(3600));
        set_mtime(&src, now);

        migrate_dev_settings(&dev_dir);

        assert_eq!(fs::read_to_string(&dst).expect("读"), "new");
        assert_eq!(fs::read_to_string(with_suffix(&dst, ".bak-before-dev-id")).expect("读留底"), "old");
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(with_suffix(&src, ".moved-to-kb-dev")).expect("读"), "new");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn older_prod_copy_does_not_overwrite_and_runs_once() {
        let root = scratch("older");
        let dev_dir = root.join(DEV_IDENTIFIER);
        fs::create_dir_all(&dev_dir).expect("建开发版目录");
        let src = root.join(PROD_IDENTIFIER).join(DEV_SETTINGS_FILE);
        let dst = dev_dir.join(DEV_SETTINGS_FILE);
        fs::write(&src, "stale").expect("写");
        fs::write(&dst, "current").expect("写");
        let now = SystemTime::now();
        set_mtime(&src, now - Duration::from_secs(3600));
        set_mtime(&dst, now);

        migrate_dev_settings(&dev_dir);
        migrate_dev_settings(&dev_dir); // 第二次：源已改名，什么都不做

        assert_eq!(fs::read_to_string(&dst).expect("读"), "current");
        assert!(!with_suffix(&dst, ".bak-before-dev-id").exists());
        assert!(with_suffix(&src, ".moved-to-kb-dev").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_dev_copy_gets_created() {
        let root = scratch("missing");
        let dev_dir = root.join(DEV_IDENTIFIER);
        let src = root.join(PROD_IDENTIFIER).join(DEV_SETTINGS_FILE);
        fs::write(&src, "x").expect("写");

        migrate_dev_settings(&dev_dir);

        assert_eq!(fs::read_to_string(dev_dir.join(DEV_SETTINGS_FILE)).expect("读"), "x");
        let _ = fs::remove_dir_all(&root);
    }
}
