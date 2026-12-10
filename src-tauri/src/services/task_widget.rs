//! 待办桌面便签：把一个待办列表「贴」在桌面上的无边框小窗（仅桌面端）。
//!
//! 一张便签 = 一个筛选条件（今天 / 重要 / 全部未完成 / 某分类），可同时开多张。
//! 窗口 label = `task-widget-{id}`，加载 `#/task-widget/{id}`；权限见 capabilities/task-widget.json。
//!
//! ## 配置存哪
//! 存 `{data_dir}/task-widgets.json`（开发版 `task-widgets-dev.json`），**不进数据库**：
//! - 便签摆在哪、多大是这台电脑的事（屏幕各不相同），不该参与多端同步
//! - 不进数据库就不用升 schema，旧版应用 / MCP 打开新库不受影响
//! - 放 data_dir 而不是 app_config_dir：多开实例各有各的数据目录，配置天然分开
//!   （否则实例 2 会恢复出实例 1 的便签，拿着对方的分类 id 去查自己的库）
//!
//! ## 窗口
//! 先 `visible(false)` 建窗，前端首帧画完再自己 show（同 quick-add，避免白屏闪一下）。
//! 层级三选一：top = always_on_top / normal / bottom = always_on_bottom（贴桌面，默认）。
//! 置顶时拖到屏幕边缘会贴边自动隐藏，逻辑在 services::task_widget_dock。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::error::AppError;

pub const LABEL_PREFIX: &str = "task-widget-";
/// 每张便签一个 WebView（几十 MB），数量设个上限
pub const MAX_WIDGETS: usize = 8;

const DEFAULT_W: f64 = 300.0;
const DEFAULT_H: f64 = 380.0;
const MIN_W: f64 = 220.0;
const MIN_H: f64 = 120.0;

const VIEWS: &[&str] = &["today", "important", "todo", "category"];
const COLORS: &[&str] = &["yellow", "blue", "green", "pink", "purple", "dark"];
const LAYERS: &[&str] = &["top", "normal", "bottom"];

#[cfg(debug_assertions)]
const STORE_FILENAME: &str = "task-widgets-dev.json";
#[cfg(not(debug_assertions))]
const STORE_FILENAME: &str = "task-widgets.json";

/// 读-改-写整份文件的互斥锁：几个 Command 可能在不同线程同时改（拖动存位置 + 改颜色）
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn default_true() -> bool {
    true
}

/// 一张便签的配置
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TaskWidget {
    pub id: i64,
    /// today / important / todo / category
    pub view: String,
    /// view = category 时必填
    #[serde(default)]
    pub category_id: Option<i64>,
    /// yellow / blue / green / pink / purple / dark
    pub color: String,
    /// top / normal / bottom
    pub layer: String,
    /// 逻辑像素坐标；None = 还没摆过，按默认位置放
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    pub width: f64,
    pub height: f64,
    /// false = 用户点了 ✕；配置保留，下次贴同一个列表时复用
    pub visible: bool,
    /// 是否显示今天已完成的
    #[serde(default = "default_true")]
    pub show_done: bool,
    /// 置顶时拖到屏幕边缘是否自动缩进去（像 QQ 那样）。旧配置没有这个字段，默认开
    #[serde(default = "default_true")]
    pub edge_hide: bool,
}

/// 前端改设置时传的增量；不传的字段不动
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskWidgetPatch {
    pub view: Option<String>,
    pub category_id: Option<i64>,
    pub color: Option<String>,
    pub layer: Option<String>,
    pub show_done: Option<bool>,
    pub edge_hide: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    widgets: Vec<TaskWidget>,
}

// ─── 纯逻辑（可单测）─────────────────────────────

fn check_one_of(kind: &str, value: &str, allowed: &[&str]) -> Result<(), AppError> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(AppError::InvalidInput(format!(
            "未知的便签{}：{}",
            kind, value
        )))
    }
}

fn check_view(view: &str, category_id: Option<i64>) -> Result<(), AppError> {
    check_one_of("视图", view, VIEWS)?;
    if view == "category" && category_id.is_none() {
        return Err(AppError::InvalidInput("按分类显示时必须选一个分类".into()));
    }
    Ok(())
}

/// 同一个列表只贴一张：已有就复用（包括之前被 ✕ 掉的）
fn find_same(list: &[TaskWidget], view: &str, category_id: Option<i64>) -> Option<usize> {
    list.iter()
        .position(|w| w.view == view && (view != "category" || w.category_id == category_id))
}

