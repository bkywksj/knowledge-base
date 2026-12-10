//! 待办便签「贴边自动隐藏」（像 QQ 主面板那样）：仅对层级 = 置顶、且没关掉贴边隐藏的便签生效。
//!
//! 行为：
//! - 把便签拖到屏幕 左 / 右 / 上 边缘（离边缘 ≤ `SNAP_LOGICAL`）松手 → 贴齐边缘，进入贴边状态
//! - 鼠标离开便签超过 `HIDE_DELAY` → 缩进屏幕外，只露 `STRIP_LOGICAL` 宽的一条
//! - 鼠标碰到露出的那条 → 立即滑出；拖离边缘 → 退出贴边状态
//! - 便签里正在输入 / 开着设置面板（前端报 busy）时不收起，免得打字打到一半窗口跑了
//! - 边缘外侧还有别的显示器时不算「屏幕边缘」（否则会缩到相邻屏幕上），下边缘是任务栏也不做
//!
//! ## 为什么在 Rust 侧轮询而不是前端
//! 便签缩进屏幕外后大半个窗口不可见，WebView2 / WKWebView 会按「被遮挡」节流定时器和鼠标事件，
//! 而且露出的几像素正好是无边框窗口的缩放热区，鼠标事件不一定进得了网页。
//! 这里一个后台线程每 100ms 读一次光标和窗口位置，跟网页状态无关，最稳。
//!
//! ## 线程与锁
//! 状态表 `DOCKS` 只在纯计算时短暂加锁；查询显示器、`set_position` 都在锁外做。
//! 托盘菜单（主线程）会调 `configure`，而 tauri 的部分窗口 API 要派发到主线程同步等待，
//! 拿着锁去调它们会和主线程互等死锁。
//!
//! 坐标一律物理像素（光标、窗口、显示器都是物理像素，免得多屏不同缩放时来回换算出错）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, PhysicalPosition};

use super::task_widget::LABEL_PREFIX;

/// 离边缘多近算「拖到边上」（逻辑像素）
const SNAP_LOGICAL: f64 = 20.0;
/// 收起后露出的宽度（逻辑像素）。屏幕边缘鼠标会被挡住，几像素就够碰到
const STRIP_LOGICAL: f64 = 5.0;
/// 判断鼠标是否还在便签上时，往外放宽的余量（逻辑像素）：贴着边框移动别误收
const HOVER_MARGIN_LOGICAL: f64 = 6.0;
/// 鼠标离开多久后收起
const HIDE_DELAY: Duration = Duration::from_millis(600);
/// 位置多久不变才算「拖完了」，再判断要不要贴边
const SETTLE: Duration = Duration::from_millis(450);
/// 自己挪窗口后，这段时间里的位置变化不算用户拖动
const IGNORE_AFTER_SET: Duration = Duration::from_millis(400);
const TICK: Duration = Duration::from_millis(100);
const IDLE_TICK: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
}

/// 物理像素矩形：x, y, w, h
pub type IRect = (i32, i32, i32, i32);

// ─── 纯逻辑（可单测）─────────────────────────────

fn contains(r: IRect, px: i32, py: i32) -> bool {
    px >= r.0 && px < r.0 + r.2 && py >= r.1 && py < r.1 + r.3
}

fn center(r: IRect) -> (i32, i32) {
    (r.0 + r.2 / 2, r.1 + r.3 / 2)
}

/// 窗口所在的显示器：中心点落在哪块就是哪块；都不在（跨屏 / 半出屏）取重叠面积最大的
pub fn monitor_of(win: IRect, monitors: &[IRect]) -> Option<usize> {
    let (cx, cy) = center(win);
    if let Some(i) = monitors.iter().position(|&m| contains(m, cx, cy)) {
        return Some(i);
    }
    let overlap = |m: IRect| {
        let w = (win.0 + win.2).min(m.0 + m.2) - win.0.max(m.0);
        let h = (win.1 + win.3).min(m.1 + m.3) - win.1.max(m.1);
        if w > 0 && h > 0 {
            w as i64 * h as i64
        } else {
            0
        }
    };
    monitors
        .iter()
        .enumerate()
        .map(|(i, &m)| (i, overlap(m)))
        .filter(|&(_, a)| a > 0)
        .max_by_key(|&(_, a)| a)
        .map(|(i, _)| i)
}

