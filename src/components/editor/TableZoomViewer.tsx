import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { RotateCcw, X, ZoomIn, ZoomOut } from "lucide-react";

interface Props {
  /** 要看的表格 DOM（会克隆一份，不动编辑器里的原件） */
  table: HTMLElement;
  onClose: () => void;
}

const MIN_SCALE = 0.3;
const MAX_SCALE = 4;
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/**
 * 全屏看表格：双指捏合缩放、单指拖动平移、双击复位；电脑上滚轮缩放、拖动平移。
 *
 * 只是查看器：克隆表格 DOM 放进带 .tiptap 类的容器，沿用编辑器里的表格样式；
 * 列宽拖拽手柄、选中高亮这些编辑态痕迹去掉。
 */
export function TableZoomViewer({ table, onClose }: Props) {
  const hostRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ scale: 1, x: 0, y: 0 });
  const viewRef = useRef(view);
  viewRef.current = view;
  const fitRef = useRef({ scale: 1, x: 0, y: 0 });

  // 克隆 + 初始「适应宽度」
  useLayoutEffect(() => {
    const stage = stageRef.current;
    const host = hostRef.current;
    if (!stage || !host) return;
    const clone = table.cloneNode(true) as HTMLElement;
    clone.querySelectorAll(".column-resize-handle").forEach((n) => n.remove());
    clone.querySelectorAll(".selectedCell").forEach((n) => n.classList.remove("selectedCell"));
    clone.querySelectorAll("[contenteditable]").forEach((n) => n.removeAttribute("contenteditable"));
    // 编辑器里 table 宽度可能是 100%（随正文列宽），全屏里按原始像素宽度展示，内容不会被重新挤压
    const w = table.getBoundingClientRect().width;
    clone.style.width = `${Math.ceil(w)}px`;
    clone.style.minWidth = `${Math.ceil(w)}px`;
    clone.style.margin = "0";
    stage.replaceChildren(clone);

    const pad = 16;
    const hw = host.clientWidth - pad * 2;
    const scale = clamp(Math.min(1, hw / Math.max(1, w)), MIN_SCALE, MAX_SCALE);
    const fit = { scale, x: pad + Math.max(0, (hw - w * scale) / 2), y: pad };
    fitRef.current = fit;
    setView(fit);
  }, [table]);

  // Esc 关闭
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose]);

  /** 以屏幕点 (cx, cy) 为中心缩放到 next */
  const zoomAt = (next: number, cx: number, cy: number) => {
    const v = viewRef.current;
    const s = clamp(next, MIN_SCALE, MAX_SCALE);
    const k = s / v.scale;
    setView({ scale: s, x: cx - (cx - v.x) * k, y: cy - (cy - v.y) * k });
  };

  // 指针手势（触摸 + 鼠标统一）
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const gesture = useRef<{
    startDist: number;
    startScale: number;
    lastMid: { x: number; y: number };
  } | null>(null);
  const lastTap = useRef(0);

  const hostXY = (e: { clientX: number; clientY: number }) => {
    const r = hostRef.current!.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };

  const onPointerDown = (e: React.PointerEvent) => {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    pointers.current.set(e.pointerId, hostXY(e));
    if (pointers.current.size === 2) {
      const [a, b] = [...pointers.current.values()];
      gesture.current = {
        startDist: Math.hypot(a.x - b.x, a.y - b.y) || 1,
        startScale: viewRef.current.scale,
        lastMid: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 },
      };
    } else if (pointers.current.size === 1) {
      const now = Date.now();
      if (now - lastTap.current < 300) {
        // 双击 / 双点：在适应宽度与 2 倍之间切换
        const p = hostXY(e);
        if (Math.abs(viewRef.current.scale - fitRef.current.scale) < 0.01) zoomAt(fitRef.current.scale * 2, p.x, p.y);
        else setView(fitRef.current);
        lastTap.current = 0;
      } else {
        lastTap.current = now;
      }
    }
  };

  const onPointerMove = (e: React.PointerEvent) => {
    const prev = pointers.current.get(e.pointerId);
    if (!prev) return;
    const cur = hostXY(e);
    pointers.current.set(e.pointerId, cur);
    if (pointers.current.size >= 2 && gesture.current) {
      const [a, b] = [...pointers.current.values()];
      const dist = Math.hypot(a.x - b.x, a.y - b.y) || 1;
      const mid = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
      const g = gesture.current;
      const v = viewRef.current;
      const s = clamp((g.startScale * dist) / g.startDist, MIN_SCALE, MAX_SCALE);
      const k = s / v.scale;
      // 以双指中点缩放，再跟随中点平移
      setView({
        scale: s,
        x: mid.x - (mid.x - v.x) * k + (mid.x - g.lastMid.x),
        y: mid.y - (mid.y - v.y) * k + (mid.y - g.lastMid.y),
      });
      g.lastMid = mid;
    } else if (pointers.current.size === 1) {
      const v = viewRef.current;
      setView({ ...v, x: v.x + cur.x - prev.x, y: v.y + cur.y - prev.y });
    }
  };

  const onPointerUp = (e: React.PointerEvent) => {
    pointers.current.delete(e.pointerId);
    if (pointers.current.size < 2) gesture.current = null;
  };

  const onWheel = (e: React.WheelEvent) => {
    const p = hostXY(e);
    zoomAt(viewRef.current.scale * (e.deltaY < 0 ? 1.12 : 1 / 1.12), p.x, p.y);
  };

  const zoomCenter = (factor: number) => {
    const host = hostRef.current;
    if (!host) return;
    zoomAt(viewRef.current.scale * factor, host.clientWidth / 2, host.clientHeight / 2);
  };

  return createPortal(
    <div className="kb-table-zoom" role="dialog" aria-label="全屏查看表格">
      <div className="kb-table-zoom-bar">
        <span className="kb-table-zoom-pct">{Math.round(view.scale * 100)}%</span>
        <button type="button" aria-label="缩小" onClick={() => zoomCenter(1 / 1.25)}>
          <ZoomOut size={20} />
        </button>
        <button type="button" aria-label="放大" onClick={() => zoomCenter(1.25)}>
          <ZoomIn size={20} />
        </button>
        <button type="button" aria-label="适应宽度" onClick={() => setView(fitRef.current)}>
          <RotateCcw size={20} />
        </button>
        <button type="button" aria-label="关闭" onClick={onClose}>
          <X size={22} />
        </button>
      </div>
      <div
        ref={hostRef}
        className="kb-table-zoom-host"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onWheel={onWheel}
      >
        <div
          className="tiptap kb-table-zoom-stage"
          ref={stageRef}
          style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})` }}
        />
      </div>
    </div>,
    document.body,
  );
}