fn next_id(list: &[TaskWidget]) -> i64 {
    list.iter().map(|w| w.id).max().unwrap_or(0) + 1
}

fn apply_patch(w: &mut TaskWidget, patch: TaskWidgetPatch) -> Result<(), AppError> {
    if let Some(view) = patch.view {
        let cat = if view == "category" {
            patch.category_id.or(w.category_id)
        } else {
            None
        };
        check_view(&view, cat)?;
        w.view = view;
        w.category_id = cat;
    } else if let Some(cat) = patch.category_id {
        if w.view == "category" {
            w.category_id = Some(cat);
        }
    }
    if let Some(color) = patch.color {
        check_one_of("颜色", &color, COLORS)?;
        w.color = color;
    }
    if let Some(layer) = patch.layer {
        check_one_of("层级", &layer, LAYERS)?;
        w.layer = layer;
    }
    if let Some(v) = patch.show_done {
        w.show_done = v;
    }
    if let Some(v) = patch.edge_hide {
        w.edge_hide = v;
    }
    Ok(())
}

/// 显示器矩形（逻辑像素）：x, y, w, h
type Rect = (f64, f64, f64, f64);

/// 便签标题栏是否还落在某块屏幕上：换显示器 / 拔掉副屏后，旧坐标可能跑到屏幕外，
/// 那样用户既看不到也拖不回来。只要求标题栏左段有 60×20 的区域可见。
fn title_bar_visible(x: f64, y: f64, rects: &[Rect]) -> bool {
    rects.iter().any(|&(rx, ry, rw, rh)| {
        x + 60.0 > rx && x < rx + rw - 20.0 && y >= ry - 4.0 && y + 20.0 < ry + rh
    })
}

/// 没摆过（或摆在屏幕外）的便签：放主屏右上角，按序号错开，免得多张叠成一张
fn default_position(screen: Rect, width: f64, ordinal: usize) -> (f64, f64) {
    let (rx, ry, rw, _) = screen;
    let step = 28.0 * (ordinal % 6) as f64;
    ((rx + rw - width - 40.0 - step).max(rx), ry + 60.0 + step)
}

// ─── 配置文件 ───────────────────────────────────

fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join(STORE_FILENAME)
}

fn load_unlocked(data_dir: &Path) -> Vec<TaskWidget> {
    let path = store_path(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    match serde_json::from_str::<StoreFile>(&text) {
        Ok(f) => f.widgets,
        Err(e) => {
            // 文件坏了不阻塞启动：当作没有便签，下次保存会覆盖
            log::warn!(
                "[task-widget] 配置解析失败，按空处理: {} ({})",
                path.display(),
                e
            );
            Vec::new()
        }
    }
}

fn save_unlocked(data_dir: &Path, widgets: &[TaskWidget]) -> Result<(), AppError> {
    let text = serde_json::to_string_pretty(&StoreFile {
        widgets: widgets.to_vec(),
    })
    .map_err(|e| AppError::Custom(format!("便签配置序列化失败: {}", e)))?;
    // 先写临时文件再 rename：写到一半断电不会留下半个 JSON
    let path = store_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 加锁读-改-写；闭包返回 Err 时不落盘
fn modify<T>(
    data_dir: &Path,
    f: impl FnOnce(&mut Vec<TaskWidget>) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = load_unlocked(data_dir);
    let out = f(&mut list)?;
    save_unlocked(data_dir, &list)?;
    Ok(out)
}

pub fn list(data_dir: &Path) -> Vec<TaskWidget> {
    let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_unlocked(data_dir)
}

pub fn get(data_dir: &Path, id: i64) -> Result<TaskWidget, AppError> {
    list(data_dir)
        .into_iter()
        .find(|w| w.id == id)
        .ok_or_else(|| AppError::NotFound(format!("便签 {} 不存在", id)))
}

// ─── 窗口 ───────────────────────────────────────

/// 这张便签要不要贴边自动隐藏：只在置顶时有意义（普通 / 贴桌面的窗口缩到边上会被别的窗口盖住，找不回来）
pub fn edge_hide_active(w: &TaskWidget) -> bool {
    w.layer == "top" && w.edge_hide
}

pub fn label_of(id: i64) -> String {
    format!("{}{}", LABEL_PREFIX, id)
}

fn screen_rects(app: &AppHandle) -> Vec<Rect> {
    app.available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let sf = m.scale_factor();
            let p = m.position().to_logical::<f64>(sf);
            let s = m.size().to_logical::<f64>(sf);
            (p.x, p.y, s.width, s.height)
        })
        .collect()
}

