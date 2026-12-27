/**
 * 待办页「笔记任务」视图：汇总所有笔记里的 Markdown 任务（`- [ ] xxx` / `- [x] xxx`）。
 *
 * - 数据不落库：每次进入 / 笔记有改动 / 窗口重新获得焦点时现扫（Rust services::note_tasks）
 * - 勾选 = 改笔记正文那一行的 `[ ]` ↔ `[x]`，保存后写回关联的外部 .md
 * - 点笔记标题跳到笔记；点任务文字跳到笔记并高亮这一句
 *
 * - 列表 / 看板两种视图（右上角切换，localStorage 记住）；看板见 NoteTasksKanban.tsx
 * - 笔记排序：按日期（默认，勾选不跳动）/ 按修改时间 / 按标题，见 lib/noteTasks.ts
 *
 * 路由：`/tasks?filter=notes`，入口在待办侧栏「属性 → 笔记任务」。
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { App as AntdApp, Button, Checkbox, Empty, Input, Segmented, Select, Spin, theme as antdTheme } from "antd";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { CalendarDays, Columns3, FileText, List, RefreshCw, Search } from "lucide-react";

import { noteTaskApi } from "@/lib/api";
import {
  groupNoteTasks,
  loadNoteTaskSort,
  NOTE_TASK_SORT_OPTIONS,
  saveNoteTaskSort,
  type NoteTaskSort,
} from "@/lib/noteTasks";
import type { NoteTask } from "@/types";
import { NoteTasksKanban, loadNoteKanbanMode, type NoteKanbanMode } from "./NoteTasksKanban";

type Scope = "todo" | "all";
type NoteView = "list" | "kanban";

const VIEW_STORAGE_KEY = "tasks.noteTasksView";

export function NoteTasksView() {
  const navigate = useNavigate();
  const { message } = AntdApp.useApp();
  const { token } = antdTheme.useToken();

  const [scope, setScope] = useState<Scope>("todo");
  const [view, setView] = useState<NoteView>(() =>
    localStorage.getItem(VIEW_STORAGE_KEY) === "kanban" ? "kanban" : "list",
  );
  const [kanbanMode, setKanbanMode] = useState<NoteKanbanMode>(loadNoteKanbanMode);
  /** 看板「按状态」要有「已完成」列，所以必须连已完成的一起拉；其余情况按「未完成 / 全部」 */
  const statusBoard = view === "kanban" && kanbanMode === "status";
  const fetchAll = scope === "all" || view === "kanban";
  const [tasks, setTasks] = useState<NoteTask[]>([]);
  const [loading, setLoading] = useState(true);
  const [keyword, setKeyword] = useState("");
  const [sort, setSort] = useState<NoteTaskSort>(loadNoteTaskSort);
  /** 正在提交的任务（note_id:line），防止连点 */
  const [pending, setPending] = useState<Set<string>>(new Set());
  const seqRef = useRef(0);

  const load = useCallback(async () => {
    const seq = ++seqRef.current;
    try {
      const list = await noteTaskApi.list(fetchAll);
      if (seq === seqRef.current) setTasks(list);
    } catch (e) {
      if (seq === seqRef.current) message.error(`读取笔记任务失败：${e}`);
    } finally {
      if (seq === seqRef.current) setLoading(false);
    }
  }, [fetchAll, message]);

  useEffect(() => {
    setLoading(true);
    void load();
  }, [load]);

  useEffect(() => {
    localStorage.setItem(VIEW_STORAGE_KEY, view);
  }, [view]);

  // 笔记在编辑器 / 别的窗口保存、外部 md 被重新导入后跟着刷新；回到窗口时也刷一次
  useEffect(() => {
    let cancelled = false;
    const unlisteners: (() => void)[] = [];
    const keep = (fn: () => void) => (cancelled ? fn() : unlisteners.push(fn));
    let timer: number | undefined;
    const soon = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void load(), 400);
    };
    listen("note:updated", soon).then(keep).catch(() => {});
    getCurrentWindow()
      .onFocusChanged(({ payload }) => {
        if (payload) soon();
      })
      .then(keep)
      .catch(() => {});
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      unlisteners.forEach((fn) => fn());
    };
  }, [load]);

  // 列表视图沿用「未完成 / 全部」；看板拉的是全部，「按笔记」分列时再在组件里按 scope 过滤
  const groups = useMemo(() => groupNoteTasks(tasks, keyword, sort), [tasks, keyword, sort]);
  const listGroups = useMemo(
    () =>
      view === "list" && scope === "todo" && fetchAll
        ? groupNoteTasks(
            tasks.filter((t) => !t.checked),
            keyword,
            sort,
          )
        : groups,
    [view, scope, fetchAll, tasks, keyword, sort, groups],
  );
  const openCount = useMemo(() => tasks.filter((t) => !t.checked).length, [tasks]);

  async function toggle(t: NoteTask) {
    const key = `${t.note_id}:${t.line}`;
    if (pending.has(key)) return;
    const next = !t.checked;
    setPending((s) => new Set(s).add(key));
    // 先改界面；「未完成」范围下勾完的过一会儿再消失，给用户看到打勾的反馈
    setTasks((xs) => xs.map((x) => (x.note_id === t.note_id && x.line === t.line ? { ...x, checked: next } : x)));
    try {
      const r = await noteTaskApi.toggle(t, next);
      const wb = r.writeback;
      if (wb?.kind === "conflict") {
        message.warning("已在应用里勾选，但外部 md 文件刚被别的软件改过，没有写回。打开笔记保存一次即可处理冲突。");
      } else if (wb?.kind === "missing") {
        message.warning("已在应用里勾选，但找不到关联的外部 md 文件，没有写回。");
      }
    } catch (e) {
      message.error(String(e));
    } finally {
      setPending((s) => {
        const n = new Set(s);
        n.delete(key);
        return n;
      });
      window.setTimeout(() => void load(), scope === "todo" && !fetchAll && next ? 600 : 0);
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-2" style={{ marginBottom: 12 }}>
        <div style={{ fontSize: 18, fontWeight: 600, marginRight: 4 }}>笔记任务</div>
        <span style={{ color: token.colorTextSecondary, fontSize: 13 }}>
          {loading ? "" : `${openCount} 项未完成 · 来自 ${groups.length} 篇笔记`}
        </span>
        <span className="flex-1" />
        <Input
          allowClear
          size="small"
          prefix={<Search size={13} />}
          placeholder="搜索任务或笔记标题"
          value={keyword}
          onChange={(e) => setKeyword(e.target.value)}
          style={{ width: 200 }}
        />
        <Select<NoteTaskSort>
          size="small"
          value={sort}
          onChange={(v) => {
            setSort(v);
            saveNoteTaskSort(v);
          }}
          options={NOTE_TASK_SORT_OPTIONS}
          popupMatchSelectWidth={false}
          title="笔记排序：按日期 = 日记用日记日期、其余用创建日期，新的在前"
          style={{ width: 112 }}
        />
        {/* 看板按状态分列时两列已经分开了未完成 / 已完成，这个筛选没意义，先藏起来 */}
        {!statusBoard && (
          <Segmented<Scope>
            size="small"
            value={scope}
            onChange={setScope}
            options={[
              { label: "未完成", value: "todo" },
              { label: "全部", value: "all" },
            ]}
          />
        )}
        <Segmented<NoteView>
          size="small"
          className="kb-view-seg"
          value={view}
          onChange={setView}
          options={[
            { value: "list", title: "列表", label: <span className="kb-seg-lb"><List size={13} /><span className="kb-seg-txt">列表</span></span> },
            { value: "kanban", title: "看板", label: <span className="kb-seg-lb"><Columns3 size={13} /><span className="kb-seg-txt">看板</span></span> },
          ]}
        />
        <Button size="small" type="text" icon={<RefreshCw size={13} />} onClick={() => void load()} title="重新扫描笔记" />
      </div>
      <div style={{ color: token.colorTextTertiary, fontSize: 12, marginBottom: 10 }}>
        自动收集所有笔记里以 <code>- [ ]</code> 开头的行；在这里勾选会同步改动原笔记（关联了外部 md 的也会写回文件）。
        {statusBoard && "看板里把卡片拖到另一列，等同于勾选 / 取消勾选。"}
      </div>

      <div className={`min-h-0 flex-1 pr-1 ${view === "kanban" ? "flex flex-col overflow-hidden" : "overflow-auto"}`}>
        {loading ? (
          <div className="flex justify-center py-12">
            <Spin />
          </div>
        ) : (view === "kanban" ? groups : listGroups).length === 0 ? (
          <Empty
            style={{ marginTop: 48 }}
            description={
              keyword
                ? "没有匹配的任务"
                : scope === "todo" && view === "list"
                  ? "笔记里没有未完成的任务。在任意笔记里写一行「- [ ] 要做的事」，这里就会出现"
                  : "笔记里还没有任务"
            }
          />
        ) : view === "kanban" ? (
          <NoteTasksKanban
            groups={groups}
            mode={kanbanMode}
            onModeChange={setKanbanMode}
            onlyOpen={scope === "todo"}
            pending={pending}
            onToggle={(t) => void toggle(t)}
            onOpenNote={(id) => navigate(`/notes/${id}`)}
            onOpenTask={(t) => navigate(`/notes/${t.note_id}?q=${encodeURIComponent(t.text)}`)}
          />
        ) : (
          listGroups.map((g) => (
            <section
              key={g.noteId}
              style={{
                border: `1px solid ${token.colorBorderSecondary}`,
                borderRadius: 8,
                padding: "8px 12px 6px",
                marginBottom: 10,
                background: token.colorBgContainer,
              }}
            >
              <button
                type="button"
                onClick={() => navigate(`/notes/${g.noteId}`)}
                title="打开这篇笔记"
                className="flex items-center gap-1.5"
                style={{
                  border: 0,
                  background: "transparent",
                  padding: "2px 0 6px",
                  cursor: "pointer",
                  color: token.colorText,
                  fontWeight: 600,
                  fontSize: 13,
                  maxWidth: "100%",
                }}
              >
                {g.isDaily ? (
                  <CalendarDays size={14} style={{ color: token.colorTextTertiary, flex: "none" }} />
                ) : (
                  <FileText size={14} style={{ color: token.colorTextTertiary, flex: "none" }} />
                )}
                <span className="truncate">{g.title}</span>
                <span style={{ color: token.colorTextTertiary, fontWeight: 400, fontSize: 12, flex: "none" }}>
                  {g.openCount}/{g.tasks.length}
                </span>
              </button>
              {g.tasks.map((t) => (
                <div
                  key={`${t.note_id}:${t.line}`}
                  className="flex items-start gap-2"
                  style={{ padding: "3px 0", paddingLeft: Math.min(t.depth, 6) * 20 }}
                >
                  <Checkbox
                    checked={t.checked}
                    disabled={pending.has(`${t.note_id}:${t.line}`)}
                    onChange={() => void toggle(t)}
                    aria-label={`${t.checked ? "取消完成" : "完成"}：${t.text}`}
                    style={{ marginTop: 2 }}
                  />
                  <span
                    role="link"
                    tabIndex={0}
                    title="在笔记里查看"
                    onClick={() => navigate(`/notes/${t.note_id}?q=${encodeURIComponent(t.text)}`)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") navigate(`/notes/${t.note_id}?q=${encodeURIComponent(t.text)}`);
                    }}
                    style={{
                      cursor: "pointer",
                      lineHeight: 1.6,
                      wordBreak: "break-word",
                      color: t.checked ? token.colorTextTertiary : token.colorText,
                      textDecoration: t.checked ? "line-through" : undefined,
                    }}
                  >
                    {t.text}
                  </span>
                </div>
              ))}
            </section>
          ))
        )}
      </div>
    </div>
  );
}