/// 便签是否贴在某条屏幕边缘上。
///
/// - `work`：所在显示器的工作区（去掉任务栏）
/// - `others`：**其它**显示器的整块矩形；边缘外侧紧挨着别的屏幕时不算边缘
/// - `snap`：离边缘多近算贴上（物理像素），窗口超出边缘也算
///
/// 同时靠近两条边（角落）时取更近的那条。
pub fn detect_edge(win: IRect, work: IRect, others: &[IRect], snap: i32) -> Option<Edge> {
    let (wx, wy, ww, _) = win;
    let (ax, ay, aw, _) = work;
    let (cx, cy) = center(win);
    let mut best: Option<(Edge, i32)> = None;
    let mut consider = |edge: Edge, dist: i32, probe: (i32, i32)| {
        if dist > snap {
            return;
        }
        if others.iter().any(|&m| contains(m, probe.0, probe.1)) {
            return;
        }
        if best.map_or(true, |(_, d)| dist < d) {
            best = Some((edge, dist));
        }
    };
    // dist 可能为负（窗口已经越过边缘），越过的也算贴上
    consider(Edge::Left, wx - ax, (ax - 2, cy));
    consider(Edge::Right, (ax + aw) - (wx + ww), (ax + aw + 1, cy));
    consider(Edge::Top, wy - ay, (cx, ay - 2));
    best.map(|(e, _)| e)
}

fn clamp_axis(v: i32, lo: i32, len: i32, size: i32) -> i32 {
    // 窗口比工作区还大时贴住起点
    v.min(lo + len - size).max(lo)
}

/// 贴边展开时的位置：紧贴边缘，另一个方向夹在工作区内
pub fn shown_pos(edge: Edge, win: IRect, work: IRect) -> (i32, i32) {
    let (wx, wy, ww, wh) = win;
    let (ax, ay, aw, ah) = work;
    match edge {
        Edge::Left => (ax, clamp_axis(wy, ay, ah, wh)),
        Edge::Right => (ax + aw - ww, clamp_axis(wy, ay, ah, wh)),
        Edge::Top => (clamp_axis(wx, ax, aw, ww), ay),
    }
}

/// 收起时的位置：缩到边缘外，只露 `strip` 物理像素
pub fn hidden_pos(edge: Edge, win: IRect, work: IRect, strip: i32) -> (i32, i32) {
    let (sx, sy) = shown_pos(edge, win, work);
    let (_, _, ww, wh) = win;
    let (ax, ay, aw, _) = work;
    match edge {
        Edge::Left => (ax - ww + strip, sy),
        Edge::Right => (ax + aw - strip, sy),
        Edge::Top => (sx, ay - wh + strip),
    }
}

fn grow(r: IRect, m: i32) -> IRect {
    (r.0 - m, r.1 - m, r.2 + 2 * m, r.3 + 2 * m)
}

// ─── 状态 ───────────────────────────────────────

#[derive(Debug)]
struct Dock {
    /// 层级 = 置顶且开着贴边隐藏
    enabled: bool,
    /// 前端报的「正在输入 / 开着设置」
    busy: bool,
    last_rect: Option<IRect>,
    stable_since: Instant,
    /// 这次停稳后判断过要不要贴边了
    evaluated: bool,
    edge: Option<Edge>,
    /// 贴边时所在显示器的工作区和缩放
    work: IRect,
    scale: f64,
    hidden: bool,
    /// 展开时的位置：收起后恢复用、保存位置时代替收起后的坐标
    shown_at: (i32, i32),
    outside_since: Option<Instant>,
    ignore_until: Instant,
}

