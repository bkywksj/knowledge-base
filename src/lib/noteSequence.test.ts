import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Note } from "@/types";

const list = vi.fn();
const listAll = vi.fn();
vi.mock("@/lib/api", () => ({
  noteApi: { list: (...a: unknown[]) => list(...a) },
  dailyApi: { listAll: (...a: unknown[]) => listAll(...a) },
}));

import { clearNoteSequence, getNeighbors, setNoteSequence } from "./noteSequence";

const note = (id: number, extra: Partial<Note> = {}) => ({ id, title: `N${id}`, folder_id: 7, is_daily: false, ...extra }) as Note;
const items = (ids: number[]) => ids.map((id) => ({ id, title: `N${id}` }));

describe("noteSequence", () => {
  beforeEach(() => {
    clearNoteSequence();
    list.mockReset();
    listAll.mockReset();
  });

  it("按登记的列表顺序取上一篇 / 下一篇，并带上 search", async () => {
    setNoteSequence(items([1, 2, 3]), { search: "?q=x" });
    const n = await getNeighbors(note(2));
    expect(n.prev?.id).toBe(1);
    expect(n.next?.id).toBe(3);
    expect(n.search).toBe("?q=x");
    expect(list).not.toHaveBeenCalled();
  });

  it("到列表两头：没有上一篇 / 下一篇（列表完整时不再翻页）", async () => {
    setNoteSequence(items([1, 2, 3]));
    expect((await getNeighbors(note(1))).prev).toBeNull();
    expect((await getNeighbors(note(3))).next).toBeNull();
    expect(list).not.toHaveBeenCalled();
  });

  it("停在已加载的最后一篇：按查询条件接着取下一页", async () => {
    // 列表页只加载了 30 条，总共 31 条
    setNoteSequence(items(Array.from({ length: 30 }, (_, i) => i + 1)), { query: { folder_id: 7 }, total: 31 });
    list.mockResolvedValueOnce({ items: items(Array.from({ length: 31 }, (_, i) => i + 1)), total: 31 });
    const n = await getNeighbors(note(30));
    expect(list).toHaveBeenCalledWith(expect.objectContaining({ folder_id: 7, page: 1, page_size: 100 }));
    expect(n.next?.id).toBe(31);
  });

  it("不在登记的列表里：普通笔记按同文件夹默认排序兜底", async () => {
    setNoteSequence(items([1, 2, 3]));
    list.mockResolvedValueOnce({ items: items([10, 11, 12]), total: 3 });
    const n = await getNeighbors(note(11));
    expect(list).toHaveBeenCalledWith(expect.objectContaining({ folder_id: 7, include_descendants: false, sort_by: "default" }));
    expect(n.prev?.id).toBe(10);
    expect(n.next?.id).toBe(12);
  });

  it("日记兜底：按日期从早到晚，左滑是更晚的一天", async () => {
    listAll.mockResolvedValueOnce([
      { id: 3, title: "", daily_date: "2026-12-03" },
      { id: 1, title: "", daily_date: "2026-12-01" },
      { id: 2, title: "", daily_date: "2026-12-02" },
    ]);
    const n = await getNeighbors(note(2, { is_daily: true }));
    expect(n.prev?.id).toBe(1);
    expect(n.next?.id).toBe(3);
    expect(n.next?.title).toBe("2026-12-03");
  });

  it("兜底也找不到这篇（例如隐藏笔记）：两头都没有", async () => {
    list.mockResolvedValueOnce({ items: items([10]), total: 1 });
    const n = await getNeighbors(note(99));
    expect(n.prev).toBeNull();
    expect(n.next).toBeNull();
  });
});
