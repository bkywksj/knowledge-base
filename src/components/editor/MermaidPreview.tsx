/**
 * Mermaid 渲染组件 —— 把 mermaid 源码渲染成 SVG。
 *
 * - mermaid 包体积大（~600KB gzip），首次需要时才动态 import，并把 promise
 *   缓存到模块作用域，避免重复加载
 * - 主题跟随 themeCategory：暗色主题用 mermaid 内置 "dark"，其他用 "default"
 * - render 异常时显示错误而非崩溃 NodeView，源码仍可读
 * - securityLevel: "strict" 阻断标签里的 <script>，符合 Tauri WebView 安全模式
 * - 交互：单击只选中节点（高亮），双击 / Enter 才进源码编辑；可拖选文字，
 *   Ctrl+C 复制选中文字或选中节点的文字，右键有「复制文本 / 复制源码 / 编辑源码」。
 *   ProseMirror 侧的事件拦截见 CodeBlockEnhanced 的 addNodeView（.mermaid-preview--svg）。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, MouseEvent } from "react";
import { Dropdown, Tooltip, message } from "antd";
import type { MenuProps } from "antd";
import { Maximize2 } from "lucide-react";
import { useAppStore } from "@/store";
import { MermaidFullscreenModal } from "./MermaidFullscreenModal";

type MermaidApi = {
  initialize: (config: Record<string, unknown>) => void;
  render: (id: string, code: string) => Promise<{ svg: string }>;
};

let mermaidPromise: Promise<MermaidApi> | null = null;

function loadMermaid(): Promise<MermaidApi> {
  if (!mermaidPromise) {
    mermaidPromise = import("mermaid").then((m) => m.default as MermaidApi);
  }
  return mermaidPromise;
}

/**
 * 规范化 mermaid 源码——只清理"肉眼不可见"的捣乱字符，不碰用户可能故意写的
 * 中文标点（中文括号/引号/冒号常用于 label，不能动）。
 *
 * 触发场景：从微信/网页/Word 复制 mermaid 代码，或不同电脑的输入法状态差异，
 * 会带入 BOM / 零宽空格 / NBSP / 全角空格，导致 mermaid v11 报 Syntax error in text。
 */
function sanitizeMermaidSource(code: string): string {
  return code
    // BOM（U+FEFF）：通常出现在开头，但任何位置都清掉
    .replace(/\uFEFF/g, "")
    // 零宽字符：U+200B(ZWSP) / U+200C(ZWNJ) / U+200D(ZWJ) / U+2060(WJ)
    .replace(/[\u200B-\u200D\u2060]/g, "")
    // 不间断空格 NBSP（U+00A0）→ 普通空格
    .replace(/\u00A0/g, " ")
    // 全角空格 / 表意空格（U+3000）→ 普通空格
    .replace(/\u3000/g, " ")
    // 行尾 CR（CRLF → LF），mermaid 解析器对 \r 偶发敏感
    .replace(/\r\n?/g, "\n");
}

let renderCounter = 0;

/** 预览容器 → 已写入的 SVG，避免同一份 SVG 重复写 innerHTML（会冲掉选中高亮） */
const injectedSvg = new WeakMap<Element, string>();

/** 点击目标 → 可复制文字的图元（流程图节点 / 子图 / 连线标签，其它图形退化为单个 <text>） */
function findLabelTarget(target: EventTarget | null): Element | null {
  if (!(target instanceof Element)) return null;
  return target.closest("g.node, g.cluster, g.edgeLabel") ?? target.closest("text");
}

/** 取图元上的文字：HTML 标签用 innerText 保留 <br/> 换行，SVG <text> 逐行拼 */
function labelTextOf(el: Element): string {
  const html = el.querySelector("foreignObject")?.firstElementChild;
  if (html instanceof HTMLElement) return html.innerText.trim();
  const texts = el.tagName.toLowerCase() === "text" ? [el] : Array.from(el.querySelectorAll("text"));
  return texts
    .map((t) => {
      const spans = t.querySelectorAll("tspan");
      return spans.length > 0
        ? Array.from(spans, (s) => s.textContent ?? "").join("\n")
        : (t.textContent ?? "");
    })
    .join("\n")
    .trim();
}

async function copyToClipboard(text: string, tip: string) {
  try {
    await navigator.clipboard.writeText(text);
    message.success(tip);
  } catch (err) {
    message.error(`复制失败：${err}`);
  }
}

