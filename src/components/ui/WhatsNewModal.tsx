/**
 * 更新后首次打开时弹一次「新功能」。条目和判断规则在 lib/whatsNew.ts。
 * 挂在 AppLayout（只有主窗口有），便签 / 弹出窗口不会弹。
 */
import { useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Button, Modal, theme as antdTheme } from "antd";
import { getVersion } from "@tauri-apps/api/app";
import { Sparkles } from "lucide-react";

import { useIsMobile } from "@/hooks/useIsMobile";
import { WHATS_NEW_STORAGE_KEY, pendingWhatsNew, type WhatsNewItem } from "@/lib/whatsNew";

/** 启动后稍等再弹：别和启动时的同步提示、更新检查挤在同一刻 */
const SHOW_DELAY_MS = 1500;

export function WhatsNewModal() {
  const navigate = useNavigate();
  const isMobile = useIsMobile();
  const { token } = antdTheme.useToken();
  const [items, setItems] = useState<WhatsNewItem[]>([]);
  const [version, setVersion] = useState("");
  const [open, setOpen] = useState(false);

  useEffect(() => {
    let cancelled = false;
    let timer: number | undefined;
    getVersion()
      .then((current) => {
        if (cancelled) return;
        let lastSeen: string | null = null;
        try {
          lastSeen = localStorage.getItem(WHATS_NEW_STORAGE_KEY);
        } catch {
          return; // localStorage 不可用就不弹，免得每次启动都弹
        }
        const pending = pendingWhatsNew(current, lastSeen, isMobile);
        if (pending.length === 0) {
          // 没有要看的也记一下当前版本：以后升级只弹之后的新条目
          if (lastSeen !== current) localStorage.setItem(WHATS_NEW_STORAGE_KEY, current);
          return;
        }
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
    try {
      localStorage.setItem(WHATS_NEW_STORAGE_KEY, version);
    } catch {
      // 写不进去下次还会弹，可接受
    }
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
        <Button type="primary" onClick={close}>
          知道了
        </Button>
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
