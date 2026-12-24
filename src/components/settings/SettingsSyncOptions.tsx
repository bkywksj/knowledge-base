import { useEffect, useState } from "react";
import { App as AntdApp, Checkbox } from "antd";
import {
  loadEnabledCategories,
  saveEnabledCategories,
  SETTINGS_SYNC_CATEGORIES,
  type SettingsSyncCategory,
} from "@/lib/settingsSync";

/**
 * 「同步哪些设置」勾选（电脑端同步设置页、手机端云端同步页共用）。
 * 每台设备各自勾，存本机 app_config，不跟着同步。
 */
export function SettingsSyncOptions({ compact = false }: { compact?: boolean }) {
  const { message } = AntdApp.useApp();
  const [enabled, setEnabled] = useState<Set<SettingsSyncCategory> | null>(null);

  useEffect(() => {
    void loadEnabledCategories().then((cats) => setEnabled(new Set(cats)));
  }, []);

  const toggle = async (key: SettingsSyncCategory, on: boolean) => {
    if (!enabled) return;
    const next = new Set(enabled);
    if (on) next.add(key);
    else next.delete(key);
    setEnabled(next);
    try {
      await saveEnabledCategories(SETTINGS_SYNC_CATEGORIES.map((c) => c.key).filter((k) => next.has(k)));
    } catch (e) {
      message.error(`保存失败：${e}`);
      setEnabled(enabled);
    }
  };

  return (
    <div>
      <div style={{ fontSize: compact ? 15 : 13, fontWeight: 500, marginBottom: 4 }}>同步设置</div>
      <div style={{ fontSize: 12, opacity: 0.65, marginBottom: 8, lineHeight: 1.6 }}>
        勾选的设置会跟着同步。别的设备改过时，下次同步会先列出变化，你确认后才替换本机设置。
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: compact ? 10 : 6 }}>
        {SETTINGS_SYNC_CATEGORIES.map((c) => (
          <Checkbox
            key={c.key}
            className="kb-setsync-item"
            disabled={!enabled}
            checked={enabled?.has(c.key) ?? false}
            onChange={(e) => void toggle(c.key, e.target.checked)}
          >
            {c.label}
            <span style={{ fontSize: 12, opacity: 0.6, marginLeft: 8 }}>{c.desc}</span>
          </Checkbox>
        ))}
      </div>
    </div>
  );
}
