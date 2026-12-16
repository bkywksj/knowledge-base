/**
 * 「笔记任务」的看板视图（NoteTasksView 里切「看板」时显示）。
 *
 * 外观沿用待办 KanbanView 的列样式（语义色 + kb-surface-tint），但数据是笔记里的 Markdown 任务，
 * 只有「勾 / 没勾」两种状态，所以单独成组件，不去改 KanbanView（它绑的是 Task 类型）。
 *
 * 两种分列（顶部 Segmented 切换，localStorage 记住）：
 * - `status`（默认）：未完成 / 已完成 两列。卡片拖到另一列 = 勾选 / 取消勾选，
 *   走和列表里点复选框完全相同的逻辑：改原笔记那一行的 `[ ]` ↔ `[x]`，关联外部 md 的也写回文件。
 * - `note`：每篇笔记一列，横向滚动；只看不拖（跨笔记移动任务要改两篇正文，风险大，不做）。
 */
import { useEffect, useState } from "react";
import { Checkbox, Segmented, theme as antdTheme } from "antd";
import { CalendarDays, FileText } from "lucide-react";

import type { NoteTaskGroup } from "@/lib/noteTasks";
import type { NoteTask } from "@/types";

export type NoteKanbanMode = "status" | "note";

const MODE_STORAGE_KEY = "tasks.noteKanbanMode";

export function loadNoteKanbanMode(): NoteKanbanMode {
  return localStorage.getItem(MODE_STORAGE_KEY) === "note" ? "note" : "status";
}

interface Props {
  /** 已按关键词过滤、按笔记分组的任务（含已完成） */
  groups: NoteTaskGroup[];
  mode: NoteKanbanMode;
  onModeChange: (m: NoteKanbanMode) => void;
  /** 「按笔记」分列时是否只看未完成 */
  onlyOpen: boolean;
  pending: Set<string>;
  onToggle: (t: NoteTask) => void;
  onOpenNote: (noteId: number) => void;
  onOpenTask: (t: NoteTask) => void;
}

const keyOf = (t: NoteTask) => `${t.note_id}:${t.line}`;

