import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Editor } from "@tiptap/react";
import { CellSelection } from "@tiptap/pm/tables";
import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import { Button, Tooltip, message, theme as antdTheme } from "antd";
import { toPng } from "html-to-image";
import {
  AlignCenter,
  AlignCenterHorizontal,
  AlignLeft,
  AlignRight,
  BoxSelect,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  ChevronDown,
  Columns3,
  Copy,
  ImageDown,
  Maximize2,
  PanelLeft,
  PanelTop,
  RectangleHorizontal,
  RectangleVertical,
  Rows3,
  Combine,
  Split,
  Trash2,
  UnfoldVertical,
} from "lucide-react";
import { computeBubbleMenuLayout } from "@/lib/bubbleMenuPosition";
import { useIsMobile } from "@/hooks/useIsMobile";
import {
  EDITOR_TABLE_DENSITY_LABELS,
  useAppStore,
  type EditorTableDensity,
} from "@/store";
import { useEditorEditable } from "./useEditorEditable";
import { currentColumnAlign, setColumnAlign } from "./tableAlign";
import { TableZoomViewer } from "./TableZoomViewer";

const DENSITY_ORDER: EditorTableDensity[] = ["compact", "normal", "loose"];

/** 手机编辑页里的停靠位（MobileNoteEditor 渲染）；没有就退回浮在表格上方 */
const DOCK_ID = "kb-table-dock";

interface Props {
  editor: Editor | null;
}

/**
 * 表格浮动菜单：光标进入 table 单元格时，在表格上方弹出一条按钮。
 * 解决"工具栏 → 表格下拉 → 删除当前列"路径过深的入口可见性问题。
 *
 * 实现要点：
 * - 监听 editor 的 selectionUpdate / transaction，动态计算位置
 * - mousedown preventDefault 防止点击按钮丢失编辑器选区
 * - createPortal 到 body，避开父级 overflow:hidden / transform 截断
 * - 滚动 / resize 时重算位置（监听 capture 阶段抓所有滚动容器）
 * - 长表格：菜单会被钉在 sticky 工具栏下沿，不随表格顶部滚出视口
 *   （定位规则见 lib/bubbleMenuPosition.ts，有单测锁着）
 */