impl Dock {
    fn new(enabled: bool) -> Self {
        let now = Instant::now();
        Dock {
            enabled,
            busy: false,
            last_rect: None,
            stable_since: now,
            evaluated: false,
            edge: None,
            work: (0, 0, 0, 0),
            scale: 1.0,
            hidden: false,
            shown_at: (0, 0),
            outside_since: None,
            ignore_until: now,
        }
    }

    fn undock(&mut self) {
        self.edge = None;
        self.hidden = false;
        self.outside_since = None;
    }
}

static DOCKS: Mutex<Option<HashMap<i64, Dock>>> = Mutex::new(None);
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

fn with_docks<T>(f: impl FnOnce(&mut HashMap<i64, Dock>) -> T) -> T {
    let mut g = DOCKS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// 建窗 / 改层级时调用：设置这张便签要不要贴边隐藏。关掉时如果正缩着，下一拍会滑出来。
pub fn configure(app: &AppHandle, id: i64, enabled: bool) {
    with_docks(|m| {
        m.entry(id).or_insert_with(|| Dock::new(enabled)).enabled = enabled;
    });
    ensure_watcher(app);
}

/// 前端：开始 / 结束输入、打开 / 关上设置面板
pub fn set_busy(id: i64, busy: bool) {
    with_docks(|m| {
        if let Some(d) = m.get_mut(&id) {
            d.busy = busy;
            if busy {
                d.outside_since = None;
            }
        }
    });
}

/// 便签关掉了
pub fn forget(id: i64) {
    with_docks(|m| {
        m.remove(&id);
    });
}

/// 正缩在边缘外时返回展开位置（逻辑像素），保存位置时用它代替屏幕外的坐标
pub fn shown_pos_if_hidden(id: i64) -> Option<(f64, f64)> {
    with_docks(|m| {
        m.get(&id).filter(|d| d.hidden).map(|d| {
            (
                d.shown_at.0 as f64 / d.scale,
                d.shown_at.1 as f64 / d.scale,
            )
        })
    })
}

// ─── 后台轮询 ───────────────────────────────────

fn ensure_watcher(app: &AppHandle) {
    if WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::Builder::new()
        .name("task-widget-dock".into())
        .spawn(move || loop {
            let busy = tick(&app);
            std::thread::sleep(if busy { TICK } else { IDLE_TICK });
        })
        .map_err(|e| log::warn!("[task-widget] 贴边隐藏线程启动失败: {}", e))
        .ok();
}

/// 一次窗口采样（锁外取到的数据）
struct Sample {
    id: i64,
    win: tauri::WebviewWindow,
    rect: IRect,
}

/// 一拍要做的窗口动作（锁外执行）
enum Action {
    Move(tauri::WebviewWindow, (i32, i32)),
}

fn monitor_rects(app: &AppHandle) -> Vec<(IRect, IRect, f64)> {
    app.available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let p = m.position();
            let s = m.size();
            let wa = m.work_area();
            (
                (p.x, p.y, s.width as i32, s.height as i32),
                (
                    wa.position.x,
                    wa.position.y,
                    wa.size.width as i32,
                    wa.size.height as i32,
                ),
                m.scale_factor(),
            )
        })
        .collect()
}

