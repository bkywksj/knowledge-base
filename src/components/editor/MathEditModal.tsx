/**
 * 公式编辑弹窗：输入 LaTeX、实时预览。新插入和修改共用。
 * 由 openMathEditor() 通过编辑器的 mathEdit 事件唤起（见 MathNodes.ts）。
 */
import { useEffect, useMemo, useState } from "react";
import type { Editor } from "@tiptap/core";
import { NodeSelection, Selection } from "@tiptap/pm/state";
import { Button, Input, Modal, message, theme as antdTheme } from "antd";
import katex from "katex";
import { insertBlockNodes } from "./insertBlockNodes";
import type { MathEditRequest } from "./MathNodes";

export function MathEditModal({ editor }: { editor: Editor }) {
  const { token } = antdTheme.useToken();
  const [open, setOpen] = useState(false);
  const [req, setReq] = useState<MathEditRequest | null>(null);
  const [latex, setLatex] = useState("");

  useEffect(() => {
    const onEdit = (r: MathEditRequest) => {
      setReq(r);
      setLatex(r.target?.latex ?? "");
      setOpen(true);
    };
    editor.on("mathEdit", onEdit);
    return () => {
      editor.off("mathEdit", onEdit);
    };
  }, [editor]);

  const isBlock = req?.kind === "block";
  const editing = !!req?.target;
  const value = latex.trim();

  const preview = useMemo(() => {
    if (!value) return null;
    try {
      // 参数与编辑器里的公式节点一致，预览即所得
      return { html: katex.renderToString(value) };
    } catch (e) {
      return { error: e instanceof Error ? e.message : String(e) };
    }
  }, [value]);

  /** 弹窗期间正文可能被同步 / 外部修改替换，动手前核对目标还是原来那个公式 */
  function findTarget() {
    const target = req?.target;
    if (!target) return null;
    const { doc } = editor.state;
    const node = target.pos < doc.content.size ? doc.nodeAt(target.pos) : null;
    const name = isBlock ? "blockMath" : "inlineMath";
    if (node?.type.name === name && String(node.attrs.latex ?? "") === target.latex) {
      return { pos: target.pos, node };
    }
    message.warning("笔记内容已变化，请重新点击公式再改");
    return null;
  }

  function submit() {
    if (!req || !value) return;
    if (editing) {
      const hit = findTarget();
      if (hit) {
        editor.view.dispatch(
          editor.state.tr.setNodeMarkup(hit.pos, undefined, { ...hit.node.attrs, latex: value }),
        );
      }
    } else if (isBlock) {
      insertBlockNodes(editor, [{ type: "blockMath", attrs: { latex: value } }]);
    } else {
      editor
        .chain()
        .focus()
        .insertContent({ type: "inlineMath", attrs: { latex: value } })
        .run();
    }
    setOpen(false);
  }

  function remove() {
    const hit = findTarget();
    if (hit) {
      editor.view.dispatch(editor.state.tr.delete(hit.pos, hit.pos + hit.node.nodeSize));
    }
    setOpen(false);
  }

  /** 点开公式时它处于选中状态，关闭后接着打字会把它替换掉，所以把光标挪到公式后面 */
  function restoreCursor() {
    if (!editor.isEditable) return;
    const { selection, doc, tr } = editor.state;
    if (selection instanceof NodeSelection && /^(inline|block)Math$/.test(selection.node.type.name)) {
      editor.view.dispatch(tr.setSelection(Selection.near(doc.resolve(selection.to), 1)));
    }
    editor.commands.focus(undefined, { scrollIntoView: false });
  }

  return (
    <Modal
      title={`${editing ? "编辑" : "插入"}${isBlock ? "块级" : "行内"}公式`}
      open={open}
      onCancel={() => setOpen(false)}
      afterClose={restoreCursor}
      width={520}
      destroyOnHidden
      footer={
        <div className="flex items-center">
          {editing && (
            <Button danger type="text" onClick={remove}>
              删除公式
            </Button>
          )}
          <div className="ml-auto flex gap-2">
            <Button onClick={() => setOpen(false)}>取消</Button>
            <Button type="primary" disabled={!value} onClick={submit}>
              {editing ? "确定" : "插入"}
            </Button>
          </div>
        </div>
      }
    >
      <Input.TextArea
        autoFocus
        value={latex}
        onChange={(e) => setLatex(e.target.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter" || e.nativeEvent.isComposing) return;
          // 行内公式只有一行，Enter 直接确定；块级公式 Enter 换行，Ctrl/⌘+Enter 确定
          if (!isBlock || e.ctrlKey || e.metaKey) {
            e.preventDefault();
            submit();
          }
        }}
        autoSize={{ minRows: isBlock ? 4 : 2, maxRows: 12 }}
        placeholder={isBlock ? "输入 LaTeX，如 \\sum_{i=1}^{n} x_i" : "输入 LaTeX，如 x^2 + y^2"}
        style={{ fontFamily: '"JetBrains Mono", "Fira Code", "Consolas", monospace' }}
      />
      <div
        className="mt-3 overflow-x-auto rounded px-3 py-3"
        style={{ background: token.colorFillQuaternary, minHeight: 56 }}
      >
        {!preview ? (
          <span className="text-xs" style={{ color: token.colorTextTertiary }}>
            预览：不用写两边的 $，
            {isBlock ? "Enter 换行，Ctrl / ⌘ + Enter 确定" : "Enter 确定"}
          </span>
        ) : preview.error ? (
          <span className="text-xs" style={{ color: token.colorError }}>
            {preview.error}
          </span>
        ) : (
          <span dangerouslySetInnerHTML={{ __html: preview.html ?? "" }} />
        )}
      </div>
    </Modal>
  );
}
