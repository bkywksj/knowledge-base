import { Extension, type Editor } from "@tiptap/core";
import { TableCell } from "@tiptap/extension-table-cell";
import { TableHeader } from "@tiptap/extension-table-header";
import { isInTable, selectedRect, TableMap } from "@tiptap/pm/tables";
import type { Node as PMNode } from "@tiptap/pm/model";
import { Plugin, PluginKey, type Transaction } from "@tiptap/pm/state";

/**
 * 表格列的水平对齐：存在单元格的 `align` 属性上，写盘时进 GFM 分隔行（`:---` / `:---:` / `---:`），
 * 所以换设备、导出 .md 都保留。读入时 markdown-it 会把分隔行渲染成 `<td style="text-align:center">`，
 * 这里从 style（或老式 align 属性）读回来。
 *
 * 左对齐 = 默认，存 null（分隔行写 `---`，不给老笔记平白加冒号）。
 */
export type TableCellAlign = "left" | "center" | "right";

function parseAlign(el: HTMLElement): TableCellAlign | null {
  const raw = (el.style.textAlign || el.getAttribute("align") || "").toLowerCase();
  return raw === "center" || raw === "right" ? raw : null;
}

const alignAttr = {
  align: {
    default: null as TableCellAlign | null,
    parseHTML: (el: HTMLElement) => parseAlign(el),
    renderHTML: (attrs: { align?: TableCellAlign | null }) =>
      attrs.align === "center" || attrs.align === "right"
        ? { style: `text-align: ${attrs.align}` }
        : {},
  },
};

export const AlignedTableCell = TableCell.extend({
  addAttributes() {
    return { ...this.parent?.(), ...alignAttr };
  },
});

export const AlignedTableHeader = TableHeader.extend({
  addAttributes() {
    return { ...this.parent?.(), ...alignAttr };
  },
});

/**
 * 新加的行 / 列（prosemirror-tables 的 addRow 用 createAndFill，不带属性）跟上所在列的对齐：
 * 首行那格有 align、本格没有 → 补上。只补空值，不覆盖已有的（HTML 表格可能逐格对齐）。
 * 不补的话：居中列里新加一行是左对齐，存盘重开后又变居中（分隔行只看首行），前后不一致。
 */
export const TableAlignSync = Extension.create({
  name: "tableAlignSync",
  addProseMirrorPlugins() {
    return [
      new Plugin({
        key: new PluginKey("tableAlignSync"),
        appendTransaction(trs, _old, state) {
          if (!trs.some((t) => t.docChanged)) return null;
          let tr: Transaction | null = null;
          state.doc.descendants((node, pos) => {
            if (node.type.spec.tableRole !== "table") return true;
            const map = TableMap.get(node);
            const tableStart = pos + 1;
            for (let col = 0; col < map.width; col++) {
              const head = node.nodeAt(map.map[col]);
              const align = head?.attrs.align;
              if (!align) continue;
              for (let row = 1; row < map.height; row++) {
                const cellPos = map.map[row * map.width + col];
                const cell = node.nodeAt(cellPos);
                if (!cell || cell.attrs.align || !("align" in cell.attrs)) continue;
                if ((cell.attrs.colspan ?? 1) > 1) continue;
                tr = tr ?? state.tr;
                tr.setNodeMarkup(tableStart + cellPos, undefined, { ...cell.attrs, align });
              }
            }
            return false;
          });
          return tr;
        },
      }),
    ];
  },
});

/** GFM 分隔行里一列的写法 */
export function gfmDelimiter(align: unknown): string {
  if (align === "center") return ":---:";
  if (align === "right") return "---:";
  return "---";
}

/** 表格首行各列的对齐（序列化分隔行用；合并单元格的表走 HTML，不会进这里） */
export function headerRowAligns(row: PMNode): Array<TableCellAlign | null> {
  const out: Array<TableCellAlign | null> = [];
  row.forEach((cell) => out.push((cell.attrs.align as TableCellAlign | null) ?? null));
  return out;
}

/** 光标 / 选区所在列当前的对齐（取所在单元格；多列选区取左上角那格） */
export function currentColumnAlign(editor: Editor): TableCellAlign {
  const state = editor.state;
  if (!isInTable(state)) return "left";
  const rect = selectedRect(state);
  const pos = rect.map.map[rect.top * rect.map.width + rect.left];
  const cell = rect.table.nodeAt(pos);
  const a = cell?.attrs.align;
  return a === "center" || a === "right" ? a : "left";
}

/** 把光标 / 选区覆盖的整列（从表头到末行）设成同一种水平对齐 */
export function setColumnAlign(editor: Editor, align: TableCellAlign): boolean {
  const value = align === "left" ? null : align;
  return editor
    .chain()
    .focus()
    .command(({ state, tr, dispatch }) => {
      if (!isInTable(state)) return false;
      const rect = selectedRect(state);
      const { map, tableStart, table } = rect;
      const seen = new Set<number>();
      for (let col = rect.left; col < rect.right; col++) {
        for (let row = 0; row < map.height; row++) {
          const pos = map.map[row * map.width + col];
          if (seen.has(pos)) continue;
          seen.add(pos);
          const cell = table.nodeAt(pos);
          if (!cell || cell.attrs.align === value) continue;
          tr.setNodeMarkup(tableStart + pos, undefined, { ...cell.attrs, align: value });
        }
      }
      if (dispatch) dispatch(tr);
      return true;
    })
    .run();
}
