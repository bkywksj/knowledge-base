/**
 * 待办页顶栏「贴到桌面」：选一个列表（今天 / 重要 / 全部未完成 / 当前分类）+ 颜色，
 * 在桌面上开一张待办便签（Rust services::task_widget）。
 * 同一个列表已经贴过时后端直接把那张调到前面，不重复创建。仅桌面端渲染。
 */
import { useState } from "react";
import { App as AntdApp, Button, Popover } from "antd";
import { Check, StickyNote } from "lucide-react";

import { taskWidgetApi } from "@/lib/api";
import { WIDGET_COLOR_OPTIONS, WIDGET_PALETTES, WIDGET_VIEW_LABELS } from "@/lib/taskWidget";
import type { TaskCategory, TaskWidgetColor, TaskWidgetView } from "@/types";

interface Props {
  /** 待办页当前选中的分类（侧栏点了某分类时）；有就多一个「当前分类」选项并默认选它 */
  currentCategory: TaskCategory | null;
}

type Choice = Exclude<TaskWidgetView, "category"> | "category";

export function PinToDesktopButton({ currentCategory }: Props) {
  const { message } = AntdApp.useApp();
  const [open, setOpen] = useState(false);
  const [choice, setChoice] = useState<Choice>("today");
  const [color, setColor] = useState<TaskWidgetColor>("yellow");
  const [busy, setBusy] = useState(false);

  function onOpenChange(next: boolean) {
    // 每次打开按当前所在的列表给默认选项：在某分类里就选它，否则「今天」
    if (next) setChoice(currentCategory ? "category" : "today");
    setOpen(next);
  }

  async function pin() {
    setBusy(true);
    try {
      await taskWidgetApi.create(choice, choice === "category" ? currentCategory?.id : null, color);
      message.success("已贴到桌面，可以拖到合适的位置");
      setOpen(false);
    } catch (e) {
      message.error(`贴到桌面失败：${e}`);
    } finally {
      setBusy(false);
    }
  }

  const options: { value: Choice; label: string }[] = [
    ...(currentCategory ? [{ value: "category" as const, label: `当前分类：${currentCategory.name}` }] : []),
    ...(Object.entries(WIDGET_VIEW_LABELS) as [Choice, string][]).map(([value, label]) => ({ value, label })),
  ];

  const content = (
    <div style={{ width: 260, display: "flex", flexDirection: "column", gap: 10 }}>
      <strong style={{ fontSize: 14 }}>把哪个列表贴到桌面？</strong>
      <div role="radiogroup" aria-label="选择列表" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        {options.map((o) => {
          const on = choice === o.value;
          return (
            <button
              key={o.value}
              type="button"
              role="radio"
              aria-checked={on}
              onClick={() => setChoice(o.value)}
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                padding: "8px 10px",
                borderRadius: 6,
                cursor: "pointer",
                textAlign: "left",
                border: `1px solid ${on ? "var(--ant-color-primary, #6c5ce7)" : "var(--ant-color-border, #e4e2ec)"}`,
                background: on ? "var(--ant-color-primary-bg, #f6f4ff)" : "transparent",
                color: "inherit",
              }}
            >
              <span className="truncate">{o.label}</span>
              {on && <Check size={14} />}
            </button>
          );
        })}
      </div>
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <span style={{ fontSize: 12, color: "var(--ant-color-text-secondary)" }}>颜色</span>
        {WIDGET_COLOR_OPTIONS.map((c) => (
          <button
            key={c.value}
            type="button"
            aria-label={c.label}
            aria-pressed={color === c.value}
            title={c.label}
            onClick={() => setColor(c.value)}
            style={{
              width: 20,
              height: 20,
              borderRadius: 10,
              cursor: "pointer",
              background: WIDGET_PALETTES[c.value].head,
              border: `1px solid ${WIDGET_PALETTES[c.value].border}`,
              outline: color === c.value ? "2px solid var(--ant-color-primary, #6c5ce7)" : "none",
              outlineOffset: 2,
            }}
          />
        ))}
      </div>
      <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
        <Button onClick={() => setOpen(false)}>取消</Button>
        <Button type="primary" loading={busy} onClick={() => void pin()}>
          贴到桌面
        </Button>
      </div>
      <span style={{ fontSize: 12, color: "var(--ant-color-text-tertiary)", lineHeight: 1.6 }}>
        同一个列表已经贴过时，会直接把那张便签调到前面。托盘菜单可以一次显示 / 收起全部便签。
      </span>
    </div>
  );

  return (
    <Popover
      trigger="click"
      placement="bottomRight"
      arrow={false}
      open={open}
      onOpenChange={onOpenChange}
      content={content}
    >
      <Button className="kb-bar-btn" icon={<StickyNote size={14} />} title="把待办列表贴到桌面，像便签一样常驻">
        贴到桌面
      </Button>
    </Popover>
  );
}
