import { useEffect, useState } from "react";
import { theme as antdTheme, App as AntdApp, Segmented } from "antd";
import { Plus } from "lucide-react";
import type { KanbanStage, Task, TaskPriority } from "@/types";
import { taskApi } from "@/lib/api";
import { useKanbanOrder } from "@/lib/useKanbanOrder";
import { TaskCard } from "./TaskCard";

interface Props {
  tasks: Task[];
  onRefresh: () => void;
  onEdit: (t: Task) => void;
  onNew: (presetPriority?: TaskPriority) => void;
}

/**
 * 看板视图。
 *
 * v1.11 起支持两种分列模式（顶部 Segmented 切换，localStorage 记住偏好）：
 * - `workflow`（默认）：按工作流阶段（待办/进行中/已完成）分列 —— 经典 Trello 风格
 *   拖到 `done` 列会同步标记 status=1，反之拖回 `todo`/`doing` 取消完成状态
 * - `priority`：按紧急度（紧急/一般/不急）分列 —— 用于一次性分流大批待办
 *
 * 列内排序与置顶（useKanbanOrder，存 app_config 的 `tasks.kanbanOrder`）：
 * - 拖卡片到列内任意位置即可调整上下顺序；跨列拖动会同时改归属并落在松手的位置
 * - 卡片右上角图钉可置顶，置顶条目固定排在列首，可以多条，置顶条目之间也能拖动排序
 * - 从没手动排过的卡片保持原来的 `updated_at DESC` 自然顺序，排在置顶区之下
 */
type KanbanMode = "workflow" | "priority";

const MODE_STORAGE_KEY = "tasks.kanbanMode";
const ORDER_CONFIG_KEY = "tasks.kanbanOrder";

interface ColDef {
  key: string;
  title: string;
  bg: string;
  border: string;
  color: string;
  items: Task[];
  /** 不传则不显示列头「+」 */
  onNewClick?: () => void;
  newTitle?: string;
  emptyText: string;
  hoverText: string;
}

/** 拖拽中的落点：列 key + 插入位置（按当前显示顺序） */
interface DropTarget {
  col: string;
  index: number;
}