export function TableBubbleMenu({ editor }: Props) {
  const { token } = antdTheme.useToken();
  const [visible, setVisible] = useState(false);
  const [pos, setPos] = useState({ top: 0, left: 0 });
  // 阅读模式只保留选中 / 复制 / 导出图片这类不改文档的按钮
  const editable = useEditorEditable(editor);
  const isMobile = useIsMobile();
  const vCenter = useAppStore((s) => s.editorTableVCenter);
  const setVCenter = useAppStore((s) => s.setEditorTableVCenter);
  const density = useAppStore((s) => s.editorTableDensity);
  const setDensity = useAppStore((s) => s.setEditorTableDensity);
  const [zoomTable, setZoomTable] = useState<HTMLElement | null>(null);
  const [dockEl, setDockEl] = useState<HTMLElement | null>(null);

  const update = useCallback(() => {
    if (!editor || editor.isDestroyed) {
      setVisible(false);
      return;
    }
    if (!editor.isActive("table")) {
      setVisible(false);
      return;
    }
    // 从选区起点 DOM 向上找最近的 table 元素
    const { from } = editor.state.selection;
    let node: Node | null = editor.view.domAtPos(from).node;
    let tableEl: HTMLElement | null = null;
    while (node) {
      if (node instanceof HTMLElement && node.tagName === "TABLE") {
        tableEl = node;
        break;
      }
      node = node.parentNode;
    }
    if (!tableEl) {
      setVisible(false);
      return;
    }
    // 手机：停靠到底部格式条上方，不再按表格位置浮动（浮动时表格一上滑就被顶进状态栏）
    const dock = isMobile ? document.getElementById(DOCK_ID) : null;
    setDockEl(dock);
    if (dock) {
      setVisible(true);
      return;
    }
    // 滚动容器是 .editor-body（overflow-y:auto），不是 window —— 菜单要相对它
    // 做钳制，否则长表格滚过一屏后菜单会跑到视口外（原 BUG）。
    // 找不到就退回 documentElement，等价于"整页滚动"，行为不会更差。
    const scrollRootEl =
      (tableEl.closest(".editor-body") as HTMLElement | null) ??
      document.documentElement;
    // sticky 工具栏高度实测：flex-wrap 会换行，不是常量；阅读/源码模式下没有工具栏 → 0
    const toolbarEl = scrollRootEl.querySelector(
      ".tiptap-toolbar",
    ) as HTMLElement | null;

    const layout = computeBubbleMenuLayout({
      table: tableEl.getBoundingClientRect(),
      scrollRoot: scrollRootEl.getBoundingClientRect(),
      toolbarHeight: toolbarEl?.offsetHeight ?? 0,
    });
    if (!layout.visible) {
      setVisible(false);
      return;
    }
    setPos({ top: layout.top, left: layout.left });
    setVisible(true);
  }, [editor, isMobile]);

  useEffect(() => {
    if (!editor) return;
    update();
    editor.on("selectionUpdate", update);
    editor.on("transaction", update);
    return () => {
      editor.off("selectionUpdate", update);
      editor.off("transaction", update);
    };
  }, [editor, update]);

  // 停靠条出现会把正文列压矮 44px：光标若在底部会被盖住，出现后滚一次
  const dockedShown = visible && !!dockEl;
  const prevDocked = useRef(false);
  useEffect(() => {
    const was = prevDocked.current;
    prevDocked.current = dockedShown;
    if (!dockedShown || was || !editor || editor.isDestroyed || !editor.isFocused) return;
    const id = requestAnimationFrame(() => {
      if (!editor.isDestroyed && editor.isFocused) editor.commands.scrollIntoView();
    });
    return () => cancelAnimationFrame(id);
  }, [dockedShown, editor]);

  useEffect(() => {
    if (!visible || dockEl) return;
    const handler = () => update();
    // capture 阶段抓内层滚动容器（笔记内容区往往有自己的 overflow:auto）
    window.addEventListener("scroll", handler, true);
    window.addEventListener("resize", handler);
    return () => {
      window.removeEventListener("scroll", handler, true);
      window.removeEventListener("resize", handler);
    };
  }, [visible, dockEl, update]);

  const zoomViewer = zoomTable ? (
    <TableZoomViewer table={zoomTable} onClose={() => setZoomTable(null)} />
  ) : null;

  if (!visible || !editor) return zoomViewer;

  const handleMouseDown = (e: React.MouseEvent) => {
    // 防止点击按钮时 ProseMirror 失焦丢选区
    e.preventDefault();
  };

  // 从当前选区向上找到所在 <table> DOM 元素
  const findTableEl = (): HTMLElement | null => {
    const { from } = editor.state.selection;
    let node: Node | null = editor.view.domAtPos(from).node;
    while (node) {
      if (node instanceof HTMLElement && node.tagName === "TABLE") return node;
      node = node.parentNode;
    }
    return null;
  };

  const selectWholeTable = () => {
    const $from = editor.state.selection.$from;
    for (let d = $from.depth; d >= 0; d--) {
      if ($from.node(d).type.name === "table") {
        const pos = $from.before(d);
        editor.chain().focus().setNodeSelection(pos).run();
        return;
      }
    }
  };

  // 选中当前光标所在的整行 / 整列。
  // TipTap 没有内置 selectRow/selectColumn 命令，直接用 ProseMirror tables 的
  // CellSelection.rowSelection / colSelection：传入当前单元格的解析位置即可，
  // 第二个 headCell 省略时默认等于 anchorCell，会自动扩展成整行/整列。
  const selectRowOrColumn = (kind: "row" | "column") => {
    editor.commands.command(({ state, dispatch, tr }) => {
      const $from = state.selection.$from;
      // 向上找到最近的单元格层级（tableRole 为 cell / header_cell）
      let cellDepth = -1;
      for (let d = $from.depth; d > 0; d--) {
        const role = $from.node(d).type.spec.tableRole;
        if (role === "cell" || role === "header_cell") {
          cellDepth = d;
          break;
        }
      }
      if (cellDepth === -1) return false;
      const $cell = state.doc.resolve($from.before(cellDepth));
      const sel =
        kind === "row"
          ? CellSelection.rowSelection($cell)
          : CellSelection.colSelection($cell);
      if (dispatch) dispatch(tr.setSelection(sel));
      return true;
    });
    editor.view.focus();
  };

  const exportTableAsImage = async () => {
    const tableEl = findTableEl();
    if (!tableEl) {
      message.error("未找到表格");
      return;
    }

    // 先弹"另存为"对话框，用户取消就直接退出
    const ts = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
    const targetPath = await save({
      defaultPath: `table-${ts}.png`,
      filters: [{ name: "PNG 图片", extensions: ["png"] }],
    });
    if (!targetPath) return;

    try {
      // 截原始表格 DOM（保留 ProseMirror 作用域内的 CSS）
      const rawUrl = await toPng(tableEl, {
        pixelRatio: 2,
        backgroundColor: token.colorBgContainer,
        cacheBust: true,
      });

      // 加一圈 padding，避免边框紧贴图片边
      const img = new Image();
      img.src = rawUrl;
      await new Promise<void>((resolve, reject) => {
        img.onload = () => resolve();
        img.onerror = () => reject(new Error("图片加载失败"));
      });
      const PAD = 32;
      const canvas = document.createElement("canvas");
      canvas.width = img.naturalWidth + PAD * 2;
      canvas.height = img.naturalHeight + PAD * 2;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("canvas 上下文创建失败");
      ctx.fillStyle = token.colorBgContainer;
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      ctx.drawImage(img, PAD, PAD);
      const finalUrl = canvas.toDataURL("image/png");

      await invoke("export_png_to_file", {
        targetPath,
        base64Data: finalUrl,
      });
      message.success(`已保存：${targetPath}`);
    } catch (e) {
      message.error(`导出失败: ${e}`);
    }
  };

  const copyWholeTable = async () => {
    const tableEl = findTableEl();
    if (!tableEl) {
      message.error("未找到表格");
      return;
    }
    const html = tableEl.outerHTML;

    // 为不支持 HTML 粘贴的目标（终端 / 纯文本编辑器）构造 Markdown 兜底
    const rows = Array.from(tableEl.querySelectorAll("tr"));
    const mdLines: string[] = [];
    rows.forEach((row, ri) => {
      const cells = Array.from(row.querySelectorAll("th,td"));
      const cellTexts = cells.map((c) =>
        (c.textContent ?? "").replace(/\|/g, "\\|").replace(/\n+/g, " ").trim(),
      );
      mdLines.push("| " + cellTexts.join(" | ") + " |");
      if (ri === 0) {
        mdLines.push("| " + cells.map(() => "---").join(" | ") + " |");
      }
    });
    const md = mdLines.join("\n");

    try {
      if (typeof ClipboardItem !== "undefined" && navigator.clipboard?.write) {
        const item = new ClipboardItem({
          "text/html": new Blob([html], { type: "text/html" }),
          "text/plain": new Blob([md], { type: "text/plain" }),
        });
        await navigator.clipboard.write([item]);
      } else {
        await navigator.clipboard.writeText(md);
      }
      message.success("表格已复制");
    } catch {
      try {
        await navigator.clipboard.writeText(md);
        message.success("表格已复制（纯文本）");
      } catch (e2) {
        message.error(`复制失败: ${e2}`);
      }
    }
  };

  const Btn = ({
    icon,
    title,
    onClick,
    danger,
    disabled,
    active,
  }: {
    icon: React.ReactNode;
    title: string;
    onClick: () => void;
    danger?: boolean;
    disabled?: boolean;
    active?: boolean;
  }) => {
    const btn = (
      <Button
        type="text"
        size="small"
        icon={icon}
        danger={danger}
        disabled={disabled}
        onClick={onClick}
        aria-label={title}
        aria-pressed={active}
        style={{
          minWidth: 28,
          height: 28,
          padding: 0,
          ...(active
            ? { background: token.colorPrimaryBg, color: token.colorPrimary }
            : null),
        }}
      />
    );
    // 手机没有悬停，Tooltip 会在点按后残留浮层
    return dockEl ? btn : (
      <Tooltip title={title} mouseEnterDelay={0.4}>
        {btn}
      </Tooltip>
    );
  };

  const VDivider = () => (
    <div
      style={{
        width: 1,
        background: token.colorBorderSecondary,
        margin: "4px 2px",
      }}
    />
  );

  const can = editor.can();
  const colAlign = editable ? currentColumnAlign(editor) : "left";
  const nextDensity =
    DENSITY_ORDER[(DENSITY_ORDER.indexOf(density) + 1) % DENSITY_ORDER.length];

  const docked = !!dockEl;
  const containerStyle: React.CSSProperties = docked
    ? {}
    : {
        // fixed 而非 absolute：pos 现在是**视口坐标**（getBoundingClientRect 口径）。
        // 之前是 absolute + `window.scrollY + rect.top`，而 window 从不滚动
        // （滚的是 .editor-body），那个加法恒等于 +0，纯属误导。
        position: "fixed",
        top: pos.top,
        left: pos.left,
        // 必须高于 sticky 工具栏（.tiptap-toolbar 是 z-index:10），
        // 否则菜单钉到工具栏下沿时会被它盖住
        zIndex: 100,
        background: token.colorBgElevated,
        border: `1px solid ${token.colorBorderSecondary}`,
        borderRadius: 6,
        boxShadow: token.boxShadowSecondary,
        padding: "2px 4px",
        display: "flex",
        alignItems: "center",
        gap: 0,
      };
  const iconSize = docked ? 18 : 14;

  const bar = (
    <div
      onMouseDown={handleMouseDown}
      // 手机：点按钮不让编辑器失焦（否则键盘收起、整条跟着消失）
      onPointerDown={docked ? (e) => e.preventDefault() : undefined}
      className={docked ? "kb-table-dock-bar" : undefined}
      style={containerStyle}
    >
      <Btn
        icon={<Maximize2 size={iconSize} />}
        title="全屏查看（可缩放）"
        onClick={() => setZoomTable(findTableEl())}
      />
      <Btn
        icon={<AlignCenterHorizontal size={iconSize} />}
        title={vCenter ? "内容垂直居中：开（所有表格）" : "内容垂直居中：关（所有表格）"}
        active={vCenter}
        onClick={() => setVCenter(!vCenter)}
      />
      <Btn
        icon={<UnfoldVertical size={iconSize} />}
        title={`行距：${EDITOR_TABLE_DENSITY_LABELS[density]}（点击切到${EDITOR_TABLE_DENSITY_LABELS[nextDensity]}，所有表格）`}
        active={density !== "normal"}
        onClick={() => {
          setDensity(nextDensity);
          message.info({ content: `表格行距：${EDITOR_TABLE_DENSITY_LABELS[nextDensity]}`, key: "kb-table-density", duration: 1.2 });
        }}
      />
      {editable && (
        <>
          <VDivider />
          <Btn
            icon={<AlignLeft size={iconSize} />}
            title="本列左对齐"
            active={colAlign === "left"}
            onClick={() => setColumnAlign(editor, "left")}
          />
          <Btn
            icon={<AlignCenter size={iconSize} />}
            title="本列居中"
            active={colAlign === "center"}
            onClick={() => setColumnAlign(editor, "center")}
          />
          <Btn
            icon={<AlignRight size={iconSize} />}
            title="本列右对齐"
            active={colAlign === "right"}
            onClick={() => setColumnAlign(editor, "right")}
          />
        </>
      )}
      <VDivider />
      <Btn
        icon={<BoxSelect size={iconSize} />}
        title="选中整张表格"
        onClick={selectWholeTable}
      />
      <Btn
        icon={<RectangleHorizontal size={iconSize} />}
        title="选中整行"
        onClick={() => selectRowOrColumn("row")}
      />
      <Btn
        icon={<RectangleVertical size={iconSize} />}
        title="选中整列"
        onClick={() => selectRowOrColumn("column")}
      />
      <VDivider />
      <Btn
        icon={<Copy size={iconSize} />}
        title="复制整张表格（HTML + Markdown）"
        onClick={() => {
          void copyWholeTable();
        }}
      />
      <Btn
        icon={<ImageDown size={iconSize} />}
        title="导出表格为 PNG 图片"
        onClick={() => {
          void exportTableAsImage();
        }}
      />
      {/* 以下都会改文档：阅读模式下不渲染（否则能在只读笔记里删表，还会被自动保存） */}
      {editable && (
        <>
          <VDivider />
          <Btn
            icon={<ChevronLeft size={iconSize} />}
            title="在左侧加列"
            disabled={!can.addColumnBefore()}
            onClick={() => editor.chain().focus().addColumnBefore().run()}
          />
          <Btn
            icon={<ChevronRight size={iconSize} />}
            title="在右侧加列"
            disabled={!can.addColumnAfter()}
            onClick={() => editor.chain().focus().addColumnAfter().run()}
          />
          <Btn
            icon={<Columns3 size={iconSize} />}
            title="删除当前列"
            danger
            disabled={!can.deleteColumn()}
            onClick={() => editor.chain().focus().deleteColumn().run()}
          />
          <VDivider />
          <Btn
            icon={<ChevronUp size={iconSize} />}
            title="在上方加行"
            disabled={!can.addRowBefore()}
            onClick={() => editor.chain().focus().addRowBefore().run()}
          />
          <Btn
            icon={<ChevronDown size={iconSize} />}
            title="在下方加行"
            disabled={!can.addRowAfter()}
            onClick={() => editor.chain().focus().addRowAfter().run()}
          />
          <Btn
            icon={<Rows3 size={iconSize} />}
            title="删除当前行"
            danger
            disabled={!can.deleteRow()}
            onClick={() => editor.chain().focus().deleteRow().run()}
          />
          <VDivider />
          <Btn
            icon={<PanelTop size={iconSize} />}
            title="设置/取消标题行"
            disabled={!can.toggleHeaderRow()}
            onClick={() => editor.chain().focus().toggleHeaderRow().run()}
          />
          <Btn
            icon={<PanelLeft size={iconSize} />}
            title="设置/取消标题列"
            disabled={!can.toggleHeaderColumn()}
            onClick={() => editor.chain().focus().toggleHeaderColumn().run()}
          />
          <VDivider />
          <Btn
            icon={<Combine size={iconSize} />}
            title="合并单元格"
            disabled={!can.mergeCells()}
            onClick={() => editor.chain().focus().mergeCells().run()}
          />
          <Btn
            icon={<Split size={iconSize} />}
            title="拆分单元格"
            disabled={!can.splitCell()}
            onClick={() => editor.chain().focus().splitCell().run()}
          />
          <VDivider />
          <Btn
            icon={<Trash2 size={iconSize} />}
            title="删除整张表"
            danger
            disabled={!can.deleteTable()}
            onClick={() => editor.chain().focus().deleteTable().run()}
          />
        </>
      )}
    </div>
  );

  return (
    <>
      {createPortal(bar, dockEl ?? document.body)}
      {zoomViewer}
    </>
  );
}
