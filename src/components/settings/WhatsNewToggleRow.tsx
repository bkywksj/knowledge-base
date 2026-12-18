/**
 * 设置 → 启动设置：「更新后显示新功能介绍」开关。
 * 关掉后升级也不再弹「新功能」弹窗（偏好存 settings.json，见 store/whatsNewPrefs.ts）。
 */
import { useEffect, useState } from "react";
import { Switch, Typography } from "antd";

import { loadWhatsNewPrefs, setWhatsNewDisabled } from "@/store/whatsNewPrefs";

const { Text } = Typography;

export function WhatsNewToggleRow() {
  const [enabled, setEnabled] = useState(true);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let alive = true;
    loadWhatsNewPrefs()
      .then((p) => alive && setEnabled(!p.disabled))
      .finally(() => alive && setLoading(false));
    return () => {
      alive = false;
    };
  }, []);

  async function onChange(on: boolean) {
    setEnabled(on);
    await setWhatsNewDisabled(!on);
  }

  return (
    <div
      className="flex items-center justify-between py-1 mt-2"
      style={{ borderTop: "1px solid var(--ant-color-border-secondary, #f0f0f0)", paddingTop: 12 }}
    >
      <div>
        <div>更新后显示新功能介绍</div>
        <Text type="secondary" style={{ fontSize: 12 }}>
          升级到新版本后首次启动时弹一次「新功能」说明；关闭后不再弹出
        </Text>
      </div>
      <Switch checked={enabled} loading={loading} onChange={(v) => void onChange(v)} />
    </div>
  );
}
