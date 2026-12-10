/**
 * 「笔记任务」视图的纯逻辑：按笔记分组 + 关键词过滤。页面在 components/tasks/NoteTasksView.tsx。
 */
import type { NoteTask } from "@/types";

export interface NoteTaskGroup {
  noteId: number;
  title: string;
  isDaily: boolean;
  tasks: NoteTask[];
  openCount: number;
}

/**
 * 按笔记分组，保持后端顺序（笔记按最近修改在前，笔记内按行序）。
 * 关键词命中笔记标题时整篇保留；否则只保留文字命中的任务。不区分大小写。
 */
export function groupNoteTasks(tasks: NoteTask[], keyword = ""): NoteTaskGroup[] {
  const kw = keyword.trim().toLowerCase();
  const map = new Map<number, NoteTaskGroup>();
  for (const t of tasks) {
    let g = map.get(t.note_id);
    if (!g) {
      g = { noteId: t.note_id, title: t.note_title || "无标题", isDaily: t.is_daily, tasks: [], openCount: 0 };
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
  return out;
}