fn primary_rect(app: &AppHandle) -> Option<Rect> {
    let m = app.primary_monitor().ok().flatten()?;
    let sf = m.scale_factor();
    let p = m.position().to_logical::<f64>(sf);
    let s = m.size().to_logical::<f64>(sf);
    Some((p.x, p.y, s.width, s.height))
}

fn resolve_position(app: &AppHandle, w: &TaskWidget, ordinal: usize) -> Option<(f64, f64)> {
    if let (Some(x), Some(y)) = (w.x, w.y) {
        if title_bar_visible(x, y, &screen_rects(app)) {
            return Some((x, y));
        }
        log::info!("[task-widget] 便签 {} 的位置不在任何屏幕内，挪回主屏", w.id);
    }
    primary_rect(app).map(|r| default_position(r, w.width, ordinal))
}

/// 切换层级。分两步、中间隔一小段时间：
///
/// 实测（tao 0.37 / Windows）：同一批里先清「贴桌面」、紧接着设「置顶」，有时置顶不生效，
/// 窗口还压在最底层。tao 的这两个开关都是 `SetWindowPos(SWP_ASYNCWINDOWPOS)` 异步投递，
/// 再加上贴桌面靠 `WM_WINDOWPOSCHANGING` 把 Z 序强行改成 HWND_BOTTOM，挨着发时处理顺序不稳定。
/// 先把两个标志都清掉、等它们落定，再设目标层级，验收里反复切换都稳定。
fn apply_layer(win: &tauri::WebviewWindow, layer: &str) {
    let _ = win.set_always_on_bottom(false);
    let _ = win.set_always_on_top(false);
    let win = win.clone();
    let layer = layer.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        match layer.as_str() {
            "top" => {
                let _ = win.set_always_on_top(true);
            }
            "bottom" => {
                let _ = win.set_always_on_bottom(true);
            }
            // 从「贴桌面」切回普通时，窗口还压在所有窗口最下面（HWND_NOTOPMOST 对本来就不是
            // 置顶的窗口不起作用），用户会以为便签没了 —— 提到普通窗口的最上面。
            // 不用 set_focus：Windows 不让后台进程抢前台（托盘 / 主窗口里改层级时便签不在前台），
            // 实测会提不上来。先置顶再取消置顶：取消置顶的窗口会排到所有普通窗口最前面，且不抢焦点。
            _ => {
                let _ = win.set_always_on_top(true);
                std::thread::sleep(std::time::Duration::from_millis(150));
                let _ = win.set_always_on_top(false);
            }
        }
    });
}

/// 打开（或前置）某张便签的窗口。`ordinal` 只用于没摆过位置时错开默认位置。
fn open_window(
    app: &AppHandle,
    w: &TaskWidget,
    ordinal: usize,
    focus: bool,
) -> Result<(), AppError> {
    let label = label_of(w.id);
    super::task_widget_dock::configure(app, w.id, edge_hide_active(w));
    if let Some(win) = app.get_webview_window(&label) {
        let _ = win.unminimize();
        let _ = win.show();
        if focus {
            let _ = win.set_focus();
        }
        return Ok(());
    }

    let url = format!("index.html#/task-widget/{}", w.id);
    let mut builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App(url.into()))
        .title("待办便签")
        .inner_size(w.width.max(MIN_W), w.height.max(MIN_H))
        .min_inner_size(MIN_W, MIN_H)
        .resizable(true)
        // 不给最大化 / 最小化：便签就是一张小纸，最小化后又不进任务栏，等于找不回来
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .shadow(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false);
    if let Some((x, y)) = resolve_position(app, w, ordinal) {
        builder = builder.position(x, y);
    }
    builder = match w.layer.as_str() {
        "top" => builder.always_on_top(true),
        "bottom" => builder.always_on_bottom(true),
        _ => builder,
    };

    #[cfg(debug_assertions)]
    let builder = builder.devtools(true);

    builder
        .build()
        .map_err(|e| AppError::Custom(format!("便签窗口创建失败: {}", e)))?;
    Ok(())
}

