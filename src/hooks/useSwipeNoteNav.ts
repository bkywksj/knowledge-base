/**
 * 手机端阅读模式：左右滑切换上一篇 / 下一篇（只认「明确的横滑」）。
 *
 * 不触发的情况（避免和别的手势打架）：
 * - 从屏幕左右边缘 EDGE_PX 内起手 —— 留给安卓系统的边缘返回手势
 * - 手指落在表格、代码块、图片、视频、图表、输入框、按钮 / 链接上，或落在能横向滚动的元素里
 * - 正在选中文字（长按选词后拖动）
 * - 两指及以上（双指缩放）
 * - 主要是竖着划（|dx| 不到 |dy| 的 1.8 倍）—— 照常上下滚动
 *
 * 松手时：横向距离超过屏宽 1/4（至少 80px），或快速甩动（> 40px 且 > 0.6px/ms）才切换；
 * 方向上没有下一篇时只给橡皮筋阻尼、松手弹回，并回调 onEdge 提示到头了。
 *
 * 左滑（手指往左）= 下一篇，右滑 = 上一篇，同翻书。
 */
import { useEffect, useRef, useState } from "react";
import type { RefObject } from "react";

export type SwipeDir = "prev" | "next";

const EDGE_PX = 24;
const LOCK_PX = 12;
const AXIS_RATIO = 1.8;
const MIN_COMMIT_PX = 80;
const FLING_PX = 40;
const FLING_SPEED = 0.6; // px/ms
const OUT_MS = 180;
const ENTER_MS = 200;

/** 落在这些元素上不触发（它们自己要用横滑、或是可点的控件） */
const BLOCK_SELECTOR = [
  "table",
  "pre",
  "code",
  "img",
  "video",
  "iframe",
  "svg",
  "canvas",
  "input",
  "textarea",
  "select",
  "button",
  "a",
  ".katex-display",
  ".m-hscroll",
  "[data-no-swipe]",
].join(",");

function startsInBlockedArea(target: EventTarget | null, root: HTMLElement): boolean {
  let el = target instanceof Element ? target : null;
  if (el?.closest(BLOCK_SELECTOR)) return true;
  // 能横向滚动的容器（宽表格外层、代码块外层等）
  while (el && el !== root) {
    if (el instanceof HTMLElement && el.scrollWidth > el.clientWidth + 2) {
      const ox = getComputedStyle(el).overflowX;
      if (ox === "auto" || ox === "scroll") return true;
    }
    el = el.parentElement;
  }
  return false;
}

function hasTextSelection(): boolean {
  const sel = window.getSelection();
  return !!sel && !sel.isCollapsed && sel.toString().trim() !== "";
}

interface Options {
  enabled: boolean;
  hasPrev: boolean;
  hasNext: boolean;
  /** 松手确认切换（已播完滑出动画） */
  onSwipe: (dir: SwipeDir) => void;
  /** 往没有下一篇的方向滑并松手 */
  onEdge?: (dir: SwipeDir) => void;
  /** 每换一篇变一次（笔记 id）：用来播「新的一篇滑进来」 */
  resetKey: unknown;
}