/// 返回这一拍是否有启用贴边的便签（决定下一拍睡多久）
fn tick(app: &AppHandle) -> bool {
    let enabled_ids: Vec<i64> = with_docks(|m| {
        m.iter()
            .filter(|(_, d)| d.enabled || d.hidden)
            .map(|(id, _)| *id)
            .collect()
    });
    if enabled_ids.is_empty() {
        return false;
    }

    // ── 锁外采样 ──
    let mut samples = Vec::new();
    for id in enabled_ids {
        let label = format!("{}{}", LABEL_PREFIX, id);
        let Some(win) = app.get_webview_window(&label) else {
            continue;
        };
        if !win.is_visible().unwrap_or(false) {
            continue;
        }
        let (Ok(p), Ok(s)) = (win.outer_position(), win.outer_size()) else {
            continue;
        };
        samples.push(Sample {
            id,
            win,
            rect: (p.x, p.y, s.width as i32, s.height as i32),
        });
    }
    if samples.is_empty() {
        return true;
    }
    let Ok(cursor) = app.cursor_position() else {
        return true;
    };
    let (cx, cy) = (cursor.x.round() as i32, cursor.y.round() as i32);
    // 显示器只在需要判断贴边时才查（要派发到主线程）
    let mut monitors: Option<Vec<(IRect, IRect, f64)>> = None;

    let now = Instant::now();
    let mut actions = Vec::new();
    for s in samples {
        // 先在锁内判断这张便签处在哪一步、需不需要显示器信息
        let need_monitors = with_docks(|m| {
            let Some(d) = m.get_mut(&s.id) else {
                return false;
            };
            if d.last_rect != Some(s.rect) {
                let user_moved = now >= d.ignore_until;
                d.last_rect = Some(s.rect);
                d.stable_since = now;
                if user_moved {
                    // 用户在拖（或改了大小）：退出贴边，停稳后重新判断
                    d.evaluated = false;
                    d.undock();
                }
                return false;
            }
            d.enabled && d.edge.is_none() && !d.evaluated && now - d.stable_since >= SETTLE
        });
        if need_monitors && monitors.is_none() {
            monitors = Some(monitor_rects(app));
        }

        let action = with_docks(|m| {
            let d = m.get_mut(&s.id)?;

            // 关掉了贴边隐藏（改了层级）：缩着的先滑出来
            if !d.enabled {
                if d.hidden {
                    let to = d.shown_at;
                    d.undock();
                    d.ignore_until = now + IGNORE_AFTER_SET;
                    d.last_rect = Some((to.0, to.1, s.rect.2, s.rect.3));
                    return Some(Action::Move(s.win.clone(), to));
                }
                d.undock();
                return None;
            }

            if need_monitors {
                d.evaluated = true;
                let mons = monitors.as_deref().unwrap_or(&[]);
                let fulls: Vec<IRect> = mons.iter().map(|m| m.0).collect();
                let i = monitor_of(s.rect, &fulls)?;
                let (_, work, scale) = mons[i];
                let others: Vec<IRect> = fulls
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != i)
                    .map(|(_, r)| *r)
                    .collect();
                let snap = (SNAP_LOGICAL * scale).round() as i32;
                let edge = detect_edge(s.rect, work, &others, snap)?;
                d.edge = Some(edge);
                d.work = work;
                d.scale = scale;
                d.hidden = false;
                d.outside_since = None;
                let to = shown_pos(edge, s.rect, work);
                d.shown_at = to;
                if to != (s.rect.0, s.rect.1) {
                    d.ignore_until = now + IGNORE_AFTER_SET;
                    d.last_rect = Some((to.0, to.1, s.rect.2, s.rect.3));
                    return Some(Action::Move(s.win.clone(), to));
                }
                return None;
            }

            let edge = d.edge?;
            if now < d.ignore_until {
                return None;
            }
            if d.hidden {
                // 碰到露出的那条（放宽 1px，屏幕最边上那列也算）→ 滑出
                if contains(grow(s.rect, 1), cx, cy) {
                    let to = d.shown_at;
                    d.hidden = false;
                    d.outside_since = None;
                    d.ignore_until = now + IGNORE_AFTER_SET;
                    d.last_rect = Some((to.0, to.1, s.rect.2, s.rect.3));
                    return Some(Action::Move(s.win.clone(), to));
                }
                return None;
            }
            let margin = (HOVER_MARGIN_LOGICAL * d.scale).round() as i32;
            if d.busy || contains(grow(s.rect, margin), cx, cy) {
                d.outside_since = None;
                return None;
            }
            let since = *d.outside_since.get_or_insert(now);
            if now - since < HIDE_DELAY {
                return None;
            }
            let strip = ((STRIP_LOGICAL * d.scale).round() as i32).max(2);
            let to = hidden_pos(edge, s.rect, d.work, strip);
            d.shown_at = (s.rect.0, s.rect.1);
            d.hidden = true;
            d.outside_since = None;
            d.ignore_until = now + IGNORE_AFTER_SET;
            d.last_rect = Some((to.0, to.1, s.rect.2, s.rect.3));
            Some(Action::Move(s.win.clone(), to))
        });
        if let Some(a) = action {
            actions.push(a);
        }
    }

    // ── 锁外执行 ──
    for a in actions {
        match a {
            Action::Move(win, (x, y)) => {
                let _ = win.set_position(PhysicalPosition::new(x, y));
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: IRect = (0, 0, 1920, 1040); // 下面 40 是任务栏

    #[test]
    fn detects_left_right_top_but_not_middle() {
        let w = |x, y| (x, y, 300, 380);
        assert_eq!(detect_edge(w(5, 300), WORK, &[], 20), Some(Edge::Left));
        assert_eq!(detect_edge(w(-50, 300), WORK, &[], 20), Some(Edge::Left), "越过边缘也算");
        assert_eq!(detect_edge(w(1920 - 300 - 10, 300), WORK, &[], 20), Some(Edge::Right));
        assert_eq!(detect_edge(w(800, 3), WORK, &[], 20), Some(Edge::Top));
        assert_eq!(detect_edge(w(800, 300), WORK, &[], 20), None);
        // 下边缘不做（任务栏）
        assert_eq!(detect_edge(w(800, 1040 - 380), WORK, &[], 20), None);
    }

    #[test]
    fn corner_picks_the_closer_edge() {
        assert_eq!(detect_edge((2, 15, 300, 380), WORK, &[], 20), Some(Edge::Left));
        assert_eq!(detect_edge((15, 2, 300, 380), WORK, &[], 20), Some(Edge::Top));
    }

    #[test]
    fn edge_shared_with_another_monitor_is_ignored() {
        // 右边紧挨着一块副屏：右边缘不算
        let right_screen = (1920, 0, 1280, 1024);
        let win = (1920 - 300 - 5, 300, 300, 380);
        assert_eq!(detect_edge(win, WORK, &[right_screen], 20), None);
        // 副屏在上方但没挡住左边：左边缘照常
        assert_eq!(
            detect_edge((3, 300, 300, 380), WORK, &[(0, -1080, 1920, 1080)], 20),
            Some(Edge::Left)
        );
        assert_eq!(
            detect_edge((800, 3, 300, 380), WORK, &[(0, -1080, 1920, 1080)], 20),
            None,
            "上方有副屏，上边缘不算"
        );
    }

    #[test]
    fn shown_and_hidden_positions() {
        let win = (7, 900, 300, 380);
        // 往上夹回工作区内
        assert_eq!(shown_pos(Edge::Left, win, WORK), (0, 1040 - 380));
        assert_eq!(hidden_pos(Edge::Left, win, WORK, 5), (-295, 1040 - 380));
        let win = (1610, 100, 300, 380);
        assert_eq!(shown_pos(Edge::Right, win, WORK), (1620, 100));
        assert_eq!(hidden_pos(Edge::Right, win, WORK, 5), (1915, 100));
        let win = (1800, 4, 300, 380);
        assert_eq!(shown_pos(Edge::Top, win, WORK), (1620, 0));
        assert_eq!(hidden_pos(Edge::Top, win, WORK, 5), (1620, -375));
    }

    #[test]
    fn monitor_of_uses_center_then_overlap() {
        let mons = [(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];
        assert_eq!(monitor_of((100, 100, 300, 380), &mons), Some(0));
        assert_eq!(monitor_of((2000, 100, 300, 380), &mons), Some(1));
        // 中心在屏幕外（收起状态）：按重叠
        assert_eq!(monitor_of((-295, 100, 300, 380), &mons), Some(0));
        assert_eq!(monitor_of((5000, 100, 300, 380), &mons), None);
    }
}