/// 贴一个列表到桌面。同一个列表已经贴过就复用那张（重新显示并前置），不重复创建。
pub fn create(
    app: &AppHandle,
    data_dir: &Path,
    view: &str,
    category_id: Option<i64>,
    color: Option<String>,
) -> Result<TaskWidget, AppError> {
    let category_id = if view == "category" {
        category_id
    } else {
        None
    };
    check_view(view, category_id)?;
    if let Some(c) = &color {
        check_one_of("颜色", c, COLORS)?;
    }

    let (widget, ordinal) = modify(data_dir, |list| {
        if let Some(i) = find_same(list, view, category_id) {
            list[i].visible = true;
            if let Some(c) = &color {
                list[i].color = c.clone();
            }
            return Ok((list[i].clone(), i));
        }
        let shown = list.iter().filter(|w| w.visible).count();
        if shown >= MAX_WIDGETS {
            return Err(AppError::InvalidInput(format!(
                "最多同时贴 {} 张便签，先关掉一张再贴",
                MAX_WIDGETS
            )));
        }
        let w = TaskWidget {
            id: next_id(list),
            view: view.to_string(),
            category_id,
            color: color.clone().unwrap_or_else(|| "yellow".into()),
            layer: "bottom".into(),
            x: None,
            y: None,
            width: DEFAULT_W,
            height: DEFAULT_H,
            visible: true,
            show_done: true,
            edge_hide: true,
        };
        list.push(w.clone());
        Ok((w, list.len() - 1))
    })?;

    open_window(app, &widget, ordinal, true)?;
    Ok(widget)
}

/// 改设置；层级立即作用到窗口
pub fn update(
    app: &AppHandle,
    data_dir: &Path,
    id: i64,
    patch: TaskWidgetPatch,
) -> Result<TaskWidget, AppError> {
    let widget = modify(data_dir, |list| {
        let w = list
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| AppError::NotFound(format!("便签 {} 不存在", id)))?;
        apply_patch(w, patch)?;
        Ok(w.clone())
    })?;
    if let Some(win) = app.get_webview_window(&label_of(id)) {
        apply_layer(&win, &widget.layer);
    }
    super::task_widget_dock::configure(app, id, edge_hide_active(&widget));
    Ok(widget)
}

/// 前端拖动 / 改大小后防抖回写
pub fn save_bounds(
    data_dir: &Path,
    id: i64,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), AppError> {
    if !(x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite()) {
        return Err(AppError::InvalidInput("便签位置参数无效".into()));
    }
    modify(data_dir, |list| {
        if let Some(w) = list.iter_mut().find(|w| w.id == id) {
            w.x = Some(x);
            w.y = Some(y);
            w.width = width.max(MIN_W);
            w.height = height.max(MIN_H);
        }
        Ok(())
    })
}

/// ✕：关窗口、记下不再显示；配置保留，下次贴同一个列表时复用位置和颜色
pub fn close(app: &AppHandle, data_dir: &Path, id: i64) -> Result<(), AppError> {
    modify(data_dir, |list| {
        if let Some(w) = list.iter_mut().find(|w| w.id == id) {
            w.visible = false;
        }
        Ok(())
    })?;
    super::task_widget_dock::forget(id);
    if let Some(win) = app.get_webview_window(&label_of(id)) {
        let _ = win.destroy();
    }
    Ok(())
}

/// 当前有没有便签窗口正显示着
fn any_shown(app: &AppHandle) -> bool {
    app.webview_windows()
        .iter()
        .any(|(label, win)| label.starts_with(LABEL_PREFIX) && win.is_visible().unwrap_or(false))
}

/// 打开所有「没被 ✕ 掉」的便签。`focus` = 是否前置（启动恢复时不抢焦点）。
pub fn open_all(app: &AppHandle, data_dir: &Path, focus: bool) {
    for (i, w) in list(data_dir).iter().enumerate().filter(|(_, w)| w.visible) {
        if let Err(e) = open_window(app, w, i, focus) {
            log::warn!("[task-widget] 恢复便签 {} 失败: {}", w.id, e);
        }
    }
}