export function NoteTasksKanban({
  groups,
  mode,
  onModeChange,
  onlyOpen,
  pending,
  onToggle,
  onOpenNote,
  onOpenTask,
}: Props) {
  const { token } = antdTheme.useToken();
  const [draggingKey, setDraggingKey] = useState<string | null>(null);
  const [hoverCol, setHoverCol] = useState<string | null>(null);

  useEffect(() => {
    localStorage.setItem(MODE_STORAGE_KEY, mode);
  }, [mode]);

  const modeSwitcher = (
    <div className="flex justify-end mb-2">
      <Segmented<NoteKanbanMode>
        size="small"
        value={mode}
        onChange={onModeChange}
        options={[
          { label: "按状态", value: "status" },
          { label: "按笔记", value: "note" },
        ]}
      />
    </div>
  );

  function renderCard(t: NoteTask, opts: { draggable: boolean; showNote: boolean }) {
    const k = keyOf(t);
    return (
      <div
        key={k}
        draggable={opts.draggable && !pending.has(k)}
        onDragStart={(e) => {
          e.dataTransfer.setData("text/plain", k);
          e.dataTransfer.effectAllowed = "move";
          setDraggingKey(k);
        }}
        onDragEnd={() => setDraggingKey(null)}
        className="rounded-md border"
        style={{
          background: token.colorBgContainer,
          borderColor: token.colorBorderSecondary,
          padding: "6px 8px",
          opacity: draggingKey === k ? 0.4 : 1,
          transition: "opacity .12s",
          cursor: opts.draggable ? "grab" : undefined,
        }}
      >
        <div className="flex items-start gap-2">
          <Checkbox
            checked={t.checked}
            disabled={pending.has(k)}
            onChange={() => onToggle(t)}
            aria-label={`${t.checked ? "取消完成" : "完成"}：${t.text}`}
            style={{ marginTop: 2 }}
          />
          <span
            role="link"
            tabIndex={0}
            title="在笔记里查看"
            onClick={() => onOpenTask(t)}
            onKeyDown={(e) => {
              if (e.key === "Enter") onOpenTask(t);
            }}
            style={{
              flex: 1,
              minWidth: 0,
              cursor: "pointer",
              fontSize: 13,
              lineHeight: 1.6,
              wordBreak: "break-word",
              color: t.checked ? token.colorTextTertiary : token.colorText,
              textDecoration: t.checked ? "line-through" : undefined,
              paddingLeft: Math.min(t.depth, 4) * 10,
            }}
          >
            {t.text}
          </span>
        </div>
        {opts.showNote && (
          <button
            type="button"
            onClick={() => onOpenNote(t.note_id)}
            title="打开这篇笔记"
            className="flex items-center gap-1"
            style={{
              border: 0,
              background: "transparent",
              padding: "2px 0 0 24px",
              cursor: "pointer",
              color: token.colorTextTertiary,
              fontSize: 11,
              maxWidth: "100%",
            }}
          >
            {t.is_daily ? <CalendarDays size={11} style={{ flex: "none" }} /> : <FileText size={11} style={{ flex: "none" }} />}
            <span className="truncate">{t.note_title || "无标题"}</span>
          </button>
        )}
      </div>
    );
  }

  const emptyHint = (text: string) => (
    <div
      className="flex items-center justify-center py-6 text-[11px] rounded border border-dashed"
      style={{ borderColor: token.colorBorderSecondary, color: token.colorTextTertiary }}
    >
      {text}
    </div>
  );

  const countBadge = (n: number) => (
    <span
      className="text-[10px] px-1.5 py-0.5 rounded"
      style={{ background: token.colorBgContainer, color: token.colorTextSecondary }}
    >
      {n}
    </span>
  );

  if (mode === "status") {
    const all = groups.flatMap((g) => g.tasks);
    const cols = [
      {
        key: "open",
        done: false,
        title: "未完成",
        bg: token.colorFillSecondary,
        border: token.colorBorderSecondary,
        color: token.colorTextSecondary,
        tasks: all.filter((t) => !t.checked),
      },
      {
        key: "done",
        done: true,
        title: "已完成",
        bg: token.colorSuccessBg,
        border: token.colorSuccessBorder,
        color: token.colorSuccess,
        tasks: all.filter((t) => t.checked),
      },
    ];

    const handleDrop = (e: React.DragEvent, toDone: boolean) => {
      e.preventDefault();
      setHoverCol(null);
      setDraggingKey(null);
      const k = e.dataTransfer.getData("text/plain");
      const t = all.find((x) => keyOf(x) === k);
      if (!t || t.checked === toDone) return;
      onToggle(t);
    };

    return (
      <div className="flex min-h-0 flex-1 flex-col">
        {modeSwitcher}
        <div className="grid min-h-0 flex-1 grid-cols-2 gap-3">
          {cols.map((col) => {
            const isHover = hoverCol === col.key;
            return (
              <div
                key={col.key}
                className="rounded-lg border flex min-h-0 flex-col kb-surface-tint"
                style={{
                  background: col.bg,
                  ["--kb-tint" as string]: col.bg,
                  borderColor: isHover ? col.color : col.border,
                  borderWidth: isHover ? 1.5 : 1,
                  minHeight: 300,
                }}
                onDragOver={(e) => {
                  e.preventDefault();
                  e.dataTransfer.dropEffect = "move";
                  setHoverCol(col.key);
                }}
                onDragLeave={(e) => {
                  // 在卡片之间移动也会触发 dragleave，只有真正离开列时才清掉高亮（否则边框会闪）
                  if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setHoverCol(null);
                }}
                onDrop={(e) => handleDrop(e, col.done)}
              >
                <div
                  className="flex items-center gap-1.5 px-3 py-2 text-xs font-semibold"
                  style={{ borderBottom: `1px solid ${col.border}` }}
                >
                  <span className="inline-block rounded-full" style={{ width: 6, height: 6, background: col.color }} />
                  <span style={{ color: col.color }}>{col.title}</span>
                  {countBadge(col.tasks.length)}
                </div>
                <div className="p-2 flex flex-col gap-2 overflow-y-auto flex-1">
                  {col.tasks.length === 0
                    ? emptyHint(
                        isHover
                          ? `松开鼠标移入「${col.title}」，会同步改原笔记`
                          : col.done
                            ? "把任务拖到这里即勾选完成"
                            : "没有未完成的任务",
                      )
                    : col.tasks.map((t) => renderCard(t, { draggable: true, showNote: true }))}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    );
  }

  // 按笔记分列：每篇笔记一列，横向滚动
  const noteCols = groups
    .map((g) => ({ ...g, shown: onlyOpen ? g.tasks.filter((t) => !t.checked) : g.tasks }))
    .filter((g) => g.shown.length > 0);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {modeSwitcher}
      {noteCols.length === 0 ? (
        emptyHint("没有未完成的任务")
      ) : (
        <div className="flex min-h-0 flex-1 gap-3 overflow-x-auto pb-2">
          {noteCols.map((g) => (
            <div
              key={g.noteId}
              className="rounded-lg border flex min-h-0 flex-col kb-surface-tint"
              style={{
                width: 280,
                flex: "none",
                background: token.colorFillSecondary,
                ["--kb-tint" as string]: token.colorFillSecondary,
                borderColor: token.colorBorderSecondary,
                minHeight: 300,
              }}
            >
              <button
                type="button"
                onClick={() => onOpenNote(g.noteId)}
                title="打开这篇笔记"
                className="flex items-center gap-1.5 px-3 py-2 text-xs font-semibold"
                style={{
                  border: 0,
                  borderBottom: `1px solid ${token.colorBorderSecondary}`,
                  background: "transparent",
                  cursor: "pointer",
                  color: token.colorText,
                  textAlign: "left",
                }}
              >
                {g.isDaily ? (
                  <CalendarDays size={13} style={{ color: token.colorTextTertiary, flex: "none" }} />
                ) : (
                  <FileText size={13} style={{ color: token.colorTextTertiary, flex: "none" }} />
                )}
                <span className="truncate">{g.title}</span>
                <span style={{ color: token.colorTextTertiary, fontWeight: 400, flex: "none" }}>
                  {g.openCount}/{g.tasks.length}
                </span>
              </button>
              <div className="p-2 flex flex-col gap-2 overflow-y-auto flex-1">
                {g.shown.map((t) => renderCard(t, { draggable: false, showNote: false }))}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
