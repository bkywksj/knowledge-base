import { describe, expect, it } from "vitest";
import { getSchema } from "@tiptap/core";
import StarterKit from "@tiptap/starter-kit";
import { Table } from "@tiptap/extension-table";
import { TableRow } from "@tiptap/extension-table-row";
import { EditorState, type Plugin } from "@tiptap/pm/state";
import {
  AlignedTableCell,
  AlignedTableHeader,
  TableAlignSync,
  gfmDelimiter,
  headerRowAligns,
} from "./tableAlign";

const schema = getSchema([StarterKit, Table, TableRow, AlignedTableCell, AlignedTableHeader]);

function para(text: string) {
  return schema.nodes.paragraph.create(null, text ? schema.text(text) : undefined);
}

function buildDoc(headAligns: Array<string | null>, bodyAligns: Array<string | null>) {
  const head = schema.nodes.tableRow.create(
    null,
    headAligns.map((a, i) => schema.nodes.tableHeader.create({ align: a }, para(`h${i}`))),
  );
  const body = schema.nodes.tableRow.create(
    null,
    bodyAligns.map((a, i) => schema.nodes.tableCell.create({ align: a }, para(`c${i}`))),
  );
  return schema.nodes.doc.create(null, [schema.nodes.table.create(null, [head, body]), para("after")]);
}

function syncPlugin(): Plugin {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const cfg = TableAlignSync.config as any;
  return cfg.addProseMirrorPlugins.call({})[0];
}

describe("gfmDelimiter", () => {
  it("左对齐 / 默认写成 ---，不给老笔记加冒号", () => {
    expect(gfmDelimiter(null)).toBe("---");
    expect(gfmDelimiter("left")).toBe("---");
    expect(gfmDelimiter(undefined)).toBe("---");
  });
  it("居中 / 右对齐写 GFM 冒号语法", () => {
    expect(gfmDelimiter("center")).toBe(":---:");
    expect(gfmDelimiter("right")).toBe("---:");
  });
});

describe("headerRowAligns", () => {
  it("按列取首行单元格的 align", () => {
    const doc = buildDoc([null, "center", "right"], [null, null, null]);
    expect(headerRowAligns(doc.firstChild!.firstChild!)).toEqual([null, "center", "right"]);
  });
});

describe("TableAlignSync", () => {
  it("文档变化后，新行里没对齐的格子跟上表头那一列的对齐", () => {
    const state = EditorState.create({ doc: buildDoc([null, "center"], [null, null]), plugins: [syncPlugin()] });
    // 任意一次改动文档（在表格后面的段落里打字）触发 appendTransaction
    const end = state.doc.content.size - 1;
    const res = state.applyTransaction(state.tr.insertText("x", end)).state;
    const body = res.doc.firstChild!.child(1);
    expect(body.child(0).attrs.align).toBeNull();
    expect(body.child(1).attrs.align).toBe("center");
  });

  it("不覆盖格子上已有的对齐（HTML 表格可能逐格设置）", () => {
    const state = EditorState.create({ doc: buildDoc(["center"], ["right"]), plugins: [syncPlugin()] });
    const end = state.doc.content.size - 1;
    const res = state.applyTransaction(state.tr.insertText("x", end)).state;
    expect(res.doc.firstChild!.child(1).child(0).attrs.align).toBe("right");
  });

  it("没改文档（只动选区）时不产生额外事务", () => {
    const state = EditorState.create({ doc: buildDoc(["center"], [null]), plugins: [syncPlugin()] });
    const { transactions } = state.applyTransaction(state.tr.setMeta("noop", true));
    expect(transactions).toHaveLength(1);
  });
});
