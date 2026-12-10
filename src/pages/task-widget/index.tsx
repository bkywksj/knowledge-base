/**
 * 待办桌面便签页面：由 Rust services::task_widget 建的 `task-widget-{id}` 无边框小窗加载。
 *
 * 一张便签 = 一个筛选条件（今天 / 重要 / 全部未完成 / 某分类），能做的事刻意保持轻量：
 * 勾选完成、回车添加、点「详情 ›」去主窗口改。描述 / 附件 / 循环规则都不在这里编辑。
 *
 * 数据刷新：每个 webview 的 store 各是各的，靠事件跟上别处的改动——
 *   - `tasks:changed`：Rust 侧所有待办写操作成功后广播（commands/tasks.rs notify_changed）
 *   - 获得焦点时、每分钟各重拉一次：兜住多端同步拉取 / MCP 直接写库这些不发事件的写入，
 *     以及「逾期 / 今天」随时间推移的变化
 *
 * 窗口：Rust 先 visible(false) 建窗，这里首帧画完再 show（同 quick-add，避免白屏闪一下）；
 * 标题栏按下即拖动（不用 data-tauri-drag-region：那个双击会最大化）；位置大小防抖回写。
 */
import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { useParams } from "react-router-dom";
import { App as AntdApp, Checkbox, Input, Select, Spin } from "antd";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { emit, listen } from "@tauri-apps/api/event";
import dayjs from "dayjs";
import { Check, ChevronRight, MoreHorizontal, Plus, Repeat, Star, X } from "lucide-react";

import { taskApi, taskCategoryApi, taskWidgetApi, windowApi } from "@/lib/api";
import {
  WIDGET_COLOR_OPTIONS,
  WIDGET_LAYER_OPTIONS,
  WIDGET_PALETTES,
  WIDGET_VIEW_LABELS,
  dueInfo,
  mainWindowPath,
  quickAddInput,
  widgetTitle,
  type WidgetPalette,
} from "@/lib/taskWidget";
import type { Task, TaskCategory, TaskWidget, TaskWidgetPatch, TaskWidgetView } from "@/types";

const HEADER_H = 36;
/** 每分钟兜底重拉一次（同步拉取 / 跨 0 点 / 逾期状态变化） */
const POLL_MS = 60_000;

async function loadWidgetTasks(w: TaskWidget): Promise<{ active: Task[]; done: Task[] }> {
  const today = dayjs().format("YYYY-MM-DD");
  if (w.view === "today") {
    // day + include_overdue：今天到期 / 今天完成的 + 之前逾期没做完的（不含已放弃）
    const all = await taskApi.list({ day: today, include_overdue: true });
    return { active: all.filter((t) => t.status === 0), done: all.filter((t) => t.status === 1) };
  }
  const category = w.view === "category" && w.categoryId != null ? { category_id: w.categoryId } : {};
  // 「今天完成的」单独查：status=1 全量会把历史上几千条已完成的都拉回来
  const [active, dayList] = await Promise.all([
    taskApi.list({ status: 0, ...category }),
    taskApi.list({ day: today, ...category }),
  ]);
  const keep = (t: Task) => w.view !== "important" || t.important;
  return {
    active: active.filter(keep),
    done: dayList.filter((t) => t.status === 1 && keep(t)),
  };
}