export function MermaidPreview({
  code,
  onEdit,
}: {
  code: string;
  /** 进入源码编辑（双击 / Enter / 右键「编辑源码」；出错和加载态仍是单击） */
  onEdit?: () => void;
}) {
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [fullscreenOpen, setFullscreenOpen] = useState(false);
  const themeCategory = useAppStore((s) => s.themeCategory);
  const containerRef = useRef<HTMLDivElement>(null);
  const selectedElRef = useRef<Element | null>(null);
  const [selectedText, setSelectedText] = useState<string | null>(null);
  /** 右键那一刻的拖选文字（菜单点击时选区可能已变） */
  const [menuSelText, setMenuSelText] = useState("");

  // SVG 自己塞进 DOM，不走 dangerouslySetInnerHTML：实测选中节点触发重渲时 React 会重写
  // innerHTML，刚加上的高亮 class 随之丢失。callback ref 依赖 svg，只在 svg 变了才重写。
  const svgHostRef = useCallback(
    (el: HTMLDivElement | null) => {
      if (el && svg != null && injectedSvg.get(el) !== svg) {
        el.innerHTML = svg;
        injectedSvg.set(el, svg);
      }
    },
    [svg],
  );

  // SVG 重渲后旧的高亮元素已不在 DOM 里
  useEffect(() => {
    selectedElRef.current = null;
    setSelectedText(null);
  }, [svg]);

  const selectElement = (el: Element | null) => {
    if (el === selectedElRef.current) return;
    selectedElRef.current?.classList.remove("mermaid-node-selected");
    selectedElRef.current = el;
    if (el) {
      el.classList.add("mermaid-node-selected");
      setSelectedText(labelTextOf(el) || null);
    } else {
      setSelectedText(null);
    }
  };

  /** 预览区内拖选的文字（选区不在本预览里则为空） */
  const domSelectionText = () => {
    const sel = window.getSelection();
    const host = containerRef.current;
    if (!sel || sel.isCollapsed || !host || !sel.anchorNode) return "";
    return host.contains(sel.anchorNode) ? sel.toString().trim() : "";
  };

  const handleClick = (e: MouseEvent) => {
    // 拖选文字松手也会触发 click：有选区时不动高亮，免得打断
    if (domSelectionText()) return;
    selectElement(findLabelTarget(e.target));
  };

  const handleKeyDown = (e: KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c") {
      if (domSelectionText()) return; // 有拖选文字走浏览器默认复制
      if (selectedText) {
        e.preventDefault();
        void copyToClipboard(selectedText, "已复制节点文字");
      }
      return;
    }
    if (e.key === "Enter" || e.key === "F2") {
      e.preventDefault();
      onEdit?.();
    } else if (e.key === "Escape") {
      selectElement(null);
      containerRef.current?.blur();
    }
  };

  const handleContextMenu = (e: MouseEvent) => {
    const selText = domSelectionText();
    setMenuSelText(selText);
    if (!selText) selectElement(findLabelTarget(e.target));
  };

  const menuItems: MenuProps["items"] = [
    ...(menuSelText ? [{ key: "copy-selection", label: "复制选中文字" }] : []),
    ...(selectedText ? [{ key: "copy-node", label: "复制文本" }] : []),
    { key: "copy-all-text", label: "复制图中全部文字" },
    { key: "copy-source", label: "复制源码" },
    ...(onEdit ? [{ type: "divider" as const }, { key: "edit", label: "编辑源码（双击）" }] : []),
  ];

  const handleMenuClick: MenuProps["onClick"] = ({ key }) => {
    if (key === "copy-selection") void copyToClipboard(menuSelText, "已复制选中文字");
    else if (key === "copy-node" && selectedText) void copyToClipboard(selectedText, "已复制节点文字");
    else if (key === "copy-all-text") {
      const svgEl = containerRef.current?.querySelector("svg");
      const labels = svgEl
        ? // 先节点 / 子图，再连线标签（mermaid 把连线标签画在节点前面，直接按 DOM 顺序会是「是 否 开始…」）
          [
            ...svgEl.querySelectorAll("g.cluster, g.node"),
            ...svgEl.querySelectorAll("g.edgeLabel"),
          ]
            .map(labelTextOf)
            .filter(Boolean)
        : [];
      const text = labels.length > 0 ? labels.join("\n") : (svgEl?.textContent ?? "").trim();
      void copyToClipboard(text, "已复制图中文字");
    } else if (key === "copy-source") void copyToClipboard(code, "已复制源码");
    else if (key === "edit") onEdit?.();
  };

  useEffect(() => {
    let cancelled = false;
    if (!code.trim()) {
      setSvg(null);
      setError(null);
      return;
    }
    (async () => {
      const cleaned = sanitizeMermaidSource(code);
      try {
        const mermaid = await loadMermaid();
        // 每次渲染前重设主题：用户切主题后下次渲染就能跟上
        mermaid.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          theme: themeCategory === "dark" ? "dark" : "default",
          fontFamily: "inherit",
        });
        renderCounter += 1;
        const id = `mermaid-${Date.now()}-${renderCounter}`;
        const result = await mermaid.render(id, cleaned);
        if (!cancelled) {
          setSvg(result.svg);
          setError(null);
        }
      } catch (e) {
        if (!cancelled) {
          // 解析失败时把可疑字符的 codepoint 一起打到控制台，方便定位"看着对但报错"的输入
          const suspicious = [...cleaned]
            .map((ch, i) => {
              const cp = ch.codePointAt(0) ?? 0;
              return cp > 0x7f ? `${i}:U+${cp.toString(16).toUpperCase()}(${ch})` : null;
            })
            .filter(Boolean);
          if (suspicious.length > 0) {
            console.warn("[Mermaid] 非 ASCII 字符位置：", suspicious);
          }
          setError(e instanceof Error ? e.message : String(e));
          setSvg(null);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [code, themeCategory]);

  if (error) {
    return (
      <div
        className="mermaid-preview mermaid-preview-error"
        onClick={onEdit}
        style={{
          padding: "12px 16px",
          border: "1px solid #ff7875",
          borderRadius: 6,
          background: "rgba(255,77,79,0.05)",
          cursor: onEdit ? "pointer" : "default",
        }}
      >
        <div style={{ fontWeight: 600, color: "#cf1322", marginBottom: 4 }}>
          Mermaid 渲染失败（点击编辑源码）
        </div>
        <pre
          style={{
            fontSize: 12,
            opacity: 0.75,
            margin: 0,
            whiteSpace: "pre-wrap",
            fontFamily: "ui-monospace, monospace",
          }}
        >
          {error}
        </pre>
      </div>
    );
  }

  if (!svg) {
    return (
      <div
        className="mermaid-preview mermaid-preview-loading"
        onClick={onEdit}
        style={{
          padding: "20px",
          textAlign: "center",
          opacity: 0.6,
          fontSize: 12,
          cursor: onEdit ? "pointer" : "default",
        }}
      >
        加载中…
      </div>
    );
  }

  return (
    <div
      ref={containerRef}
      className="mermaid-preview mermaid-preview--svg"
      contentEditable={false}
      tabIndex={0}
      title="单击选中，Ctrl+C 复制；双击编辑源码；右键更多操作"
      onKeyDown={handleKeyDown}
      onDoubleClick={() => {
        window.getSelection()?.removeAllRanges();
        onEdit?.();
      }}
      style={{
        position: "relative",
        padding: "12px 16px",
        textAlign: "center",
        overflow: "auto",
      }}
    >
      {/* 渲染产物来自 mermaid 库（securityLevel: strict 已过滤 <script>），
          这里直接吐 SVG；mermaid 内部用了 dompurify */}
      <Dropdown menu={{ items: menuItems, onClick: handleMenuClick }} trigger={["contextMenu"]}>
        <div
          className="mermaid-preview__svg"
          onClick={handleClick}
          onContextMenu={handleContextMenu}
          ref={svgHostRef}
        />
      </Dropdown>
      {/* 右上角"全屏"按钮：hover 显形，点开 panzoom Modal 看复杂图。
          关键：必须 stopPropagation onMouseDown —— ProseMirror 用 mousedown
          移光标到代码块内部，会把 cursorInBlock=true，把整个预览（含 Modal）卸载，
          看起来"点全屏 = 进编辑"。click 也阻塞做双保险，且 contenteditable=false
          告诉 PM 这是非编辑区。 */}
      <Tooltip title="全屏查看（滚轮缩放 / 拖拽平移）">
        <button
          type="button"
          aria-label="全屏查看"
          className="mermaid-preview__fullscreen-btn"
          contentEditable={false}
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            setFullscreenOpen(true);
          }}
        >
          <Maximize2 size={14} />
        </button>
      </Tooltip>
      <MermaidFullscreenModal
        open={fullscreenOpen}
        onClose={() => setFullscreenOpen(false)}
        svgHtml={svg}
      />
    </div>
  );
}
