import type { Editor, JSONContent } from "@tiptap/core";
import { NodeSelection, Selection, TextSelection } from "@tiptap/pm/state";

/**
 * 在光标处一次性插入一组块级节点（图片 / 视频），插完把光标放到它们后面的正文里。
 *
 * 为什么不能循环里一张张 insertContent：图片、视频是可选中的原子块，tiptap 插完后
 * 选区会落成「选中刚插的这张图」（NodeSelection）。下一次 insertContent 就是「替换
 * 选中内容」，第二张把第一张顶掉 —— 多选几张最后只剩一张（手机端用户实测反馈）。
 *
 * 插完后若仍是 NodeSelection，接着打字也会把图替换掉，所以把光标挪到后面最近的
 * 文本位置；文档末尾没有正文段落时补一个空段落。
 */
export function insertBlockNodes(
  editor: Editor,
  nodes: JSONContent[],
  opts: { focus?: boolean } = {},
): void {
  if (nodes.length === 0) return;
  const chain = opts.focus === false ? editor.chain() : editor.chain().focus();
  chain
    .insertContent(nodes)
    .command(({ tr }) => {
      const sel = tr.selection;
      if (!(sel instanceof NodeSelection)) return true;
      const end = sel.to;
      const next = Selection.findFrom(tr.doc.resolve(end), 1, true);
      if (next) {
        tr.setSelection(next);
        return true;
      }
      const paragraph = tr.doc.type.schema.nodes.paragraph;
      if (!paragraph) return true;
      tr.insert(end, paragraph.create());
      tr.setSelection(TextSelection.create(tr.doc, end + 1));
      return true;
    })
    .run();
}
