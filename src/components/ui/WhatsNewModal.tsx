/**
 * 更新后首次打开时弹一次「新功能」。条目和判断规则在 lib/whatsNew.ts。
 * 挂在 AppLayout（只有主窗口有），便签 / 弹出窗口不会弹。
 *
 * 已读版本 / 关闭开关存在 settings.json（见 store/whatsNewPrefs.ts），不再只靠 localStorage，
 * 修复「每次启动都弹」。设置 → 启动设置 里可整体关闭。
 */
import { useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Button, Modal, theme as antdTheme } from "antd";
import { getVersion } from "@tauri-apps/api/app";
import { Sparkles } from "lucide-react";

import { useIsMobile } from "@/hooks/useIsMobile";
import { pendingWhatsNew, type WhatsNewItem } from "@/lib/whatsNew";
import { loadWhatsNewPrefs, saveWhatsNewSeen, setWhatsNewDisabled } from "@/store/whatsNewPrefs";

/** 启动后稍等再弹：别和启动时的同步提示、更新检查挤在同一刻 */
const SHOW_DELAY_MS = 1500;

/** 本次进程内已判断过：AppLayout 重新挂载（切数据目录、解锁等）不再重复弹 */
let checkedThisSession = false;

export function WhatsNewModal() {
  const navigate = useNavigate();
  const isMobile = useIsMobile();
  const { token } = antdTheme.useToken();
  const [items, setItems] = useState<WhatsNewItem[]>([]);
  const [version, setVersion] = useState("");
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (checkedThisSession) return;
    let cancelled = false;
    let timer: number | undefined;
    Promise.all([getVersion(), loadWhatsNewPrefs()])
      .then(([current, { lastSeen, disabled }]) => {
        // 标记放在这里而不是 effect 开头：StrictMode 下第一次挂载会被立刻取消
        if (cancelled || checkedThisSession) return;
        checkedThisSession = true;
        const pending = disabled ? [] : pendingWhatsNew(current, lastSeen, isMobile);
        if (pending.length === 0) {
          // 没有要看的（或已关闭）也记一下当前版本：以后升级只弹之后的新条目
          if (lastSeen !== current) void saveWhatsNewSeen(current);
          return;
        }
        // 一弹出就记为已读：哪怕用户不点按钮直接关软件，下次也不会再弹同一版本
        void saveWhatsNewSeen(current);
        setVersion(current);
        setItems(pending);
        timer = window.setTimeout(() => !cancelled && setOpen(true), SHOW_DELAY_MS);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
    // 只在启动时判断一次
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  function close() {
    setOpen(false);
    void saveWhatsNewSeen(version);
  }

  function neverShow() {
    close();
    void setWhatsNewDisabled(true);
  }

  return (
    <Modal
      open={open}
      onCancel={close}
      width={480}
      centered
      title={
        <span className="flex items-center gap-2">
          <Sparkles size={16} style={{ color: token.colorPrimary }} />
          新功能 · v{version}
        </span>
      }
      footer={
        <div className="flex items-center justify-between">
          <Button type="link" size="small" style={{ padding: 0, color: token.colorTextSecondary }} onClick={neverShow}>
            以后不再提示
          </Button>
          <Button type="primary" onClick={close}>
            知道了
          </Button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14, padding: "4px 0" }}>
        {items.map((it) => (
          <div key={it.title}>
            <div style={{ fontWeight: 600, marginBottom: 4 }}>{it.title}</div>
            <div style={{ color: token.colorTextSecondary, fontSize: 13, lineHeight: 1.7 }}>{it.desc}</div>
            {it.path && (
              <Button
                type="link"
                size="small"
                style={{ padding: 0, height: "auto", marginTop: 2 }}
                onClick={() => {
                  close();
                  navigate(it.path!);
                }}
              >
                去看看 ›
              </Button>
            )}
          </div>
        ))}
      </div>
    </Modal>
  );
}