export default function TaskWidgetPage() {
  const { id: idParam } = useParams();
  const id = Number(idParam);
  const { message } = AntdApp.useApp();

  const [widget, setWidget] = useState<TaskWidget | null>(null);
  const [categories, setCategories] = useState<TaskCategory[]>([]);
  const [active, setActive] = useState<Task[]>([]);
  const [done, setDone] = useState<Task[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [doneOpen, setDoneOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [draft, setDraft] = useState("");
  const [adding, setAdding] = useState(false);
  const [inputFocused, setInputFocused] = useState(false);
  // 正在提交勾选的任务：防止连点两下把状态翻回去
  const [pending, setPending] = useState<Set<number>>(new Set());

  const widgetRef = useRef<TaskWidget | null>(null);
  widgetRef.current = widget;

  const reload = useCallback(async () => {
    const w = widgetRef.current;
    if (!w) return;
    try {
      const r = await loadWidgetTasks(w);
      setActive(r.active);
      setDone(r.done);
      setLoadError(null);
    } catch (e) {
      setLoadError(String(e));
    } finally {
      setLoaded(true);
    }
  }, []);

  // 首次：读配置 + 分类
  useEffect(() => {
    if (!Number.isFinite(id)) return;
    Promise.all([taskWidgetApi.get(id), taskCategoryApi.list()])
      .then(([w, cats]) => {
        setWidget(w);
        setCategories(cats);
      })
      .catch((e) => {
        setLoadError(String(e));
        setLoaded(true);
      });
  }, [id]);

  // 配置（视图）变了就重拉
  useEffect(() => {
    if (widget) void reload();
  }, [widget?.view, widget?.categoryId, reload]); // eslint-disable-line react-hooks/exhaustive-deps

  // 首帧画完再显示窗口（Rust 侧 visible:false 建窗）
  useEffect(() => {
    if (!loaded) return;
    let raf2 = 0;
    const raf1 = requestAnimationFrame(() => {
      raf2 = requestAnimationFrame(() => {
        void getCurrentWindow().show();
      });
    });
    return () => {
      cancelAnimationFrame(raf1);
      cancelAnimationFrame(raf2);
    };
  }, [loaded]);

  // 刷新来源：待办变更事件（防抖）/ 获得焦点 / 定时
  useEffect(() => {
    const win = getCurrentWindow();
    let cancelled = false;
    const unlisteners: (() => void)[] = [];
    const keep = (fn: () => void) => (cancelled ? fn() : unlisteners.push(fn));
    let timer: number | undefined;
    const soon = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void reload(), 300);
    };
    listen("tasks:changed", soon).then(keep);
    // 分类在主窗口改名 / 删除后，标题跟着变
    win
      .onFocusChanged(({ payload: focused }) => {
        if (!focused) return;
        soon();
        void taskCategoryApi.list().then(setCategories).catch(() => {});
      })
      .then(keep);
    const poll = window.setInterval(() => void reload(), POLL_MS);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      window.clearInterval(poll);
      unlisteners.forEach((fn) => fn());
    };
  }, [reload]);

  // 拖动 / 改大小后防抖回写位置（逻辑像素）
  useEffect(() => {
    if (!Number.isFinite(id)) return;
    const win = getCurrentWindow();
    let cancelled = false;
    const unlisteners: (() => void)[] = [];
    const keep = (fn: () => void) => (cancelled ? fn() : unlisteners.push(fn));
    let timer: number | undefined;
    const save = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(async () => {
        try {
          const sf = await win.scaleFactor();
          const pos = (await win.outerPosition()).toLogical(sf);
          const size = (await win.innerSize()).toLogical(sf);
          await taskWidgetApi.saveBounds(id, pos.x, pos.y, size.width, size.height);
        } catch (e) {
          console.warn("[task-widget] 保存位置失败", e);
        }
      }, 600);
    };
    win.onMoved(save).then(keep);
    win.onResized(save).then(keep);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      unlisteners.forEach((fn) => fn());
    };
  }, [id]);

  // 贴边隐藏：正在输入 / 开着设置时让 Rust 先别收起（鼠标移开去拿水杯，打了一半的字还在）
  const dockBusy = inputFocused || menuOpen;
  useEffect(() => {
    if (!Number.isFinite(id)) return;
    taskWidgetApi.setDockBusy(id, dockBusy).catch(() => {});
  }, [id, dockBusy]);

  const palette: WidgetPalette = WIDGET_PALETTES[widget?.color ?? "yellow"];
  const category = categories.find((c) => c.id === widget?.categoryId) ?? null;
  const title = widget ? widgetTitle(widget.view, category?.name) : "待办便签";

  async function patch(p: TaskWidgetPatch) {
    if (!widget) return;
    try {
      setWidget(await taskWidgetApi.update(widget.id, p));
    } catch (e) {
      message.error(String(e));
    }
  }

  async function toggle(t: Task) {
    if (pending.has(t.id)) return;
    setPending((s) => new Set(s).add(t.id));
    // 先在界面上挪过去，等库里改完再以重拉结果为准
    if (t.status === 0) {
      setActive((xs) => xs.filter((x) => x.id !== t.id));
      setDone((xs) => [{ ...t, status: 1 }, ...xs]);
    } else {
      setDone((xs) => xs.filter((x) => x.id !== t.id));
      setActive((xs) => [{ ...t, status: 0 }, ...xs]);
    }
    try {
      // 循环任务「完成本次」：推进到下一次，而不是把整条循环标完成
      if (t.status === 0 && t.repeat_kind !== "none") await taskApi.completeOccurrence(t.id);
      else await taskApi.toggleStatus(t.id);
    } catch (e) {
      message.error(`操作失败：${e}`);
    } finally {
      setPending((s) => {
        const n = new Set(s);
        n.delete(t.id);
        return n;
      });
      void reload();
    }
  }

  async function add() {
    const text = draft.trim();
    if (!text || !widget || adding) return;
    setAdding(true);
    try {
      await taskApi.create(quickAddInput(widget, text, dayjs().format("YYYY-MM-DD")));
      setDraft("");
      void reload();
    } catch (e) {
      message.error(`添加失败：${e}`);
    } finally {
      setAdding(false);
    }
  }

  /** 唤起主窗口并跳到待办页某处（详情 / 整个列表） */
  async function openInMain(path: string) {
    try {
      await windowApi.showMain();
      await emit("task-widget:navigate", path);
    } catch (e) {
      message.error(String(e));
    }
  }

  function onHeaderMouseDown(e: MouseEvent) {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest("button,input,a")) return;
    void getCurrentWindow().startDragging();
  }

  const doneShown = widget?.showDone ? done : [];
  const empty = loaded && !loadError && active.length === 0;

  const headerBtn = {
    width: 28,
    height: 28,
    border: 0,
    borderRadius: 4,
    background: "transparent",
    color: palette.text,
    cursor: "pointer",
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
  } as const;

  return (
    <div
      className="kb-task-widget flex h-screen w-screen flex-col overflow-hidden"
      style={{
        background: palette.bg,
        color: palette.text,
        border: `1px solid ${palette.border}`,
        boxSizing: "border-box",
        fontSize: 13,
        userSelect: "none",
        // 供下面 <style> 里的占位文字颜色用（行内 style 写不了 ::placeholder）
        ["--kbw-sub" as string]: palette.sub,
      }}
    >
      {/* 全局样式把 svg 设成块级，行内小图标会独占一行；输入框去掉主题给的白底，和纸面融在一起 */}
      <style>{`
        .kb-task-widget .kbw-inline-icon { display: inline-block; vertical-align: -1px; }
        .kb-task-widget .kbw-add, .kb-task-widget .kbw-add:hover, .kb-task-widget .kbw-add:focus {
          background: transparent !important; box-shadow: none !important;
        }
        .kb-task-widget .kbw-add::placeholder { color: var(--kbw-sub); opacity: 0.8; }
      `}</style>
      {/* 标题栏：按下即拖动窗口 */}
      <header
        onMouseDown={onHeaderMouseDown}
        className="flex shrink-0 items-center gap-1.5"
        style={{ height: HEADER_H, background: palette.head, padding: "0 4px 0 12px", cursor: "move" }}
      >
        {widget?.view === "category" && category && (
          <span aria-hidden style={{ width: 8, height: 8, borderRadius: 4, background: category.color }} />
        )}
        {widget?.view === "important" && <Star size={13} aria-hidden style={{ color: palette.sub }} />}
        <strong className="truncate" style={{ fontSize: 14 }}>
          {title}
        </strong>
        <span style={{ fontSize: 12, color: palette.sub, whiteSpace: "nowrap" }}>
          {loaded && !loadError ? `${active.length} 项未完成` : ""}
        </span>
        <span className="flex-1" />
        <button
          type="button"
          aria-label="便签设置"
          aria-expanded={menuOpen}
          title="便签设置"
          onClick={() => setMenuOpen((v) => !v)}
          style={{ ...headerBtn, background: menuOpen ? palette.hover : "transparent" }}
        >
          <MoreHorizontal size={16} />
        </button>
        <button
          type="button"
          aria-label="关闭便签"
          title="关闭便签（不会删除任何待办）"
          onClick={() => void taskWidgetApi.close(id)}
          style={headerBtn}
        >
          <X size={15} />
        </button>
      </header>

      <div className="relative min-h-0 flex-1">
        {/* 列表 */}
        <div className="h-full overflow-y-auto" style={{ padding: "4px 6px" }}>
          {!loaded && (
            <div className="flex h-full items-center justify-center">
              <Spin size="small" />
            </div>
          )}
          {loadError && (
            <div style={{ padding: 16, color: palette.overdue, fontSize: 12, userSelect: "text" }}>
              加载失败：{loadError}
            </div>
          )}
          {empty && (
            <div style={{ padding: "24px 12px", textAlign: "center", color: palette.sub, lineHeight: 1.7 }}>
              {widget?.view === "today" ? "今天的待办都完成了" : "这里还没有待办"}
              <br />在下面输入框添加一条
            </div>
          )}
          {active.map((t) => (
            <TaskRow key={t.id} task={t} palette={palette} onToggle={toggle} onOpen={openInMain} />
          ))}
          {doneShown.length > 0 && (
            <>
              <button
                type="button"
                onClick={() => setDoneOpen((v) => !v)}
                aria-expanded={doneOpen}
                className="flex items-center gap-1"
                style={{
                  border: 0,
                  background: "transparent",
                  color: palette.sub,
                  fontSize: 12,
                  padding: "8px 6px 4px",
                  cursor: "pointer",
                }}
              >
                <ChevronRight size={12} style={{ transform: doneOpen ? "rotate(90deg)" : undefined }} />
                今天已完成 {doneShown.length}
              </button>
              {doneOpen &&
                doneShown.map((t) => (
                  <TaskRow key={t.id} task={t} palette={palette} onToggle={toggle} onOpen={openInMain} />
                ))}
            </>
          )}
        </div>

        {/* 设置面板：盖在列表上（不用下拉菜单——便签窗口很小，下拉 / 二级菜单会被窗口边界裁掉） */}
        {menuOpen && widget && (
          <SettingsPanel
            widget={widget}
            categories={categories}
            onPatch={patch}
            onOpenMain={() => void openInMain(mainWindowPath(widget))}
            onClose={() => setMenuOpen(false)}
          />
        )}
      </div>

      {/* 快速添加 */}
      <div
        className="flex shrink-0 items-center gap-1.5"
        style={{ borderTop: `1px solid ${palette.border}`, padding: "4px 10px" }}
      >
        <Plus size={15} aria-hidden style={{ color: palette.sub, flex: "none" }} />
        <Input
          aria-label="添加待办"
          variant="borderless"
          value={draft}
          disabled={!widget}
          onChange={(e) => setDraft(e.target.value)}
          onFocus={() => setInputFocused(true)}
          onBlur={() => setInputFocused(false)}
          onPressEnter={(e) => {
            if (!e.nativeEvent.isComposing) void add();
          }}
          placeholder={
            widget?.view === "today"
              ? "添加待办，回车保存（今天到期）"
              : widget?.view === "important"
                ? "添加待办，回车保存（标为重要）"
                : "添加待办，回车保存"
          }
          className="kbw-add"
          style={{ padding: "4px 0", color: palette.text, fontSize: 13 }}
        />
        {adding && <Spin size="small" />}
      </div>
    </div>
  );
}

