/**
 * 公式节点：在官方 InlineMath / BlockMath 上补三件事
 *   1. 点击（或选中后按 Enter）弹出编辑框 —— 官方扩展只渲染，不带编辑界面
 *   2. 存成 `$…$` / `$$…$$`，读入时原样识别（规则见 lib/mathMarkdown.ts）
 *   3. 正文里手敲的 `$…$` 写盘时不做 Markdown 转义
 *
 * 弹窗由 TiptapEditor 里的 MathEditModal 渲染，工具栏 / 斜杠菜单 / 手机插入面板都只拿得到
 * editor 实例，所以用编辑器事件通知它，不必层层传回调。
 */
import { Node, type Editor } from "@tiptap/core";
import { BlockMath, InlineMath } from "@tiptap/extension-mathematics";
import { Fragment, type Mark, type Node as PMNode } from "@tiptap/pm/model";
import { NodeSelection } from "@tiptap/pm/state";
import type { NodeViewRenderer } from "@tiptap/core";
import {
  blockMathBody,
  hasStrayDollar,
  installMathRules,
  isInlineMathSafe,
  mathToHtml,
  splitLiteralMath,
  type MathMarkdownIt,
} from "@/lib/mathMarkdown";

export type MathKind = "inline" | "block";

export interface MathEditRequest {
  kind: MathKind;
  /** 有值 = 修改该位置的公式；没有 = 在光标处新插入 */
  target?: { pos: number; latex: string };
}

declare module "@tiptap/core" {
  interface EditorEvents {
    mathEdit: MathEditRequest;
  }
}

/** 弹出公式编辑框（只读状态下不响应） */
export function openMathEditor(editor: Editor, req: MathEditRequest): void {
  if (!editor.isEditable) return;
  editor.emit("mathEdit", req);
}

function requestEdit(editor: Editor, node: PMNode, pos: number): void {
  openMathEditor(editor, {
    kind: node.type.name === "blockMath" ? "block" : "inline",
    target: { pos, latex: String(node.attrs.latex ?? "") },
  });
}

/** 给官方 NodeView 的 DOM 挂上点击编辑 */
function withClickToEdit(editor: Editor, parent: NodeViewRenderer | null | undefined) {
  return ((props) => {
    const view = parent!(props);
    (view.dom as HTMLElement).addEventListener("click", () => {
      const pos = props.getPos();
      if (pos != null) requestEdit(editor, props.node, pos);
    });
    return view;
  }) as NodeViewRenderer;
}

/** 选中公式按 Enter = 编辑；默认行为是把段落从公式处拆开 */
function editOnEnter(editor: Editor, name: string): boolean {
  const sel = editor.state.selection;
  if (!(sel instanceof NodeSelection) || sel.node.type.name !== name) return false;
  requestEdit(editor, sel.node, sel.from);
  return true;
}

const parse = { setup: (md: MathMarkdownIt) => installMathRules(md) };

/** 行内公式能否写成 `$…$`：看公式本身，也看同一段里的邻居会不会和它抢 `$` */
function canWriteDollar(out: string, latex: string, parent: PMNode, index: number): boolean {
  if (!isInlineMathSafe(latex) || out.endsWith("$")) return false;
  const next = index + 1 < parent.childCount ? parent.child(index + 1) : null;
  if (next?.type.name === "inlineMath") return false; // `$a$$b$` 分不开
  if (next?.isText && /^[$\d]/.test(next.text ?? "")) return false;
  for (let i = 0; i < parent.childCount; i++) {
    const c = parent.child(i);
    if (c.isText && !c.marks.some((m) => m.type.spec.code) && hasStrayDollar(c.text ?? "")) {
      return false;
    }
  }
  return true;
}

export const InlineMathNode = InlineMath.extend({
  addNodeView() {
    return withClickToEdit(this.editor, this.parent?.());
  },
  addKeyboardShortcuts() {
    return { Enter: () => editOnEnter(this.editor, this.name) };
  },
  addStorage() {
    return {
      markdown: {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        serialize(state: any, node: PMNode, parent: PMNode, index: number) {
          const latex = String(node.attrs.latex ?? "").replace(/\s*\n\s*/g, " ");
          if (!canWriteDollar(state.out, latex, parent, index)) {
            state.write(mathToHtml("inline", latex));
            return;
          }
          // 管道表格里 `|` 是列分隔符，写成 `\|`，markdown-it 拆列时会还原
          state.write(`$${state.inPipeTable ? latex.replace(/\|/g, "\\|") : latex}$`);
        },
        parse,
      },
    };
  },
});

export const BlockMathNode = BlockMath.extend({
  addNodeView() {
    return withClickToEdit(this.editor, this.parent?.());
  },
  addKeyboardShortcuts() {
    return { Enter: () => editOnEnter(this.editor, this.name) };
  },
  addStorage() {
    return {
      markdown: {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        serialize(state: any, node: PMNode) {
          const latex = String(node.attrs.latex ?? "");
          const body = blockMathBody(latex);
          if (body == null) {
            state.write(mathToHtml("block", latex));
          } else {
            state.write("$$\n");
            state.text(body, false);
            state.ensureNewLine();
            state.write("$$");
          }
          state.closeBlock(node);
        },
        parse,
      },
    };
  },
});

/** 替换 StarterKit 的 Text：除了手敲的 `$…$` 原样写出，其余与 tiptap-markdown 默认实现一致 */
export const TextWithMath = Node.create({
  name: "text",
  group: "inline",
  addStorage() {
    return {
      markdown: {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        serialize(state: any, node: PMNode) {
          for (const piece of splitLiteralMath(node.text ?? "")) {
            if (piece.raw) {
              state.text(piece.text, false);
            } else {
              state.text(piece.text.replace(/</g, "&lt;").replace(/>/g, "&gt;"));
            }
            state.atBlockStart = false; // 行首转义只对第一段生效
          }
        },
      },
    };
  },
});

/** 段落里是否有行内公式（公式不计入 textContent，判断「是否为空」时要单独看） */
export function hasInlineMath(textblock: PMNode): boolean {
  for (let i = 0; i < textblock.childCount; i++) {
    if (textblock.child(i).type.name === "inlineMath") return true;
  }
  return false;
}

const DELIMITER_MARKS = new Set(["bold", "italic", "strike"]);

/**
 * 写盘前去掉公式上的粗体 / 斜体 / 删除线。
 *
 * 这几种标记写成 `**` `*` `~~`，紧贴 `$` 且外侧是中文时不符合 CommonMark 的配对规则，
 * tiptap-markdown 会把标记往里挪 —— 直接插进公式里（`$**x**$`）。它们对公式本来也没有显示效果。
 * 没有这种情况时返回原文档，不额外复制。
 */
export function stripMathDelimiterMarks(doc: PMNode): PMNode {
  const isDelimiter = (m: Mark) => DELIMITER_MARKS.has(m.type.name);
  const walk = (node: PMNode): PMNode => {
    if (node.type.name === "inlineMath") {
      return node.marks.some(isDelimiter) ? node.mark(node.marks.filter((m) => !isDelimiter(m))) : node;
    }
    if (node.childCount === 0) return node;
    let changed = false;
    const kids: PMNode[] = [];
    node.forEach((child) => {
      const next = walk(child);
      if (next !== child) changed = true;
      kids.push(next);
    });
    return changed ? node.copy(Fragment.fromArray(kids)) : node;
  };
  return walk(doc);
}
