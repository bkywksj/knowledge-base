import { useEffect } from "react";
import { App as AntdApp } from "antd";
import { aiClientApi } from "@/lib/api";

/**
 * 启动时跑一次外部 AI 客户端的自动维护（只挂在主窗口，仅桌面端）：
 * - 已接入的 Claude Code / Codex 实例里，CLAUDE.md / AGENTS.md 的知识库规则过期了 → 更新那一段；
 * - 客户端配置里 kb-mcp 的路径失效了（重装到别的目录）→ 改成当前路径。
 *
 * 没接入的实例一律不碰，改之前后端都会留备份。有改动才提示一句，没改动静默。
 */
export function ClientAutoUpdateListener() {
  const { message } = AntdApp.useApp();

  useEffect(() => {
    // 移动端没有外部 AI 客户端可接
    if (/Android|iPhone|iPad|iPod/i.test(navigator.userAgent || "")) return;
    let cancelled = false;
    // 稍等再跑：不和启动时的同步、索引抢磁盘
    const timer = window.setTimeout(() => {
      aiClientApi
        .autoUpdate()
        .then((r) => {
          if (cancelled) return;
          const parts: string[] = [];
          if (r.guidance.length > 0) parts.push(`${r.guidance.length} 个 AI 客户端实例的知识库规则已更新`);
          if (r.commands.length > 0) parts.push(`${r.commands.length} 处 MCP 程序路径已修正`);
          if (parts.length > 0) message.info(`${parts.join("，")}（重启对应客户端后生效）`, 6);
        })
        .catch((e) => console.warn("[mcp] 启动自动更新失败", e));
    }, 3000);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [message]);

  return null;
}