function TaskRow({
  task,
  palette,
  onToggle,
  onOpen,
}: {
  task: Task;
  palette: WidgetPalette;
  onToggle: (t: Task) => void;
  onOpen: (path: string) => void;
}) {
  const [hover, setHover] = useState(false);
  const isDone = task.status === 1;
  const due = isDone ? null : dueInfo(task.due_date);
  const dueColor = due?.tone === "overdue" ? palette.overdue : due?.tone === "today" ? palette.today : palette.sub;
  const meta: string[] = [];
  if (task.subtask_total > 0) meta.push(`子任务 ${task.subtask_done}/${task.subtask_total}`);

  return (
    <div
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
      className="flex items-start gap-2"
      style={{ padding: "6px 6px", borderRadius: 4, background: hover ? palette.hover : "transparent" }}
    >
      <Checkbox
        checked={isDone}
        onChange={() => onToggle(task)}
        aria-label={`${isDone ? "取消完成" : "完成"}：${task.title}`}
        style={{ marginTop: 1 }}
      />
      <div className="min-w-0 flex-1">
        <div
          style={{
            lineHeight: 1.45,
            wordBreak: "break-word",
            color: isDone ? palette.sub : palette.text,
            textDecoration: isDone ? "line-through" : undefined,
          }}
        >
          {task.important && !isDone && (
            <Star size={11} aria-label="重要" className="kbw-inline-icon" style={{ color: palette.today, marginRight: 4 }} />
          )}
          {task.title}
        </div>
        {(due || meta.length > 0 || task.repeat_kind !== "none") && !isDone && (
          <div className="flex flex-wrap items-center gap-x-2" style={{ fontSize: 12, marginTop: 1 }}>
            {due && (
              <span style={{ color: dueColor, fontWeight: due.tone === "overdue" ? 600 : undefined }}>
                {due.label}
              </span>
            )}
            {task.repeat_kind !== "none" && (
              <span style={{ color: palette.sub, whiteSpace: "nowrap" }} title="循环任务">
                <Repeat size={11} className="kbw-inline-icon" /> 循环
              </span>
            )}
            {meta.map((m) => (
              <span key={m} style={{ color: palette.sub }}>
                {m}
              </span>
            ))}
          </div>
        )}
      </div>
      {task.priority === 0 && !isDone && (
        <span aria-label="紧急" title="紧急" style={{ width: 6, height: 6, borderRadius: 3, marginTop: 7, flex: "none", background: palette.overdue }} />
      )}
      <button
        type="button"
        onClick={() => onOpen(`/tasks?taskId=${task.id}`)}
        title="在主窗口打开详情"
        aria-label={`在主窗口打开详情：${task.title}`}
        style={{
          border: 0,
          background: "transparent",
          color: palette.sub,
          fontSize: 12,
          padding: "1px 2px",
          cursor: "pointer",
          whiteSpace: "nowrap",
          // 平时藏起来，悬停或键盘聚焦时出现
          opacity: hover ? 1 : 0,
        }}
        onFocus={() => setHover(true)}
        onBlur={() => setHover(false)}
      >
        详情 ›
      </button>
    </div>
  );
}

