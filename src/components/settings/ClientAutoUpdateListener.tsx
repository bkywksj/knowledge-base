import { useEffect, useState } from "react";
import { App as AntdApp, Button, Modal, Tag, Typography } from "antd";
import { aiClientApi } from "@/lib/api";
import type { GuidanceOutdated } from "@/types";

const { Text } = Typography;

/** 设置页之外改写了规则时广播，让设置页的实例列表（CliInstancesPanel）重新拉状态 */
export const GUIDANCE_UPDATED_EVENT = "kb:guidance-updated";

/** 用户对哪一版规则点过「稍后」（存规则签名；规则再变签名就变，会重新提示） */
const DISMISSED_KEY = "kb.mcp.guidanceNoticeDismissed";

/** 启动后等多久再检查：避开启动拥挤期，也让更新提示等其它弹窗先出来 */
const CHECK_DELAY_MS = 4000;

/**
 * 本进程里这次提示是否已了结（无需提示 / 检测失败 / 用户已表态）。
 * 放模块级：锁屏会卸载主界面，解锁后重新挂载不该把处理过的提示再弹一遍；
 * 提示开着时被锁屏打断（用户还没表态）不算了结，解锁后照常再检测。
 */
let settled = false;

function instanceLabel(i: GuidanceOutdated) {
  return i.isGlobal ? "默认（全局）" : `智码实例 ${i.instanceNumber}`;
}

/**
 * 启动时检查外部 AI 客户端（只挂在主窗口、应用锁里面，仅桌面端）：
 * - kb-mcp 路径失效（重装到别的目录）→ 后端已静默改成当前路径，这里提示一句；
 * - 已接入实例的 CLAUDE.md / AGENTS.md 知识库规则过期 → 弹窗问「全部更新 / 稍后」，不静默改写。
 *   「稍后」记下当前规则签名，同一版规则不再打扰。没接入的实例后端不会列出。
 */
export function ClientAutoUpdateListener() {
  const { message } = AntdApp.useApp();
  const [items, setItems] = useState<GuidanceOutdated[]>([]);
  const [signature, setSignature] = useState("");
  const [open, setOpen] = useState(false);
  const [applying, setApplying] = useState(false);

  useEffect(() => {
    // 移动端没有外部 AI 客户端可接
    if (settled || /Android|iPhone|iPad|iPod/i.test(navigator.userAgent || "")) return;
    let disposed = false;
    const timer = window.setTimeout(() => {
      aiClientApi
        .autoUpdate()
        .then((r) => {
          if (disposed) return;
          if (r.commands.length > 0) {
            message.info(`已修正 ${r.commands.length} 处知识库 MCP 程序路径（重启对应客户端后生效）`, 6);
          }
          if (r.outdated.length > 0 && localStorage.getItem(DISMISSED_KEY) !== r.signature) {
            setItems(r.outdated);
            setSignature(r.signature);
            setOpen(true);
          } else {
            settled = true;
          }
        })
        .catch((e) => {
          // 锦上添花的检查，失败不打断启动，本次运行不再重试
          console.warn("[mcp] 启动检查外部客户端失败", e);
          if (!disposed) settled = true;
        });
    }, CHECK_DELAY_MS);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
    };
  }, [message]);

  /** 逐个写入最新规则；单个失败不影响其余，失败的留在列表里可重试 */
  async function applyAll() {
    setApplying(true);
    const failed: GuidanceOutdated[] = [];
    let lastError = "";
    for (const item of items) {
      try {
        await aiClientApi.applyGuidance(item.kind, item.configPath);
      } catch (e) {
        failed.push(item);
        lastError = String(e);
      }
    }
    setApplying(false);
    const done = items.length - failed.length;
    if (done > 0) window.dispatchEvent(new CustomEvent(GUIDANCE_UPDATED_EVENT));
    if (failed.length === 0) {
      message.success(`已更新 ${done} 处知识库规则（重启对应客户端后生效）`);
      settled = true;
      setOpen(false);
    } else {
      message.error(`更新了 ${done} 处，${failed.length} 处失败：${lastError}`, 8);
      setItems(failed);
    }
  }

  function later() {
    localStorage.setItem(DISMISSED_KEY, signature);
    settled = true;
    setOpen(false);
  }

  return (
    <Modal
      open={open}
      title="知识库规则有新版本"
      width={640}
      maskClosable={false}
      closable={!applying}
      keyboard={!applying}
      onCancel={applying ? undefined : later}
      footer={[
        <Button key="later" onClick={later} disabled={applying}>
          稍后
        </Button>,
        <Button key="apply" type="primary" loading={applying} onClick={() => void applyAll()}>
          全部更新
        </Button>,
      ]}
    >
      <p style={{ marginTop: 4 }}>
        下面这些已接入知识库的 AI 客户端，CLAUDE.md / AGENTS.md 里的知识库规则还是旧版。更新后 AI 会按新规则使用知识库。
      </p>
      <div
        style={{
          border: "1px solid var(--ant-color-border-secondary)",
          borderRadius: 6,
          maxHeight: 280,
          overflow: "auto",
        }}
      >
        {items.map((item) => (
          <div
            key={item.guidancePath}
            style={{
              display: "flex",
              alignItems: "center",
              gap: 8,
              padding: "8px 12px",
              borderBottom: "1px solid var(--ant-color-border-secondary)",
              minWidth: 0,
            }}
          >
            <Tag color={item.kind === "claude_code" ? "purple" : "blue"} style={{ margin: 0 }}>
              {item.kind === "claude_code" ? "Claude Code" : "Codex"}
            </Tag>
            <Text style={{ fontSize: 12, flexShrink: 0 }}>{instanceLabel(item)}</Text>
            <Text
              type="secondary"
              ellipsis={{ tooltip: item.guidancePath }}
              style={{ fontSize: 11, fontFamily: "monospace", minWidth: 0 }}
            >
              {item.guidancePath}
            </Text>
          </div>
        ))}
      </div>
      <Text type="secondary" style={{ display: "block", fontSize: 12, marginTop: 10 }}>
        只替换文件里知识库那一段（带标记的区块），你自己写的内容不动，改之前会在同目录留备份（.kb.bak）。
        点「稍后」这一版不再提醒，也可以随时到「设置 → MCP 服务器」逐个更新。
      </Text>
    </Modal>
  );
}
