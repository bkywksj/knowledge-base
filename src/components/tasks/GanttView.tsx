import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  App as AntdApp,
  Button,
  Empty,
  Segmented,
  Select,
  Switch,
  theme as antdTheme,
  Tooltip,
} from "antd";
import { projectApi } from "@/lib/api";
import type { Project, Task } from "@/types";
import { isAbandoned } from "@/types";
import {
  buildGanttTicks,
  computeGanttRange,
  pxPerDayFor,
  tickContainsToday,
  todayOffsetPx,
  todayScrollLeft,
} from "@/lib/ganttTicks";

interface Props {
  /** 当前查询出的全部任务（已按筛选条件过滤） */
  tasks: Task[];
  onRefresh: () => void;
  onEdit: (t: Task) => void;
}

type RangeUnit = "day" | "week";
const DAY_MS = 86_400_000;

/** 「显示已完成」开关记在本地，下次打开保持用户的选择 */
const SHOW_DONE_KEY = "kb.gantt.showDone";

/** 已完成 / 已放弃都算「结束」：甘特图里统一灰显、可隐藏 */
function isFinished(t: Task): boolean {
  return t.status === 1 || isAbandoned(t);
}

/**
 * 甘特图视图（v41 引入）。
 *
 * 设计要点：
 * - **零依赖**：直接画 SVG/div 网格，不引第三方甘特库（gantt-task-react 1MB+ 体积划不来）
 * - **时间范围**：任务跨度 ∪ [今天-7, 今天+14]，保证今天一定在轴上（见 lib/ganttTicks.ts computeGanttRange）
 * - **打开即定位今天**：首次渲染 / 切换按天按周 / 切换项目时自动滚到今天，工具栏有「今天」按钮
 * - **左侧任务列固定**：任务名、左上角表头、分组标题的名称部分都 sticky left，横向滚动不跟着走
 * - **已完成**：默认显示为淡灰条 + ✓（工具栏开关可隐藏）；分组标题显示「完成 x/y」进度
 * - **逾期未完成**：红色描边，一眼区分
 * - **没填 start_date 的任务**：在 due_date 当天显示一个"截止点"圆点（不渲染条）
 * - **没填 due_date 也没 start_date**：归到底部"未排期"分组，不画条
 * - **拖拽改时间**：v1 不做，简单点。要改时间用任务详情 Modal 改 start_date/due_date
 * - **按项目分组**：顶部 Select 选项目过滤；选"全部"时按 project_id 分组渲染，组内按日期排序
 */
