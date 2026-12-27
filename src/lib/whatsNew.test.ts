import { describe, expect, it } from "vitest";
import { compareVersion, pendingWhatsNew, type WhatsNewEntry } from "./whatsNew";
import { groupNoteTasks } from "./noteTasks";
import type { NoteTask } from "@/types";

const ENTRIES: WhatsNewEntry[] = [
  { version: "3.9.0", items: [{ title: "C" }, { title: "C-desk", desktopOnly: true }].map((i) => ({ desc: "", ...i })) },
  { version: "3.8.0", items: [{ title: "B", desc: "" }] },
  { version: "3.7.3", items: [{ title: "A", desc: "" }] },
];
const titles = (xs: { title: string }[]) => xs.map((x) => x.title);

describe("compareVersion", () => {
  it("按数字逐段比较，忽略前缀 v 和后缀", () => {
    expect(compareVersion("3.7.10", "3.7.9")).toBeGreaterThan(0);
    expect(compareVersion("v3.8.0", "3.8.0")).toBe(0);
    expect(compareVersion("3.8.0-beta.1", "3.8.0")).toBe(0);
    expect(compareVersion("3.7", "3.7.1")).toBeLessThan(0);
  });
});

describe("pendingWhatsNew", () => {
  it("升级：合并上次看过之后、不超过当前版本的所有条目", () => {
    expect(titles(pendingWhatsNew("3.8.0", "3.7.2", false, ENTRIES))).toEqual(["B", "A"]);
    expect(titles(pendingWhatsNew("3.9.1", "3.7.3", false, ENTRIES))).toEqual(["C", "C-desk", "B"]);
  });

  it("看过了 / 没有新条目的版本：不弹", () => {
    expect(pendingWhatsNew("3.8.0", "3.8.0", false, ENTRIES)).toEqual([]);
    expect(pendingWhatsNew("3.8.5", "3.8.0", false, ENTRIES)).toEqual([]);
  });

  it("从没记录过：只弹当前版本线最新的一条", () => {
    expect(titles(pendingWhatsNew("3.8.2", null, false, ENTRIES))).toEqual(["B"]);
    expect(pendingWhatsNew("3.7.0", null, false, ENTRIES)).toEqual([]);
  });

  it("手机上去掉桌面端专属条目", () => {
    expect(titles(pendingWhatsNew("3.9.0", "3.8.0", true, ENTRIES))).toEqual(["C"]);
  });
});

describe("groupNoteTasks", () => {
  const t = (note_id: number, line: number, text: string, checked = false, note_title = `笔记${note_id}`): NoteTask => ({
    note_id,
    note_title,
    folder_id: null,
    is_daily: false,
    daily_date: null,
    note_created_at: "",
    note_updated_at: "",
    line,
    checked,
    text,
    depth: 0,
  });
  const list = [t(2, 0, "买菜"), t(2, 1, "写周报", true), t(1, 3, "Buy milk", false, "购物清单")];

  it("按笔记分组、保持顺序、统计未完成数", () => {
    const g = groupNoteTasks(list);
    expect(g.map((x) => [x.noteId, x.tasks.length, x.openCount])).toEqual([
      [2, 2, 1],
      [1, 1, 1],
    ]);
  });

  it("关键词：命中标题整篇保留，否则只留命中的任务，不区分大小写", () => {
    expect(groupNoteTasks(list, "购物").map((x) => x.tasks.length)).toEqual([1]);
    expect(groupNoteTasks(list, "MILK")[0].noteId).toBe(1);
    const g = groupNoteTasks(list, "周报");
    expect(g.map((x) => [x.noteId, x.tasks.map((y) => y.text), x.openCount])).toEqual([[2, ["写周报"], 0]]);
  });

  describe("排序", () => {
    // 日记 12-20（刚被改过）、普通笔记 12-25 创建、日记 12-24（12-27 才补写）、普通笔记 12-10 创建
    const n = (
      note_id: number,
      note_title: string,
      created: string,
      updated: string,
      daily: string | null = null,
    ): NoteTask => ({
      ...t(note_id, 0, "x", false, note_title),
      is_daily: daily !== null,
      daily_date: daily,
      note_created_at: created,
      note_updated_at: updated,
    });
    const notes = [
      n(1, "2025-12-20", "2026-12-20 08:00:00", "2026-12-27 23:00:00", "2026-12-20"),
      n(2, "10-规范", "2026-12-25 09:00:00", "2026-12-25 09:00:00"),
      n(3, "2025-12-24", "2026-12-27 07:00:00", "2026-12-26 21:00:00", "2026-12-24"),
      n(4, "2-整理", "2026-12-10 09:00:00", "2026-12-26 22:00:00"),
    ];
    const ids = (sort?: "date" | "updated" | "title") => groupNoteTasks(notes, "", sort).map((g) => g.noteId);

    it("默认按日期：日记用日记日期（不是创建时间），其余用创建日期，与修改时间无关", () => {
      expect(ids()).toEqual([2, 3, 1, 4]);
    });

    it("勾选任务刷新了修改时间，按日期排时位置不变", () => {
      const touched = notes.map((x) => (x.note_id === 4 ? { ...x, note_updated_at: "2026-12-28 00:00:00" } : x));
      expect(groupNoteTasks(touched).map((g) => g.noteId)).toEqual([2, 3, 1, 4]);
    });

    it("按修改时间、按标题（数字按数值比）", () => {
      expect(ids("updated")).toEqual([1, 4, 3, 2]);
      expect(ids("title")).toEqual([4, 2, 1, 3]);
    });
  });
});