export function useSwipeNoteNav(ref: RefObject<HTMLElement | null>, opts: Options) {
  const [offset, setOffset] = useState(0);
  /** 当前位移要不要带过渡动画（跟手时不要，弹回 / 滑出 / 滑入时要） */
  const [animMs, setAnimMs] = useState(0);
  const optsRef = useRef(opts);
  optsRef.current = opts;
  /** 刚刚因为滑动切走的方向：下一篇加载出来时从反方向滑入 */
  const pendingEnterRef = useRef<SwipeDir | null>(null);

  useEffect(() => {
    const root = ref.current;
    if (!root || !opts.enabled) return;

    let g: {
      x0: number;
      y0: number;
      t0: number;
      lock: "none" | "h" | "v";
      dx: number;
    } | null = null;

    const width = () => root.clientWidth || window.innerWidth;

    const onStart = (e: TouchEvent) => {
      g = null;
      if (e.touches.length !== 1) return;
      const t = e.touches[0];
      if (t.clientX < EDGE_PX || t.clientX > window.innerWidth - EDGE_PX) return;
      if (hasTextSelection()) return;
      if (startsInBlockedArea(e.target, root)) return;
      g = { x0: t.clientX, y0: t.clientY, t0: e.timeStamp, lock: "none", dx: 0 };
    };

    const onMove = (e: TouchEvent) => {
      if (!g) return;
      if (e.touches.length !== 1 || hasTextSelection()) {
        // 中途变成双指 / 开始选字：放弃并归位
        if (g.lock === "h") {
          setAnimMs(OUT_MS);
          setOffset(0);
        }
        g = null;
        return;
      }
      const t = e.touches[0];
      const dx = t.clientX - g.x0;
      const dy = t.clientY - g.y0;
      if (g.lock === "none") {
        if (Math.abs(dx) < LOCK_PX && Math.abs(dy) < LOCK_PX) return;
        g.lock = Math.abs(dx) > Math.abs(dy) * AXIS_RATIO ? "h" : "v";
      }
      if (g.lock !== "h") return;
      // 已认定是横滑：拦住页面的竖向滚动
      if (e.cancelable) e.preventDefault();
      const { hasPrev, hasNext } = optsRef.current;
      const allowed = dx < 0 ? hasNext : hasPrev;
      g.dx = dx;
      setAnimMs(0);
      setOffset(allowed ? dx : dx * 0.3);
    };

    const onEnd = (e: TouchEvent) => {
      if (!g || g.lock !== "h") {
        g = null;
        return;
      }
      const { dx, t0 } = g;
      g = null;
      const dir: SwipeDir = dx < 0 ? "next" : "prev";
      const { hasPrev, hasNext } = optsRef.current;
      const allowed = dir === "next" ? hasNext : hasPrev;
      const dt = Math.max(1, e.timeStamp - t0);
      const far = Math.abs(dx) > Math.max(MIN_COMMIT_PX, width() / 4);
      const fling = Math.abs(dx) > FLING_PX && Math.abs(dx) / dt > FLING_SPEED;
      if ((far || fling) && allowed) {
        setAnimMs(OUT_MS);
        setOffset(dir === "next" ? -width() : width());
        pendingEnterRef.current = dir;
        window.setTimeout(() => optsRef.current.onSwipe(dir), OUT_MS);
        return;
      }
      setAnimMs(OUT_MS);
      setOffset(0);
      if ((far || fling) && !allowed) optsRef.current.onEdge?.(dir);
    };

    const onCancel = () => {
      if (g?.lock === "h") {
        setAnimMs(OUT_MS);
        setOffset(0);
      }
      g = null;
    };

    root.addEventListener("touchstart", onStart, { passive: true });
    // passive:false：认定横滑后要 preventDefault 拦住竖向滚动
    root.addEventListener("touchmove", onMove, { passive: false });
    root.addEventListener("touchend", onEnd, { passive: true });
    root.addEventListener("touchcancel", onCancel, { passive: true });
    return () => {
      root.removeEventListener("touchstart", onStart);
      root.removeEventListener("touchmove", onMove);
      root.removeEventListener("touchend", onEnd);
      root.removeEventListener("touchcancel", onCancel);
    };
  }, [ref, opts.enabled]);

  // 换了一篇：如果是滑过来的，从另一侧滑入；否则直接归位
  useEffect(() => {
    const dir = pendingEnterRef.current;
    pendingEnterRef.current = null;
    if (!dir) {
      setAnimMs(0);
      setOffset(0);
      return;
    }
    const w = ref.current?.clientWidth || window.innerWidth;
    setAnimMs(0);
    setOffset(dir === "next" ? w * 0.35 : -w * 0.35);
    const raf = requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        setAnimMs(ENTER_MS);
        setOffset(0);
      }),
    );
    return () => cancelAnimationFrame(raf);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opts.resetKey]);

  return { offset, animMs };
}