export function GanttView({ tasks, onEdit }: Props) {
  const { token } = antdTheme.useToken();
  const { message } = AntdApp.useApp();
  const [projects, setProjects] = useState<Project[]>([]);
  const [filterProjectId, setFilterProjectId] = useState<number | "all" | "none">("all");
  const [unit, setUnit] = useState<RangeUnit>("day");
  // 默认显示已完成（淡灰呈现，保留完整时间线），用户关掉过才隐藏
  const [showDone, setShowDone] = useState<boolean>(() => {
    try {
      return localStorage.getItem(SHOW_DONE_KEY) !== "0";
    } catch {
      return true;
    }
  });
  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    projectApi.list(false).then(setProjects).catch((e) => {
      message.error(`加载项目失败：${e}`);
    });
  }, [message]);

  const toggleShowDone = (v: boolean) => {
    setShowDone(v);
    try {
      localStorage.setItem(SHOW_DONE_KEY, v ? "1" : "0");
    } catch {
      // localStorage 不可用时只在本次会话生效，不影响功能
    }
  };

  // 按 project 筛选
  const filteredTasks = useMemo(() => {
    if (filterProjectId === "all") return tasks;
    if (filterProjectId === "none") return tasks.filter((t) => t.project_id == null);
    return tasks.filter((t) => t.project_id === filterProjectId);
  }, [tasks, filterProjectId]);

  // 拆"已排期"和"未排期"。scheduledAll 含已完成，用于分组的完成进度统计；
  // scheduled 是真正画在图上的（隐藏已完成时去掉结束的任务）
  const { scheduledAll, scheduled, unscheduled } = useMemo(() => {
    const scheduledAll: Task[] = [];
    const unscheduled: Task[] = [];
    for (const t of filteredTasks) {
      if (t.start_date || t.due_date) scheduledAll.push(t);
      else if (showDone || !isFinished(t)) unscheduled.push(t);
    }
    scheduledAll.sort(compareByDate);
    const scheduled = showDone ? scheduledAll : scheduledAll.filter((t) => !isFinished(t));
    return { scheduledAll, scheduled, unscheduled };
  }, [filteredTasks, showDone]);

  // 时间范围：只按画在图上的任务算，并始终包含今天前后（规则与单测见 lib/ganttTicks.ts）
  const { rangeStart, rangeEnd, days } = useMemo(
    () =>
      computeGanttRange(
        scheduled.map((t) => ({ start: parseDateMs(t.start_date), end: parseDateMs(t.due_date) })),
      ),
    [scheduled],
  );

  // 🔴 这里要区分两个概念，别再合成一个 cellWidth：
  //   pxPerDay —— 一天占多少像素。任务条 / 今天竖线全按「天偏移 × pxPerDay」定位。
  //   刻度格宽 —— day 模式 = pxPerDay，week 模式 = 7 × pxPerDay。
  // 旧代码用单个 cellWidth 兼任两者，week 模式下变成「每天一格但格子 70px 宽」，
  // 画布反而比按天宽 3 倍，且标签大面积空白（详见 lib/ganttTicks.ts）。
  const pxPerDay = pxPerDayFor(unit);
  const totalWidth = days * pxPerDay;
  const rowHeight = 32;
  const labelWidth = 240;
  const todayMs = startOfDay(new Date()).getTime();

  // 按项目分组（如果选了"全部"，每个项目一个 group；否则单组）。
  // 分组基于含已完成的全集，这样隐藏已完成时仍能在组标题上看到「已全部完成」
  const groups = useMemo(() => {
    const visibleIds = new Set(scheduled.map((t) => t.id));
    const toGroup = (project: Project | null, all: Task[]) => ({
      project,
      tasks: all.filter((t) => visibleIds.has(t.id)),
      total: all.length,
      done: all.filter(isFinished).length,
    });
    if (filterProjectId !== "all") {
      return [toGroup(null, scheduledAll)];
    }
    const map = new Map<number | null, Task[]>();
    for (const t of scheduledAll) {
      const key = t.project_id ?? null;
      if (!map.has(key)) map.set(key, []);
      map.get(key)!.push(t);
    }
    return Array.from(map.entries())
      .sort((a, b) => {
        // null（无项目）排最后
        if (a[0] == null) return 1;
        if (b[0] == null) return -1;
        return a[0] - b[0];
      })
      .map(([pid, ts]) =>
        toGroup(pid != null ? projects.find((p) => p.id === pid) ?? null : null, ts),
      );
  }, [scheduled, scheduledAll, projects, filterProjectId]);

  // 时间轴刻度：day = 每天一格，week = 每周一格（生成规则与单测见 lib/ganttTicks.ts）
  const ticks = useMemo(
    () => buildGanttTicks(rangeStart, days, unit),
    [rangeStart, days, unit],
  );

  // 今天位置（computeGanttRange 保证了今天在范围内，这里仍按可空处理）
  const todayOffset = useMemo(
    () => todayOffsetPx(rangeStart, rangeEnd, pxPerDay),
    [rangeStart, rangeEnd, pxPerDay],
  );

  const scrollToToday = useCallback(
    (smooth: boolean) => {
      const el = scrollRef.current;
      if (!el || todayOffset == null) return;
      el.scrollTo({
        left: todayScrollLeft(todayOffset, el.clientWidth, labelWidth),
        behavior: smooth ? "smooth" : "auto",
      });
    },
    [todayOffset],
  );

  // 自动定位今天：只在「视图口径」变了时滚（首次有数据 / 切按天按周 / 切项目 / 切显示已完成），
  // 编辑任务后的刷新不滚，免得用户正看着别处被拽回来
  const hasChart = scheduled.length > 0;
  const autoScrollKey = hasChart ? `${unit}|${filterProjectId}|${showDone}` : "";
  const lastAutoScrollKey = useRef("");
  useLayoutEffect(() => {
    if (!autoScrollKey || autoScrollKey === lastAutoScrollKey.current) return;
    lastAutoScrollKey.current = autoScrollKey;
    scrollToToday(false);
  }, [autoScrollKey, scrollToToday]);

  const finishedCount = scheduledAll.length - scheduled.length;
  // 冻结列用不透明底色，否则横向滚动时任务条会从下面透出来
  const frozenBg = token.colorBgContainer;
  const groupHeaderBg = `linear-gradient(${token.colorFillQuaternary}, ${token.colorFillQuaternary}), ${frozenBg}`;

  return (
    <div className="flex flex-col gap-2 h-full">
      {/* 工具栏 */}
      <div className="flex items-center gap-3 flex-wrap">
        <Select
          size="small"
          style={{ minWidth: 160 }}
          value={filterProjectId}
          onChange={(v) => setFilterProjectId(v as typeof filterProjectId)}
          options={[
            { label: "全部项目", value: "all" },
            { label: "无项目（散任务）", value: "none" },
            ...projects.map((p) => ({
              label: p.name,
              value: p.id,
            })),
          ]}
        />
        <Segmented
          size="small"
          value={unit}
          onChange={(v) => setUnit(v as RangeUnit)}
          options={[
            { label: "按天", value: "day" },
            { label: "按周", value: "week" },
          ]}
        />
        <Button size="small" onClick={() => scrollToToday(true)} disabled={!hasChart}>
          今天
        </Button>
        <span className="flex items-center gap-1" style={{ fontSize: 12, color: token.colorTextSecondary }}>
          <Switch size="small" checked={showDone} onChange={toggleShowDone} />
          显示已完成
        </span>
        <span style={{ fontSize: 12, color: token.colorTextTertiary }}>
          {fmtDate(rangeStart)} — {fmtDate(addDays(rangeEnd, -1))}
        </span>
      </div>

      {!hasChart ? (
        <div className="flex flex-col items-center justify-center" style={{ flex: 1 }}>
          {finishedCount > 0 ? (
            <Empty
              image={Empty.PRESENTED_IMAGE_SIMPLE}
              description={
                <span style={{ fontSize: 12 }}>
                  已排期的 {finishedCount} 个任务都已完成 🎉
                </span>
              }
            >
              <Button size="small" onClick={() => toggleShowDone(true)}>
                显示已完成
              </Button>
            </Empty>
          ) : (
            <Empty
              description={
                <span style={{ fontSize: 12 }}>
                  选中的范围下没有已排期的任务。
                  <br />在任务详情里设置开始日期/截止日期即可显示甘特条。
                </span>
              }
            />
          )}
        </div>
      ) : (
        <div
          ref={scrollRef}
          className="overflow-auto border rounded kb-surface"
          style={{
            borderColor: token.colorBorderSecondary,
            flex: 1,
            minHeight: 0,
          }}
        >
          <div style={{ minWidth: labelWidth + totalWidth, position: "relative" }}>
            {/* 顶部时间轴 */}
            <div
              className="sticky top-0 z-10 flex"
              style={{
                background: token.colorBgContainer,
                borderBottom: `1px solid ${token.colorBorderSecondary}`,
              }}
            >
              {/* 左上角：同时 sticky top（随表头）+ left（不随横向滚动） */}
              <div
                style={{
                  width: labelWidth,
                  flexShrink: 0,
                  padding: "6px 10px",
                  fontSize: 12,
                  fontWeight: 600,
                  color: token.colorTextSecondary,
                  borderRight: `1px solid ${token.colorBorderSecondary}`,
                  position: "sticky",
                  left: 0,
                  zIndex: 2,
                  background: frozenBg,
                }}
              >
                任务 / {scheduled.length} 条
                {!showDone && finishedCount > 0 && (
                  <span style={{ fontWeight: 400, color: token.colorTextTertiary }}>
                    （已隐藏 {finishedCount} 条已完成）
                  </span>
                )}
              </div>
              <div className="flex" style={{ minWidth: totalWidth }}>
                {ticks.map((t, i) => {
                  const isToday = tickContainsToday(t);
                  return (
                    <div
                      key={i}
                      style={{
                        // 格宽 = 该格代表的天数 × 每天像素（末尾不足一整周的格子会更窄）
                        width: t.spanDays * pxPerDay,
                        flexShrink: 0,
                        padding: "4px 0",
                        textAlign: "center",
                        fontSize: 10,
                        fontWeight: isToday ? 700 : undefined,
                        color: isToday
                          ? token.colorError
                          : t.isWeekend
                            ? token.colorTextTertiary
                            : token.colorTextSecondary,
                        background: isToday
                          ? token.colorErrorBg
                          : t.isWeekend
                            ? token.colorFillQuaternary
                            : "transparent",
                        borderRight: t.isMonthStart
                          ? `1px solid ${token.colorBorder}`
                          : `1px solid ${token.colorBorderSecondary}`,
                      }}
                    >
                      {t.label}
                    </div>
                  );
                })}
              </div>
            </div>

            {/* 今天竖线 */}
            {todayOffset != null && (
              <div
                aria-label="今天"
                style={{
                  position: "absolute",
                  left: labelWidth + todayOffset,
                  top: 28,
                  bottom: 0,
                  width: 2,
                  background: token.colorError,
                  opacity: 0.7,
                  pointerEvents: "none",
                  zIndex: 5,
                }}
              />
            )}

            {/* 分组 + 行 */}
            {groups.map((g, gi) => (
              <div key={gi}>
                {/* 组标题：只让左侧名称部分 sticky，旧代码把整行宽度的元素设 sticky 实际不生效 */}
                {filterProjectId === "all" && (
                  <div
                    className="flex"
                    style={{
                      background: token.colorFillQuaternary,
                      borderBottom: `1px solid ${token.colorBorderSecondary}`,
                    }}
                  >
                    <div
                      className="flex items-center gap-2"
                      style={{
                        width: labelWidth,
                        flexShrink: 0,
                        padding: "6px 10px",
                        fontSize: 12,
                        fontWeight: 600,
                        color: token.colorTextSecondary,
                        position: "sticky",
                        left: 0,
                        zIndex: 6,
                        background: groupHeaderBg,
                        borderRight: `1px solid ${token.colorBorderSecondary}`,
                      }}
                    >
                      <span
                        style={{
                          width: 8,
                          height: 8,
                          borderRadius: 2,
                          flexShrink: 0,
                          background: g.project?.color ?? token.colorTextQuaternary,
                        }}
                      />
                      <span className="truncate">{g.project?.name ?? "无项目"}</span>
                      <GroupProgress done={g.done} total={g.total} />
                    </div>
                  </div>
                )}
                {g.tasks.map((t) => (
                  <GanttRow
                    key={t.id}
                    task={t}
                    rangeStart={rangeStart}
                    pxPerDay={pxPerDay}
                    rowHeight={rowHeight}
                    labelWidth={labelWidth}
                    totalWidth={totalWidth}
                    color={g.project?.color}
                    frozenBg={frozenBg}
                    todayMs={todayMs}
                    onClick={() => onEdit(t)}
                  />
                ))}
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 未排期分组（标题 + 行，列表样式） */}
      {unscheduled.length > 0 && (
        <div
          style={{
            border: `1px dashed ${token.colorBorderSecondary}`,
            borderRadius: 6,
            padding: "8px 10px",
            background: token.colorFillQuaternary,
          }}
        >
          <div
            style={{
              fontSize: 12,
              color: token.colorTextSecondary,
              marginBottom: 6,
            }}
          >
            未排期（{unscheduled.length}） · 设置开始/截止日期后会出现在甘特图上
          </div>
          <div className="flex flex-wrap gap-1">
            {unscheduled.slice(0, 20).map((t) => (
              <Tooltip key={t.id} title={t.title}>
                <span
                  onClick={() => onEdit(t)}
                  className="cursor-pointer truncate"
                  style={{
                    fontSize: 11,
                    padding: "2px 8px",
                    borderRadius: 10,
                    background: token.colorBgContainer,
                    border: `1px solid ${token.colorBorderSecondary}`,
                    maxWidth: 180,
                  }}
                >
                  {t.title}
                </span>
              </Tooltip>
            ))}
            {unscheduled.length > 20 && (
              <span style={{ fontSize: 11, color: token.colorTextTertiary, alignSelf: "center" }}>
                ... 还有 {unscheduled.length - 20} 条
              </span>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

/** 组标题上的「完成 x/y」+ 迷你进度条；全部完成时变成绿色「已全部完成」 */
function GroupProgress({ done, total }: { done: number; total: number }) {
  const { token } = antdTheme.useToken();
  if (total === 0) return null;
  const allDone = done === total;
  const pct = Math.round((done / total) * 100);
  return (
    <span className="flex items-center gap-1" style={{ marginLeft: "auto", flexShrink: 0 }}>
      <span
        style={{
          width: 40,
          height: 4,
          borderRadius: 2,
          background: token.colorFillSecondary,
          overflow: "hidden",
        }}
      >
        <span
          style={{
            display: "block",
            width: `${pct}%`,
            height: "100%",
            background: allDone ? token.colorSuccess : token.colorPrimary,
          }}
        />
      </span>
      <span
        style={{
          fontSize: 10,
          fontWeight: 400,
          color: allDone ? token.colorSuccess : token.colorTextTertiary,
        }}
      >
        {allDone ? `✓ 已全部完成 ${total}` : `${done}/${total}`}
      </span>
    </span>
  );
}

interface RowProps {
  task: Task;
  rangeStart: Date;
  /** 一天占多少像素（不是刻度格宽 —— 按周时一格是 7 天） */
  pxPerDay: number;
  rowHeight: number;
  labelWidth: number;
  totalWidth: number;
  color?: string;
  /** 冻结列底色（必须不透明） */
  frozenBg: string;
  /** 今天 0 点，判断逾期用 */
  todayMs: number;
  onClick: () => void;
}

/** 任务条最小可见宽度：按周模式下一天只有 10px，单日任务会细到看不见 */
const MIN_BAR_PX = 8;

function GanttRow({
  task,
  rangeStart,
  pxPerDay,
  rowHeight,
  labelWidth,
  totalWidth,
  color,
  frozenBg,
  todayMs,
  onClick,
}: RowProps) {
  const { token } = antdTheme.useToken();
  const start = parseDateMs(task.start_date);
  const due = parseDateMs(task.due_date);

  // 计算条/点位置。全部是「天偏移 × 每天像素」——
  // 正因如此，week 模式只需把 pxPerDay 调小，这里一行都不用改。
  let bar: { left: number; width: number } | null = null;
  let dot: number | null = null;
  if (start != null && due != null) {
    const sOff = (start - rangeStart.getTime()) / DAY_MS;
    const eOff = (due - rangeStart.getTime()) / DAY_MS + 1; // +1 让条覆盖到 due 当天
    bar = {
      left: sOff * pxPerDay,
      width: Math.max(MIN_BAR_PX, (eOff - sOff) * pxPerDay),
    };
  } else if (start != null) {
    bar = {
      left: ((start - rangeStart.getTime()) / DAY_MS) * pxPerDay,
      width: Math.max(MIN_BAR_PX, pxPerDay),
    };
  } else if (due != null) {
    dot = ((due - rangeStart.getTime()) / DAY_MS) * pxPerDay + pxPerDay / 2;
  }

  // 三种状态分开配色（旧代码只把透明度 0.85 → 0.4，浅色背景上几乎看不出完成了）：
  //   已完成/已放弃 → 淡灰底 + 虚线灰边 + 灰 ✓（不抢视觉，但一眼能认出「做完了」）；
  //   逾期未完成 → 红色描边；进行中 → 项目色
  const isDone = isFinished(task);
  const isOverdue = !isDone && due != null && due < todayMs;
  const baseColor = color ?? (task.priority === 0 ? token.colorError : token.colorPrimary);
  const fill = isDone ? token.colorFillSecondary : baseColor;
  const borderColor = isDone ? token.colorBorder : isOverdue ? token.colorError : baseColor;
  const statusText = isDone
    ? task.status === 1
      ? "已完成"
      : "已放弃"
    : isOverdue
      ? "已逾期"
      : null;

  return (
    <div
      className="flex cursor-pointer hover:bg-[var(--ant-color-fill-quaternary)]"
      style={{
        height: rowHeight,
        borderBottom: `1px solid ${token.colorBorderSecondary}`,
      }}
      onClick={onClick}
    >
      {/* 任务名：sticky left，横向滚动时固定在左侧（三国科技反馈「左侧应该是一直固定的」） */}
      <div
        className="truncate"
        style={{
          width: labelWidth,
          flexShrink: 0,
          padding: "0 10px",
          display: "flex",
          alignItems: "center",
          gap: 6,
          fontSize: 12,
          borderRight: `1px solid ${token.colorBorderSecondary}`,
          textDecoration: isDone ? "line-through" : undefined,
          color: isDone ? token.colorTextTertiary : isOverdue ? token.colorError : token.colorText,
          position: "sticky",
          left: 0,
          zIndex: 6,
          background: frozenBg,
        }}
        title={task.title}
      >
        <span className="truncate">{task.title}</span>
      </div>
      <div
        style={{
          position: "relative",
          minWidth: totalWidth,
          height: rowHeight,
        }}
      >
        {bar && (
          <Tooltip
            title={
              <>
                {task.title}
                {statusText && `（${statusText}）`}
                <br />
                {task.start_date ?? "—"} → {task.due_date ?? "—"}
              </>
            }
          >
            <div
              style={{
                position: "absolute",
                top: 6,
                height: rowHeight - 12,
                left: bar.left,
                width: bar.width,
                borderRadius: 4,
                background: fill,
                opacity: isDone ? 1 : 0.85,
                border: `${isOverdue ? 2 : 1}px ${isDone ? "dashed" : "solid"} ${borderColor}`,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                fontSize: 10,
                lineHeight: 1,
                color: isDone ? token.colorTextTertiary : "#fff",
                overflow: "hidden",
              }}
            >
              {isDone && bar.width >= 14 ? "✓" : null}
            </div>
          </Tooltip>
        )}
        {dot != null && (
          <Tooltip title={`截止：${task.due_date}${statusText ? `（${statusText}）` : ""}`}>
            <div
              style={{
                position: "absolute",
                top: rowHeight / 2 - 5,
                left: dot - 5,
                width: 10,
                height: 10,
                borderRadius: 5,
                background: isDone ? token.colorTextQuaternary : fill,
                opacity: isDone ? 0.6 : 0.9,
                boxShadow: isOverdue ? `0 0 0 2px ${token.colorError}` : undefined,
              }}
            />
          </Tooltip>
        )}
      </div>
    </div>
  );
}

/** 组内排序：按开始日（没有则截止日）升序，同日按 id，让条从左上到右下排列 */
function compareByDate(a: Task, b: Task): number {
  const ka = parseDateMs(a.start_date) ?? parseDateMs(a.due_date) ?? Infinity;
  const kb = parseDateMs(b.start_date) ?? parseDateMs(b.due_date) ?? Infinity;
  if (ka !== kb) return ka - kb;
  return a.id - b.id;
}

function startOfDay(d: Date): Date {
  const x = new Date(d);
  x.setHours(0, 0, 0, 0);
  return x;
}

function addDays(d: Date, n: number): Date {
  const x = new Date(d);
  x.setDate(x.getDate() + n);
  return x;
}

function parseDateMs(s: string | null | undefined): number | null {
  if (!s) return null;
  // 接受 'YYYY-MM-DD' 或 'YYYY-MM-DD HH:MM:SS'，取日期部分
  const ymd = s.slice(0, 10);
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(ymd);
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return d.getTime();
}

function fmtDate(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}