export function KanbanView({ tasks, onRefresh, onEdit, onNew }: Props) {
  const { token } = antdTheme.useToken();
  const { message } = AntdApp.useApp();
  const [draggingId, setDraggingId] = useState<number | null>(null);
  const [hoverCol, setHoverCol] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null);
  const [mode, setMode] = useState<KanbanMode>(() => {
    const raw = localStorage.getItem(MODE_STORAGE_KEY);
    return raw === "priority" ? "priority" : "workflow";
  });
  const { isPinned, togglePin, sortItems, moveItem } = useKanbanOrder(ORDER_CONFIG_KEY);

  useEffect(() => {
    localStorage.setItem(MODE_STORAGE_KEY, mode);
  }, [mode]);

  function clearDrag() {
    setDraggingId(null);
    setHoverCol(null);
    setDropTarget(null);
  }

  async function handleToggle(task: Task) {
    try {
      if (task.status === 0 && task.repeat_kind !== "none") {
        await taskApi.completeOccurrence(task.id);
      } else {
        await taskApi.toggleStatus(task.id);
      }
      onRefresh();
    } catch (e) {
      message.error(`操作失败: ${e}`);
    }
  }

  /** 通用 drop：先按 mode 改归属（跨列时），再把卡片放到落点位置 */
  async function handleDrop(e: React.DragEvent, col: ColDef) {
    e.preventDefault();
    const index = dropTarget?.col === col.key ? dropTarget.index : col.items.length;
    clearDrag();
    const id = Number(e.dataTransfer.getData("text/plain"));
    if (!id) return;
    const task = tasks.find((t) => t.id === id);
    if (!task) return;
    const colIds = col.items.map((t) => t.id);

    try {
      let changed = false;
      if (mode === "workflow") {
        if (task.kanban_stage !== col.key) {
          await taskApi.setKanbanStage(id, col.key as KanbanStage);
          changed = true;
        }
      } else {
        const priority = Number(col.key) as TaskPriority;
        if (task.priority !== priority) {
          await taskApi.update(id, { priority });
          changed = true;
        }
      }
      moveItem(colIds, id, index);
      if (changed) onRefresh();
    } catch (err) {
      message.error(`移动失败: ${err}`);
    }
  }

  const modeSwitcher = (
    <div className="flex justify-end mb-2">
      <Segmented
        size="small"
        value={mode}
        onChange={(v) => setMode(v as KanbanMode)}
        options={[
          { label: "工作流", value: "workflow" },
          { label: "紧急度", value: "priority" },
        ]}
      />
    </div>
  );

  const byId = (t: Task) => t.id;
  let cols: ColDef[];
  if (mode === "workflow") {
    const stageCols: { key: KanbanStage; title: string; bg: string; border: string; color: string }[] = [
      {
        key: "todo",
        title: "待办",
        bg: token.colorFillSecondary,
        border: token.colorBorderSecondary,
        color: token.colorTextSecondary,
      },
      {
        key: "doing",
        title: "进行中",
        bg: token.colorPrimaryBg,
        border: token.colorPrimaryBorder,
        color: token.colorPrimary,
      },
      {
        key: "done",
        title: "已完成",
        bg: token.colorSuccessBg,
        border: token.colorSuccessBorder,
        color: token.colorSuccess,
      },
    ];
    cols = stageCols.map((c) => ({
      ...c,
      items: sortItems(
        tasks.filter((t) => t.kanban_stage === c.key),
        byId,
      ),
      // 新建按钮：仅在 todo / doing 列显示——把任务直接建进 done 列没意义
      onNewClick: c.key !== "done" ? () => onNew() : undefined,
      newTitle: "新建任务",
      emptyText:
        c.key === "todo"
          ? "拖任务到此，或点 + 新建"
          : c.key === "doing"
            ? "拖任务到此开始处理"
            : "完成的任务会移入此列",
      hoverText: `松开鼠标移入「${c.title}」`,
    }));
  } else {
    // priority 模式（v1.10 之前的行为，保留兼容）
    const prioCols: { key: TaskPriority; title: string; bg: string; border: string; color: string }[] = [
      {
        key: 0,
        title: "紧急",
        bg: token.colorErrorBg,
        border: token.colorErrorBorder,
        color: token.colorError,
      },
      {
        key: 1,
        title: "一般",
        bg: token.colorPrimaryBg,
        border: token.colorPrimaryBorder,
        color: token.colorPrimary,
      },
      {
        key: 2,
        title: "不急",
        bg: token.colorFillSecondary,
        border: token.colorBorderSecondary,
        color: token.colorTextSecondary,
      },
    ];
    const activeTasks = tasks.filter((t) => t.status === 0);
    cols = prioCols.map((c) => ({
      ...c,
      key: String(c.key),
      items: sortItems(
        activeTasks.filter((t) => t.priority === c.key),
        byId,
      ),
      onNewClick: () => onNew(c.key),
      newTitle: `新建${c.title}任务`,
      emptyText: "拖任务到此，或点 + 新建",
      hoverText: "松开鼠标把任务改为此紧急度",
    }));
  }

  /** 落点指示线 */
  const dropLine = (col: ColDef) => (
    <div className="rounded-full" style={{ height: 2, margin: "-5px 0", background: col.color }} />
  );

  return (
    <div>
      {modeSwitcher}
      <div className="grid grid-cols-3 gap-3">
        {cols.map((col) => {
          const isHover = hoverCol === col.key;
          const lineAt = draggingId !== null && dropTarget?.col === col.key ? dropTarget.index : -1;
          return (
            <div
              key={col.key}
              className="rounded-lg border flex flex-col kb-surface-tint"
              style={{
                background: col.bg,
                // 自定义背景图下由 .kb-surface-tint 读这个变量，把列的语义色
                // 按全局面板不透明度稀释（而不是抹成中性灰，见 themes.css）
                ["--kb-tint" as string]: col.bg,
                borderColor: isHover ? col.color : col.border,
                borderWidth: isHover ? 1.5 : 1,
                minHeight: 300,
              }}
              onDragOver={(e) => {
                // 卡片自己的 onDragOver 会 stopPropagation；冒泡到这里说明在列的空白处 → 落到列尾
                e.preventDefault();
                e.dataTransfer.dropEffect = "move";
                setHoverCol(col.key);
                if (dropTarget?.col !== col.key || dropTarget.index !== col.items.length) {
                  setDropTarget({ col: col.key, index: col.items.length });
                }
              }}
              onDragLeave={(e) => {
                // 在子元素间移动也会触发 dragleave，只有真正离开列时才清掉
                if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                  setHoverCol(null);
                  setDropTarget(null);
                }
              }}
              onDrop={(e) => handleDrop(e, col)}
            >
              <div
                className="flex items-center justify-between px-3 py-2"
                style={{ borderBottom: `1px solid ${col.border}` }}
              >
                <div className="flex items-center gap-1.5 text-xs font-semibold">
                  <span
                    className="inline-block rounded-full"
                    style={{ width: 6, height: 6, background: col.color }}
                  />
                  <span style={{ color: col.color }}>{col.title}</span>
                  <span
                    className="text-[10px] px-1.5 py-0.5 rounded"
                    style={{
                      background: token.colorBgContainer,
                      color: token.colorTextSecondary,
                    }}
                  >
                    {col.items.length}
                  </span>
                </div>
                {col.onNewClick && (
                  <button
                    onClick={col.onNewClick}
                    className="cursor-pointer transition hover:opacity-80"
                    style={{ color: col.color }}
                    title={col.newTitle}
                  >
                    <Plus size={14} />
                  </button>
                )}
              </div>
              <div className="p-2 flex flex-col gap-2 overflow-y-auto flex-1">
                {col.items.length === 0 ? (
                  <div
                    className="flex items-center justify-center py-6 text-[11px] rounded border border-dashed"
                    style={{
                      borderColor: token.colorBorderSecondary,
                      color: token.colorTextTertiary,
                    }}
                  >
                    {isHover ? col.hoverText : col.emptyText}
                  </div>
                ) : (
                  <>
                    {col.items.map((t, i) => (
                      <div key={t.id} className="flex flex-col gap-2">
                        {lineAt === i && dropLine(col)}
                        <div
                          style={{
                            opacity: draggingId === t.id ? 0.4 : 1,
                            transition: "opacity .12s",
                          }}
                          onDragOver={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            e.dataTransfer.dropEffect = "move";
                            const rect = e.currentTarget.getBoundingClientRect();
                            const index = e.clientY < rect.top + rect.height / 2 ? i : i + 1;
                            setHoverCol(col.key);
                            if (dropTarget?.col !== col.key || dropTarget.index !== index) {
                              setDropTarget({ col: col.key, index });
                            }
                          }}
                        >
                          <TaskCard
                            task={t}
                            onToggle={handleToggle}
                            onClick={onEdit}
                            onDragStart={(task) => setDraggingId(task.id)}
                            onDragEnd={clearDrag}
                            pinned={isPinned(t.id)}
                            onTogglePin={(task) => togglePin(task.id)}
                          />
                        </div>
                      </div>
                    ))}
                    {lineAt === col.items.length && dropLine(col)}
                  </>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
