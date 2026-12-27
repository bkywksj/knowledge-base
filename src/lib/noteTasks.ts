/**
 * 「笔记任务」视图的纯逻辑：按笔记分组 + 关键词过滤 + 排序。页面在 components/tasks/NoteTasksView.tsx。
 */
import type { NoteTask } from "@/types";

/**
 * 笔记分组的排序方式：
 * - date：日期新的在前（日记用日记日期，其余用创建日期）。默认。勾选任务不会让分组跳动
 * - updated：最近修改在前。勾选任务会改写笔记，所在分组会跳到最上面
 * - title：按标题（数字按数值比，「2-xx」排在「10-xx」前面）
 */
export type NoteTaskSort = "date" | "updated" | "title";

export const NOTE_TASK_SORT_OPTIONS: { value: NoteTaskSort; label: string }[] = [
  { value: "date", label: "按日期" },
  { value: "updated", label: "按修改时间" },
  { value: "title", label: "按标题" },
];

const SORT_STORAGE_KEY = "tasks.noteTasksSort";

export function loadNoteTaskSort(): NoteTaskSort {
  try {
    const v = localStorage.getItem(SORT_STORAGE_KEY);
    return v === "updated" || v === "title" ? v : "date";
  } catch {
    return "date";
  }
}

export function saveNoteTaskSort(v: NoteTaskSort): void {
  try {
    localStorage.setItem(SORT_STORAGE_KEY, v);
  } catch {
    // 存不了就只在本次生效
  }
}

export interface NoteTaskGroup {
  noteId: number;
  title: string;
  isDaily: boolean;
  /** 排序用的日期 YYYY-MM-DD：日记取日记日期，其余取创建日期 */
  dateKey: string;
  createdAt: string;
  updatedAt: string;
  tasks: NoteTask[];
  openCount: number;
}

function noteDateKey(t: NoteTask): string {
  return (t.is_daily && t.daily_date) || (t.note_created_at ?? "").slice(0, 10);
}

const desc = (a: string, b: string) => (a < b ? 1 : a > b ? -1 : 0);

function compareGroups(a: NoteTaskGroup, b: NoteTaskGroup, sort: NoteTaskSort): number {
  let r = 0;
  if (sort === "updated") {
    r = desc(a.updatedAt, b.updatedAt);
  } else if (sort === "title") {
    r = a.title.localeCompare(b.title, "zh-Hans-CN", { numeric: true });
  } else {
    r = desc(a.dateKey, b.dateKey) || desc(a.createdAt, b.createdAt);
  }
  return r || b.noteId - a.noteId;
}

/**
 * 按笔记分组并排序，笔记内保持行序。
 * 关键词命中笔记标题时整篇保留；否则只保留文字命中的任务。不区分大小写。
 */
export function groupNoteTasks(tasks: NoteTask[], keyword = "", sort: NoteTaskSort = "date"): NoteTaskGroup[] {
  const kw = keyword.trim().toLowerCase();
  const map = new Map<number, NoteTaskGroup>();
  for (const t of tasks) {
    let g = map.get(t.note_id);
    if (!g) {
      g = {
        noteId: t.note_id,
        title: t.note_title || "无标题",
        isDaily: t.is_daily,
        dateKey: noteDateKey(t),
        createdAt: t.note_created_at ?? "",
        updatedAt: t.note_updated_at ?? "",
        tasks: [],
        openCount: 0,
      };
      map.set(t.note_id, g);
    }
    g.tasks.push(t);
  }
  const out: NoteTaskGroup[] = [];
  for (const g of map.values()) {
    if (kw && !g.title.toLowerCase().includes(kw)) {
      g.tasks = g.tasks.filter((t) => t.text.toLowerCase().includes(kw));
      if (g.tasks.length === 0) continue;
    }
    g.openCount = g.tasks.filter((t) => !t.checked).length;
    out.push(g);
  }
  return out.sort((a, b) => compareGroups(a, b, sort));
}
