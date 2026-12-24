/**
 * 手机端「阅读模式左右滑切换上一篇 / 下一篇」的顺序来源。
 *
 * 「上一篇 / 下一篇」以用户**打开这篇时所在的列表**为准：
 * - 笔记列表（某文件夹 / 未分类 / 全部，按当前排序）、搜索结果、首页最近、隐藏笔记……
 *   打开前由列表页调 setNoteSequence 登记一份顺序；
 * - 列表是分页加载的：登记时带上查询条件，滑到已加载的末尾会接着取下一页；
 * - 没登记过、或这篇不在登记的列表里（从双链、AI 引用、通知等直接打开）→ 兜底：
 *   日记按日期前后；普通笔记按「同文件夹 + 默认排序（置顶在前、最近修改在前）」。
 *
 * 只存在内存里（单个 WebView，页面刷新就重来），不落盘。
 */
import { dailyApi, noteApi } from "@/lib/api";
import type { Note, NoteQuery } from "@/types";

export interface SeqItem {
  id: number;
  title: string;
}

/** 后端 note.list 的 page_size 上限是 100 */
const PAGE_SIZE = 100;
/** 兜底扫同文件夹时最多翻几页（约 2000 篇），再多就不找了 */
const FALLBACK_MAX_PAGES = 20;

interface Sequence {
  items: SeqItem[];
  /** 还能接着翻页的查询条件（没有 = 列表已完整） */
  query?: NoteQuery;
  total?: number;
  /** 打开时要带上的 URL 参数（搜索结果带 ?q= 用来高亮命中） */
  search?: string;
}

let current: Sequence | null = null;

/** 列表页打开笔记前调用：登记这一列的顺序。query 传了就表示可以继续翻页 */
export function setNoteSequence(
  notes: { id: number; title: string }[],
  opts: { query?: NoteQuery; total?: number; search?: string } = {},
): void {
  current = {
    items: notes.map((n) => ({ id: n.id, title: n.title })),
    query: opts.query,
    total: opts.total,
    search: opts.search,
  };
}

export function clearNoteSequence(): void {
  current = null;
}

/** 某个列表里的翻页加载：把下一页接到 items 后面；没有更多返回 false */
async function loadMore(seq: Sequence): Promise<boolean> {
  if (!seq.query) return false;
  if (seq.total != null && seq.items.length >= seq.total) return false;
  // 列表页自己的分页大小可能不是 100，已加载条数不一定整除：取「覆盖第 len 条」的那一页
  // （起点 ≤ len < 终点，必然含新条目），和已有的按 id 去重后接上
  const page = Math.floor(seq.items.length / PAGE_SIZE) + 1;
  const res = await noteApi.list({ ...seq.query, page, page_size: PAGE_SIZE, with_content: false });
  const have = new Set(seq.items.map((i) => i.id));
  const fresh = (res.items ?? []).filter((n) => !have.has(n.id)).map((n) => ({ id: n.id, title: n.title }));
  seq.total = res.total ?? seq.total;
  if (fresh.length === 0) return false;
  seq.items.push(...fresh);
  return true;
}

/** 兜底顺序：日记按日期；普通笔记按同文件夹默认排序 */
async function fallbackSequence(note: Note): Promise<Sequence | null> {
  if (note.is_daily) {
    const all = await dailyApi.listAll();
    // 日期从早到晚：左滑（下一篇）= 更晚的一天，同翻日记本
    const items = [...all]
      .sort((a, b) => a.daily_date.localeCompare(b.daily_date))
      .map((d) => ({ id: d.id, title: d.title || d.daily_date }));
    return { items };
  }
  const query: NoteQuery =
    note.folder_id == null
      ? { uncategorized: true, sort_by: "default" }
      : { folder_id: note.folder_id, include_descendants: false, sort_by: "default" };
  const seq: Sequence = { items: [], query };
  for (let i = 0; i < FALLBACK_MAX_PAGES; i++) {
    if (seq.items.some((it) => it.id === note.id)) break;
    if (!(await loadMore(seq))) break;
  }
  return seq.items.some((it) => it.id === note.id) ? seq : null;
}

export interface Neighbors {
  prev: SeqItem | null;
  next: SeqItem | null;
  /** 打开邻居时要拼在路径后面的查询串（如 "?q=xxx"），没有为空串 */
  search: string;
}

/**
 * 算出这篇的上一篇 / 下一篇。当前登记的列表里没有这篇就换成兜底顺序（并替换掉登记），
 * 这样连续往下滑时一直沿用同一份顺序。
 */
export async function getNeighbors(note: Note): Promise<Neighbors> {
  let seq = current && current.items.some((i) => i.id === note.id) ? current : null;
  if (!seq) {
    seq = await fallbackSequence(note);
    if (seq) current = seq;
  }
  if (!seq) return { prev: null, next: null, search: "" };

  let idx = seq.items.findIndex((i) => i.id === note.id);
  // 在已加载部分的最后一篇：先把下一页接上，才知道有没有下一篇
  if (idx === seq.items.length - 1) {
    try {
      await loadMore(seq);
    } catch {
      /* 取不到下一页就当到底了 */
    }
    idx = seq.items.findIndex((i) => i.id === note.id);
  }
  return {
    prev: idx > 0 ? seq.items[idx - 1] : null,
    next: idx >= 0 && idx < seq.items.length - 1 ? seq.items[idx + 1] : null,
    search: seq.search ?? "",
  };
}

/** 设置项：阅读模式下左右滑切换笔记（默认开） */
export const SWIPE_NAV_KEY = "kb-mobile-swipe-note-nav";

export function isSwipeNavEnabled(): boolean {
  try {
    return localStorage.getItem(SWIPE_NAV_KEY) !== "0";
  } catch {
    return true;
  }
}

export function setSwipeNavEnabled(on: boolean): void {
  try {
    localStorage.setItem(SWIPE_NAV_KEY, on ? "1" : "0");
  } catch {
    /* 存不了就只在本次生效 */
  }
}
