import { describe, it, expect } from "vitest";
import { moveKanbanItem, sortKanbanItems, type KanbanOrderState } from "./useKanbanOrder";

const id = (x: string) => x;
const S = (pinned: string[] = [], order: string[] = []): KanbanOrderState => ({ pinned, order });

describe("sortKanbanItems", () => {
  it("置顶在前（按置顶顺序）→ 未排序保持原序 → 已排序按 order", () => {
    const items = ["a", "b", "c", "d", "e"];
    expect(sortKanbanItems(items, id, S(["d", "b"], ["e", "a"]))).toEqual(["d", "b", "c", "e", "a"]);
  });
  it("没有任何状态时保持原顺序", () => {
    expect(sortKanbanItems(["x", "y"], id, S())).toEqual(["x", "y"]);
  });
});

describe("moveKanbanItem", () => {
  it("同列下移：index 按含自身的显示顺序计算", () => {
    const s = moveKanbanItem(S(), ["a", "b", "c"], "a", 3);
    expect(sortKanbanItems(["a", "b", "c"], id, s)).toEqual(["b", "c", "a"]);
  });
  it("同列上移", () => {
    const s = moveKanbanItem(S(), ["a", "b", "c"], "c", 0);
    expect(sortKanbanItems(["a", "b", "c"], id, s)).toEqual(["c", "a", "b"]);
  });
  it("非置顶条目拖到置顶区会被夹回置顶区之后", () => {
    const st = S(["p"]);
    const s = moveKanbanItem(st, ["p", "a", "b"], "b", 0);
    expect(s.pinned).toEqual(["p"]);
    expect(sortKanbanItems(["p", "a", "b"], id, s)).toEqual(["p", "b", "a"]);
  });
  it("置顶条目之间可调整顺序，且不影响其它列的置顶", () => {
    const st = S(["p1", "x", "p2"]);
    const s = moveKanbanItem(st, ["p1", "p2", "a"], "p2", 0);
    expect(s.pinned).toEqual(["p2", "p1", "x"]);
  });
  it("跨列拖入：插到目标列指定位置", () => {
    const s = moveKanbanItem(S(), ["a", "b"], "z", 1);
    expect(sortKanbanItems(["a", "z", "b"], id, s)).toEqual(["a", "z", "b"]);
  });
  it("不打乱其它列已排序条目的相对顺序", () => {
    const st = S([], ["o1", "a", "o2", "b"]);
    const s = moveKanbanItem(st, ["a", "b"], "b", 0);
    expect(s.order.filter((x) => x.startsWith("o"))).toEqual(["o1", "o2"]);
    expect(sortKanbanItems(["a", "b"], id, s)).toEqual(["b", "a"]);
  });
});
