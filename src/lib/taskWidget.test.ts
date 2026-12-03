import { describe, expect, it } from "vitest";
import dayjs from "dayjs";
import { dueInfo, mainWindowPath, quickAddInput, widgetTitle } from "./taskWidget";

const now = dayjs("2026-12-02 10:00:00");

describe("dueInfo", () => {
  it("没有截止日期 / 日期非法 → 不显示", () => {
    expect(dueInfo(null, now)).toBeNull();
    expect(dueInfo("not-a-date", now)).toBeNull();
  });

  it("只有日期：当天 23:59:59 才算过期", () => {
    expect(dueInfo("2026-12-02", now)).toEqual({ label: "今天", tone: "today" });
    expect(dueInfo("2026-12-01", now)).toEqual({ label: "已逾期 1 天", tone: "overdue" });
    expect(dueInfo("2026-11-28", now)).toEqual({ label: "已逾期 4 天", tone: "overdue" });
  });

  it("带时间：今天到点后说「已过」，没到点显示时刻", () => {
    expect(dueInfo("2026-12-02 09:30:00", now)).toEqual({ label: "今天 09:30 已过", tone: "overdue" });
    expect(dueInfo("2026-12-02 14:30:00", now)).toEqual({ label: "今天 14:30", tone: "today" });
  });

  it("明天 / 今年 / 跨年", () => {
    expect(dueInfo("2026-12-03", now)).toEqual({ label: "明天", tone: "normal" });
    expect(dueInfo("2026-12-03 08:00:00", now)).toEqual({ label: "明天 08:00", tone: "normal" });
    expect(dueInfo("2026-12-20", now)).toEqual({ label: "12月20日", tone: "normal" });
    expect(dueInfo("2027-01-05", now)).toEqual({ label: "2027-01-05", tone: "normal" });
  });
});

describe("quickAddInput", () => {
  it("新待办带上便签的条件", () => {
    expect(quickAddInput({ view: "today", categoryId: null }, " 写周报 ", "2026-12-02")).toEqual({
      title: "写周报",
      due_date: "2026-12-02",
    });
    expect(quickAddInput({ view: "important", categoryId: null }, "a", "2026-12-02")).toEqual({
      title: "a",
      important: true,
    });
    expect(quickAddInput({ view: "category", categoryId: 7 }, "a", "2026-12-02")).toEqual({
      title: "a",
      category_id: 7,
    });
    expect(quickAddInput({ view: "todo", categoryId: null }, "a", "2026-12-02")).toEqual({ title: "a" });
  });
});

describe("widgetTitle / mainWindowPath", () => {
  it("标题和主窗口路径", () => {
    expect(widgetTitle("today")).toBe("今天");
    expect(widgetTitle("category", "工作")).toBe("工作");
    expect(widgetTitle("category", null)).toBe("分类已删除");
    expect(mainWindowPath({ view: "today", categoryId: null })).toBe("/tasks?filter=today");
    expect(mainWindowPath({ view: "category", categoryId: 3 })).toBe("/tasks?category=3");
    expect(mainWindowPath({ view: "important", categoryId: null })).toBe("/tasks");
  });
});
