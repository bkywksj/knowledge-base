/**
 * 待办桌面便签的纯逻辑：配色、到期文字、快速添加时自动带上的条件、「在主窗口打开」的路径。
 * 页面在 src/pages/task-widget；窗口和配置在 Rust services::task_widget。
 */
import dayjs, { type Dayjs } from "dayjs";
import type {
  CreateTaskInput,
  TaskWidget,
  TaskWidgetColor,
  TaskWidgetLayer,
  TaskWidgetView,
} from "@/types";

export interface WidgetPalette {
  /** 纸面 */
  bg: string;
  /** 标题栏 */
  head: string;
  border: string;
  text: string;
  /** 次要文字（到期、计数）；在 bg 上对比度 ≥ 4.5 */
  sub: string;
  hover: string;
  overdue: string;
  today: string;
}

/** 6 种纸张色。文字色都按 4.5:1 对比度挑过（dark 是给深色壁纸用的） */
export const WIDGET_PALETTES: Record<TaskWidgetColor, WidgetPalette> = {
  yellow: { bg: "#fff8bf", head: "#f7ec8f", border: "#e6d978", text: "#2b2a1a", sub: "#5c5320", hover: "#f6ecaa", overdue: "#b3261e", today: "#8a4b00" },
  blue: { bg: "#e1edff", head: "#c9dcfa", border: "#b6ccee", text: "#1d2a40", sub: "#33507e", hover: "#d2e3fb", overdue: "#b3261e", today: "#8a4b00" },
  green: { bg: "#e3f6e8", head: "#cdeed6", border: "#b4dec0", text: "#1d3324", sub: "#3c6148", hover: "#d4efdc", overdue: "#b3261e", today: "#7a4500" },
  pink: { bg: "#ffe7ee", head: "#fbcad8", border: "#efb4c5", text: "#3f1a25", sub: "#7a2341", hover: "#fbd7e2", overdue: "#a3191b", today: "#7a4500" },
  purple: { bg: "#eeeafe", head: "#ddd5fb", border: "#c9bef2", text: "#2a2440", sub: "#4a3f7a", hover: "#e2dcfb", overdue: "#b3261e", today: "#7a4500" },
  dark: { bg: "#2d2c33", head: "#3a3942", border: "#4a4954", text: "#eceaf2", sub: "#b7b4c4", hover: "#3a3942", overdue: "#ff8a80", today: "#ffc266" },
};

export const WIDGET_COLOR_OPTIONS: { value: TaskWidgetColor; label: string }[] = [
  { value: "yellow", label: "黄" },
  { value: "blue", label: "蓝" },
  { value: "green", label: "绿" },
  { value: "pink", label: "粉" },
  { value: "purple", label: "紫" },
  { value: "dark", label: "深色" },
];

export const WIDGET_LAYER_OPTIONS: { value: TaskWidgetLayer; label: string; hint: string }[] = [
  { value: "top", label: "置顶", hint: "盖在所有窗口上面；拖到屏幕边缘会自动贴边隐藏" },
  { value: "normal", label: "普通", hint: "和其它窗口一样，会被挡住" },
  { value: "bottom", label: "贴桌面", hint: "永远在其它窗口下面，回到桌面才看得到" },
];

export const WIDGET_VIEW_LABELS: Record<Exclude<TaskWidgetView, "category">, string> = {
  today: "今天",
  important: "重要",
  todo: "全部未完成",
};

/** 便签标题：分类视图用分类名，分类被删了显示「分类已删除」 */
export function widgetTitle(view: TaskWidgetView, categoryName?: string | null): string {
  if (view === "category") return categoryName ?? "分类已删除";
  return WIDGET_VIEW_LABELS[view];
}

export type DueTone = "overdue" | "today" | "normal";

/**
 * 到期文字 + 色调。due_date 是 'YYYY-MM-DD'（当天 23:59:59 截止）或 'YYYY-MM-DD HH:MM:SS'。
 * 只给未完成的用；已完成的不需要「逾期」提示。
 */
export function dueInfo(due: string | null, now: Dayjs = dayjs()): { label: string; tone: DueTone } | null {
  if (!due) return null;
  const hasTime = due.length > 10;
  const d = dayjs(due);
  if (!d.isValid()) return null;
  const deadline = hasTime ? d : d.endOf("day");
  const time = hasTime ? ` ${d.format("HH:mm")}` : "";
  const days = now.startOf("day").diff(d.startOf("day"), "day");

  if (deadline.isBefore(now)) {
    // 今天到点了但还在今天：说「已过」比「逾期 0 天」自然
    return days >= 1
      ? { label: `已逾期 ${days} 天`, tone: "overdue" }
      : { label: `今天${time} 已过`, tone: "overdue" };
  }
  if (days === 0) return { label: `今天${time}`, tone: "today" };
  if (days === -1) return { label: `明天${time}`, tone: "normal" };
  const fmt = d.year() === now.year() ? "M月D日" : "YYYY-MM-DD";
  return { label: `${d.format(fmt)}${time}`, tone: "normal" };
}

/** 快速添加：新待办自动带上这张便签的条件，加完立刻出现在这张便签上 */
export function quickAddInput(
  widget: Pick<TaskWidget, "view" | "categoryId">,
  title: string,
  today: string,
): CreateTaskInput {
  const input: CreateTaskInput = { title: title.trim() };
  if (widget.view === "today") input.due_date = today;
  if (widget.view === "important") input.important = true;
  if (widget.view === "category" && widget.categoryId != null) input.category_id = widget.categoryId;
  return input;
}

/** 「在主窗口打开这个列表」跳到待办页的哪里 */
export function mainWindowPath(widget: Pick<TaskWidget, "view" | "categoryId">): string {
  if (widget.view === "today") return "/tasks?filter=today";
  if (widget.view === "category" && widget.categoryId != null) {
    return `/tasks?category=${widget.categoryId}`;
  }
  return "/tasks";
}