/// 托盘 / 快捷键：有便签显示着 → 全部收起（只藏窗口，不改配置）；
/// 否则全部打开；一张都没有 → 新建一张「今天」。返回操作后是否处于显示状态。
pub fn toggle_all(app: &AppHandle, data_dir: &Path) -> Result<bool, AppError> {
    if any_shown(app) {
        for (label, win) in app.webview_windows() {
            if label.starts_with(LABEL_PREFIX) {
                let _ = win.hide();
            }
        }
        return Ok(false);
    }
    if list(data_dir).iter().any(|w| w.visible) {
        open_all(app, data_dir, true);
    } else {
        create(app, data_dir, "today", None, None)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widget(id: i64, view: &str, cat: Option<i64>) -> TaskWidget {
        TaskWidget {
            id,
            view: view.into(),
            category_id: cat,
            color: "yellow".into(),
            layer: "bottom".into(),
            x: None,
            y: None,
            width: DEFAULT_W,
            height: DEFAULT_H,
            visible: true,
            show_done: true,
            edge_hide: true,
        }
    }

    #[test]
    fn same_list_is_reused() {
        let list = vec![widget(1, "today", None), widget(2, "category", Some(5))];
        assert_eq!(find_same(&list, "today", None), Some(0));
        assert_eq!(find_same(&list, "category", Some(5)), Some(1));
        assert_eq!(
            find_same(&list, "category", Some(6)),
            None,
            "不同分类是不同的便签"
        );
        assert_eq!(find_same(&list, "important", None), None);
        assert_eq!(next_id(&list), 3);
        assert_eq!(next_id(&[]), 1);
    }

    #[test]
    fn patch_validates_and_keeps_category_consistent() {
        let mut w = widget(1, "today", None);
        assert!(
            apply_patch(
                &mut w,
                TaskWidgetPatch {
                    view: Some("category".into()),
                    ..Default::default()
                }
            )
            .is_err(),
            "切到分类视图必须带分类"
        );
        apply_patch(
            &mut w,
            TaskWidgetPatch {
                view: Some("category".into()),
                category_id: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((w.view.as_str(), w.category_id), ("category", Some(3)));
        // 切回别的视图时清掉分类，免得 find_same 误判
        apply_patch(
            &mut w,
            TaskWidgetPatch {
                view: Some("important".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(w.category_id, None);
        assert!(apply_patch(
            &mut w,
            TaskWidgetPatch {
                color: Some("red".into()),
                ..Default::default()
            }
        )
        .is_err());
        assert!(apply_patch(
            &mut w,
            TaskWidgetPatch {
                layer: Some("float".into()),
                ..Default::default()
            }
        )
        .is_err());
        apply_patch(
            &mut w,
            TaskWidgetPatch {
                layer: Some("top".into()),
                show_done: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((w.layer.as_str(), w.show_done), ("top", false));
    }

    #[test]
    fn off_screen_position_is_detected() {
        let screens = [(0.0, 0.0, 1920.0, 1080.0), (1920.0, 0.0, 1280.0, 1024.0)];
        assert!(title_bar_visible(100.0, 100.0, &screens));
        assert!(title_bar_visible(2000.0, 500.0, &screens), "副屏上");
        assert!(
            !title_bar_visible(3500.0, 100.0, &screens),
            "副屏拔掉后的旧坐标"
        );
        assert!(
            !title_bar_visible(100.0, -300.0, &screens),
            "标题栏在屏幕上方外面"
        );
        assert!(
            !title_bar_visible(100.0, 1075.0, &screens),
            "标题栏在屏幕下沿外面"
        );
    }

    #[test]
    fn default_positions_are_staggered() {
        let screen = (0.0, 0.0, 1920.0, 1080.0);
        let a = default_position(screen, 300.0, 0);
        let b = default_position(screen, 300.0, 1);
        assert_eq!(a, (1580.0, 60.0));
        assert_ne!(a, b);
    }

    #[test]
    fn store_round_trip_and_bad_file() {
        let dir = std::env::temp_dir().join(format!("kb-task-widget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(list(&dir).is_empty(), "没有文件 = 没有便签");

        modify(&dir, |l| {
            l.push(widget(1, "today", None));
            Ok(())
        })
        .unwrap();
        save_bounds(&dir, 1, 10.0, 20.0, 100.0, 50.0).unwrap();
        let w = get(&dir, 1).unwrap();
        assert_eq!((w.x, w.y), (Some(10.0), Some(20.0)));
        assert_eq!(
            (w.width, w.height),
            (MIN_W, MIN_H),
            "小于最小尺寸时抬到最小"
        );

        std::fs::write(store_path(&dir), "{ not json").unwrap();
        assert!(list(&dir).is_empty(), "坏文件不报错，按空处理");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
