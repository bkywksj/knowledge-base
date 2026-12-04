import { useCallback, useEffect, useState } from "react";
import { Tooltip, App as AntdApp } from "antd";
import { ArrowDownUp } from "lucide-react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { syncV1Api } from "@/lib/api";
import { confirmHeldDeletions } from "@/lib/syncGuards";
import type { SyncBackend } from "@/types";
import { relativeTime } from "@/lib/utils";

/**
 * Header 右上角的"立即增量同步"按钮。
 * - hover：Tooltip 展示最近一次 push / pull 时间（取所有 enabled backend 中最近的）
 * - click：对所有 enabled backend 串行 pull → push（与后台 scheduler 一致），完成后刷新时间
 *
 * 没配置 backend 时按钮 disabled + Tooltip 引导去设置页配置。
 */
export function SyncStatusButton() {
  const { message, modal } = AntdApp.useApp();
  const [backends, setBackends] = useState<SyncBackend[]>([]);
  const [syncing, setSyncing] = useState(false);

  const loadBackends = useCallback(async () => {
    try {
      const list = await syncV1Api.listBackends();
      setBackends(list);
    } catch {
      // 后端 schema 还没就绪等少见场景，按钮维持 disabled 即可，不打扰用户
    }
  }, []);

  useEffect(() => {
    loadBackends();
    // 后台 scheduler 跑完会 emit 'sync_v1:auto-triggered'，此时刷新时间显示
    let unlisten: UnlistenFn | null = null;
    listen("sync_v1:auto-triggered", () => {
      loadBackends();
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, [loadBackends]);

  /** 取所有 enabled backend 中最近的 push/pull 时间 */
  const enabled = backends.filter((b) => b.enabled);
  const latestPush = pickLatest(enabled.map((b) => b.lastPushTs));
  const latestPull = pickLatest(enabled.map((b) => b.lastPullTs));

  const handleClick = useCallback(async () => {
    if (syncing) return;
    if (enabled.length === 0) {
      message.info("请先在设置 → 同步 中配置后端");
      return;
    }
    setSyncing(true);
    let okCount = 0;
    const errs: string[] = [];
    // 拉 / 推本身没抛异常，但结果里有单项失败（如大视频上传失败、本机附件缺失）。
    // 以前只看异常，这类情况也提示「同步完成」，用户以为视频已经传上去了。
    const itemErrs: string[] = [];
    for (const b of enabled) {
      try {
        let r = await syncV1Api.pull(b.id);
        // 远端要求批量删除被暂停：问一次；不删也照常推送（推送不会把这些笔记删掉）
        if (await confirmHeldDeletions(modal.confirm, r)) {
          r = await syncV1Api.pull(b.id, true);
        }
        const p = await syncV1Api.push(b.id);
        for (const e of [...r.errors, ...p.errors]) itemErrs.push(`${b.name}: ${e}`);
        okCount++;
      } catch (e) {
        errs.push(`${b.name}: ${e}`);
      }
    }
    setSyncing(false);
    await loadBackends();
    if (errs.length === 0 && itemErrs.length > 0) {
      for (const e of itemErrs) console.warn("[sync] 未同步项：", e);
      const more = itemErrs.length > 1 ? `（共 ${itemErrs.length} 项）` : "";
      message.warning(`同步完成，但有内容没同步上去：${itemErrs[0]}${more}`, 8);
    } else if (errs.length === 0) {
      message.success(`同步完成（${okCount} 个后端）`);
    } else if (okCount > 0) {
      message.warning(`部分成功：成功 ${okCount}，失败 ${errs.length}\n${errs.join("；")}`);
    } else {
      message.error(`同步失败：${errs.join("；")}`);
    }
  }, [syncing, enabled, loadBackends, message]);

  const tooltipTitle = (
    <div style={{ minWidth: 180 }}>
      <div>
        最近推送：
        {latestPush ? `${relativeTime(latestPush)}（${latestPush.slice(0, 16)}）` : "—"}
      </div>
      <div>
        最近拉取：
        {latestPull ? `${relativeTime(latestPull)}（${latestPull.slice(0, 16)}）` : "—"}
      </div>
      <div style={{ marginTop: 4, opacity: 0.7, fontSize: 12 }}>
        {enabled.length === 0 ? "未配置后端，点击去配置" : "点击立即同步"}
      </div>
    </div>
  );

  return (
    <Tooltip title={tooltipTitle} placement="bottom">
      {/* v4 原型 .sync：「● 已同步」文字胶囊——一眼看出有没有在同步，比单个图标信息量大 */}
      <button
        type="button"
        className={`kb-sync${syncing ? " is-busy" : enabled.length === 0 ? " is-off" : ""}`}
        onClick={handleClick}
        disabled={syncing}
      >
        {syncing ? (
          <ArrowDownUp size={13} className="kb-update-float" />
        ) : (
          <i className="kb-sync-dot" />
        )}
        <span>{syncing ? "同步中" : enabled.length === 0 ? "未同步" : "已同步"}</span>
      </button>
    </Tooltip>
  );
}

/** 字符串时间数组中取最近的；忽略 null/空串 */
function pickLatest(times: (string | null)[]): string | null {
  let best: string | null = null;
  for (const t of times) {
    if (!t) continue;
    if (!best || t > best) best = t;
  }
  return best;
}
