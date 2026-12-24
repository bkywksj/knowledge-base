import { useEffect, useRef, useState } from "react";
import { App as AntdApp, Checkbox, Modal } from "antd";
import { listen } from "@tauri-apps/api/event";
import {
  runSettingsSync,
  SETTINGS_SYNC_CATEGORIES,
  type SettingsDiffItem,
  type SettingsSyncPrompt,
} from "@/lib/settingsSync";

/** 同一个同步源两次设置同步的最短间隔：后台调度推送很频繁，没必要每次都读一遍远端设置文件 */
const MIN_INTERVAL_MS = 20_000;

const itemKey = (it: SettingsDiffItem) => `${it.category}:${it.id}`;

function shortTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

/**
 * 设置同步的触发 + 确认弹窗。只挂在主窗口（App.tsx）。
 *
 * 每次同步推送成功（后端 emit `sync_v1:pushed`，手动 / 后台同步都会发）后跑一次
 * {@link runSettingsSync}：本机改过的设置上传，别的设备改过的列出来让用户勾选，勾了才替换。
 */
export function SettingsSyncListener() {
  const { message } = AntdApp.useApp();
  const [prompt, setPrompt] = useState<SettingsSyncPrompt | null>(null);
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const resolveRef = useRef<((v: SettingsDiffItem[] | null) => void) | null>(null);
  const lastRunRef = useRef(new Map<number, number>());

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const ask = (p: SettingsSyncPrompt) =>
      new Promise<SettingsDiffItem[] | null>((resolve) => {
        resolveRef.current = resolve;
        setChecked(new Set(p.items.map(itemKey)));
        setPrompt(p);
      });
    listen<{ backendId: number }>("sync_v1:pushed", (e) => {
      const id = e.payload?.backendId;
      if (typeof id !== "number") return;
      const now = Date.now();
      if (now - (lastRunRef.current.get(id) ?? 0) < MIN_INTERVAL_MS) return;
      lastRunRef.current.set(id, now);
      runSettingsSync(id, ask)
        .then((r) => {
          if (r.applied > 0) message.success(`已应用 ${r.applied} 项同步来的设置`);
          for (const err of r.errors) console.warn("[settings-sync]", err);
          if (r.errors.length > 0 && r.applied > 0) message.warning(`有 ${r.errors.length} 项设置没写进去：${r.errors[0]}`, 6);
        })
        .catch((err) => console.warn("[settings-sync] 设置同步失败：", err));
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
      // 卸载时还在等用户：按「这次不用」收尾，别让 runSettingsSync 一直挂着
      resolveRef.current?.(null);
      resolveRef.current = null;
    };
  }, [message]);

  const finish = (chosen: SettingsDiffItem[] | null) => {
    resolveRef.current?.(chosen);
    resolveRef.current = null;
    setPrompt(null);
  };

  if (!prompt) return null;

  const groups = SETTINGS_SYNC_CATEGORIES.map((c) => ({
    ...c,
    items: prompt.items.filter((it) => it.category === c.key),
    source: prompt.sources.find((s) => s.category === c.key),
  })).filter((g) => g.items.length > 0);
  const allChecked = checked.size === prompt.items.length;

  return (
    <Modal
      open
      title="其它设备的设置有变化"
      width="min(560px, 94vw)"
      okText={checked.size > 0 ? `应用所选（${checked.size}）` : "应用所选"}
      okButtonProps={{ disabled: checked.size === 0 }}
      cancelText="这次不用"
      onOk={() => finish(prompt.items.filter((it) => checked.has(itemKey(it))))}
      onCancel={() => finish(null)}
      maskClosable={false}
    >
      <div style={{ fontSize: 13, opacity: 0.8, marginBottom: 10 }}>
        勾选要换成同步来的设置，没勾的保持本机不变。选「这次不用」后，这些变化不会再提示，直到对方再次修改。
      </div>
      <Checkbox
        checked={allChecked}
        indeterminate={checked.size > 0 && !allChecked}
        onChange={(e) => setChecked(e.target.checked ? new Set(prompt.items.map(itemKey)) : new Set())}
        style={{ marginBottom: 8 }}
      >
        全选
      </Checkbox>
      <div style={{ maxHeight: "50vh", overflowY: "auto", paddingRight: 4 }}>
        {groups.map((g) => (
          <div key={g.key} style={{ marginBottom: 12 }}>
            <div style={{ fontWeight: 500, marginBottom: 4 }}>
              {g.label}
              {g.source && (
                <span style={{ fontWeight: 400, fontSize: 12, opacity: 0.65, marginLeft: 8 }}>
                  来自 {g.source.device} · {shortTime(g.source.updatedAt)}
                </span>
              )}
            </div>
            {g.items.map((it) => {
              const k = itemKey(it);
              return (
                <div key={k} style={{ padding: "3px 0" }}>
                  {/* 两行排：名称一行、取值一行。取值很长（模型地址）时折行，勾选框靠顶、不被挤扁（global.css .kb-setsync-item） */}
                  <Checkbox
                    className="kb-setsync-item"
                    checked={checked.has(k)}
                    onChange={(e) => {
                      const next = new Set(checked);
                      if (e.target.checked) next.add(k);
                      else next.delete(k);
                      setChecked(next);
                    }}
                  >
                    <div>{it.label}</div>
                    <div style={{ fontSize: 12, opacity: 0.7, wordBreak: "break-all", lineHeight: 1.5 }}>
                      本机 {it.local} → {it.remote}
                    </div>
                  </Checkbox>
                </div>
              );
            })}
          </div>
        ))}
        {groups.some((g) => g.key === "aiModels") && (
          <div style={{ fontSize: 12, opacity: 0.65 }}>
            模型的 API Key 不会同步：已有的模型保留本机的 Key，新增的模型需要在「设置 → AI 模型」里填 Key 后才能用。
          </div>
        )}
      </div>
    </Modal>
  );
}