function SettingsPanel({
  widget,
  categories,
  onPatch,
  onOpenMain,
  onClose,
}: {
  widget: TaskWidget;
  categories: TaskCategory[];
  onPatch: (p: TaskWidgetPatch) => Promise<void>;
  onOpenMain: () => void;
  onClose: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const views = useMemo(
    () => Object.entries(WIDGET_VIEW_LABELS) as [Exclude<TaskWidgetView, "category">, string][],
    [],
  );

  const chip = (on: boolean) =>
    ({
      height: 28,
      padding: "0 10px",
      border: `1px solid ${on ? "#6c5ce7" : "#dcd9e8"}`,
      background: on ? "#f1effc" : "#fff",
      color: on ? "#4a3fb5" : "#2b2a33",
      fontWeight: on ? 600 : 400,
      borderRadius: 4,
      cursor: "pointer",
      fontSize: 12,
    }) as const;
  const label = { fontSize: 12, color: "#5b5870", margin: "8px 0 5px" } as const;

  return (
    <div
      ref={panelRef}
      role="dialog"
      aria-label="便签设置"
      className="absolute inset-0 overflow-y-auto"
      style={{ background: "#fff", color: "#2b2a33", padding: "6px 12px 12px", zIndex: 10 }}
      onKeyDown={(e) => {
        if (e.key === "Escape") onClose();
      }}
    >
      {/* 「完成」放顶上：便签默认只有 380 高，放底下会被裁掉要滚动才找得到 */}
      <div className="flex items-center justify-between">
        <div style={{ ...label, margin: 0 }}>显示哪些待办</div>
        <button type="button" onClick={onClose} style={{ ...chip(true), height: 26 }}>
          完成
        </button>
      </div>
      <div style={{ height: 6 }} />
      <div className="flex flex-wrap gap-1.5">
        {views.map(([v, text]) => (
          <button key={v} type="button" style={chip(widget.view === v)} onClick={() => void onPatch({ view: v })}>
            {text}
          </button>
        ))}
      </div>
      <Select
        size="small"
        placeholder="按分类显示…"
        value={widget.view === "category" ? (widget.categoryId ?? undefined) : undefined}
        onChange={(v: number) => void onPatch({ view: "category", categoryId: v })}
        options={categories.map((c) => ({ value: c.id, label: c.name }))}
        notFoundContent="还没有分类"
        style={{ width: "100%", marginTop: 6 }}
        listHeight={160}
        getPopupContainer={() => panelRef.current ?? document.body}
      />

      <div style={label}>颜色</div>
      <div className="flex gap-2">
        {WIDGET_COLOR_OPTIONS.map((c) => (
          <button
            key={c.value}
            type="button"
            aria-label={c.label}
            aria-pressed={widget.color === c.value}
            title={c.label}
            onClick={() => void onPatch({ color: c.value })}
            style={{
              width: 22,
              height: 22,
              borderRadius: 11,
              cursor: "pointer",
              background: WIDGET_PALETTES[c.value].head,
              border: `1px solid ${WIDGET_PALETTES[c.value].border}`,
              outline: widget.color === c.value ? "2px solid #6c5ce7" : "none",
              outlineOffset: 2,
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              color: WIDGET_PALETTES[c.value].text,
            }}
          >
            {widget.color === c.value && <Check size={12} />}
          </button>
        ))}
      </div>

      <div style={label}>层级</div>
      <div className="flex flex-wrap gap-1.5">
        {WIDGET_LAYER_OPTIONS.map((l) => (
          <button
            key={l.value}
            type="button"
            title={l.hint}
            style={chip(widget.layer === l.value)}
            onClick={() => void onPatch({ layer: l.value })}
          >
            {l.label}
          </button>
        ))}
      </div>

      <Checkbox
        checked={widget.showDone}
        onChange={(e) => void onPatch({ showDone: e.target.checked })}
        style={{ marginTop: 12, fontSize: 12 }}
      >
        显示今天已完成的
      </Checkbox>
      <Checkbox
        checked={widget.edgeHide}
        disabled={widget.layer !== "top"}
        onChange={(e) => void onPatch({ edgeHide: e.target.checked })}
        style={{ marginTop: 6, marginInlineStart: 0, fontSize: 12, display: "flex" }}
      >
        拖到屏幕边缘时自动隐藏
      </Checkbox>
      <div style={{ fontSize: 11, color: "#6b6878", marginTop: 2, paddingLeft: 24, lineHeight: 1.5 }}>
        {widget.layer === "top"
          ? "拖到左 / 右 / 上边缘松手，鼠标移开就缩进去，碰到边缘再滑出来"
          : "仅在层级为「置顶」时生效"}
      </div>

      <button
        type="button"
        onClick={onOpenMain}
        style={{ ...chip(false), display: "block", width: "100%", textAlign: "left", marginTop: 10 }}
      >
        在主窗口打开这个列表
      </button>
      <div style={{ fontSize: 11, color: "#6b6878", marginTop: 8, lineHeight: 1.6 }}>
        位置和大小只存在这台电脑；托盘菜单可以一次显示 / 收起全部便签。
      </div>
    </div>
  );
}
