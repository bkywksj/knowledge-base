import { useCallback, useEffect, useState } from "react";
import {
  Alert,
  App as AntdApp,
  Button,
  InputNumber,
  Popconfirm,
  Select,
  Space,
  Switch,
  Tag,
  Typography,
  theme as antdTheme,
} from "antd";
import { ReloadOutlined } from "@ant-design/icons";
import QRCode from "qrcode";
import { lanSyncApi } from "@/lib/api";
import type { LanClient, LanInterface, LanSyncStatus } from "@/types";
import { relativeTime } from "@/lib/utils";

const { Text, Paragraph } = Typography;

/** 网卡下拉里「自动」选项的值（网卡名不会以 \u0000 开头，不会撞名） */
const AUTO_IFACE = "\u0000auto";

/** 一块网卡可能有多个 IPv4，下拉里按网卡名合并成一项（保持后端给的推荐顺序） */
function groupByName(list: LanInterface[]) {
  const map = new Map<string, { name: string; ips: string[]; isVirtual: boolean; isPrivate: boolean }>();
  for (const i of list) {
    const g = map.get(i.name);
    if (g) {
      g.ips.push(i.ip);
      g.isPrivate ||= i.isPrivate;
    } else {
      map.set(i.name, { name: i.name, ips: [i.ip], isVirtual: i.isVirtual, isPrivate: i.isPrivate });
    }
  }
  return [...map.values()];
}

/**
 * 局域网同步（手机 ↔ 本机）设置区。方案见 docs/tasks/lan-sync-tasks.md。
 *
 * 用户场景：在家用电脑记、外出用手机记，回家连同一个 Wi-Fi 同步一下，不经任何云端。
 * - 开启后电脑监听局域网端口，并自动建一个「局域网同步（本机中转）」同步源把笔记同步进中转库
 * - 二维码里带地址 / 证书指纹 / 配对令牌，手机扫码即配对；令牌只在这里渲染成二维码，不显示明文
 * - 「重新生成配对码」= 所有已配对设备失效，丢了手机或想踢掉某台设备时用
 */
export function LanSyncSection() {
  const { message } = AntdApp.useApp();
  const { token } = antdTheme.useToken();
  const [status, setStatus] = useState<LanSyncStatus | null>(null);
  const [port, setPort] = useState<number>(47321);
  const [busy, setBusy] = useState(false);
  const [qr, setQr] = useState<string | null>(null);
  // 重新生成配对码后地址 / 端口都没变，靠它触发二维码重画
  const [qrNonce, setQrNonce] = useState(0);

  const refresh = useCallback(async () => {
    try {
      const s = await lanSyncApi.status();
      setStatus(s);
      setPort(s.port);
    } catch (e) {
      message.error(`读取局域网同步状态失败：${e}`);
    }
  }, [message]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // 服务开着时定时刷新「已配对设备」和同步状态：手机扫码后一连上这里就能看到，不用切页面。
  // 只更新这几项，端口输入框里没保存的改动不被冲掉
  const running0 = !!status?.running;
  useEffect(() => {
    if (!running0) return;
    const t = window.setInterval(() => {
      lanSyncApi
        .status()
        .then((s) =>
          setStatus((prev) =>
            prev ? { ...prev, clients: s.clients, lastClientSync: s.lastClientSync, hostLastError: s.hostLastError } : s,
          ),
        )
        .catch(() => {});
    }, 5000);
    return () => window.clearInterval(t);
  }, [running0]);

  // 服务在跑才生成二维码；地址 / 端口变了或重新生成配对码后重画（定时刷新设备列表不重画）
  const qrKey = status?.running ? `${status.hosts.join(",")}|${status.port}|${qrNonce}` : "";
  useEffect(() => {
    if (!status?.running) {
      setQr(null);
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const payload = await lanSyncApi.pairingPayload();
        const url = await QRCode.toDataURL(payload, { margin: 1, width: 220, errorCorrectionLevel: "M" });
        if (!cancelled) setQr(url);
      } catch (e) {
        if (!cancelled) message.error(`生成配对二维码失败：${e}`);
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [qrKey, message]);

  async function handleToggle(on: boolean) {
    setBusy(true);
    try {
      setStatus(on ? await lanSyncApi.enable(port) : await lanSyncApi.disable());
      if (on) message.success("局域网同步已开启");
    } catch (e) {
      message.error(`${on ? "开启" : "关闭"}失败：${e}`);
      void refresh();
    } finally {
      setBusy(false);
    }
  }

  async function handleSelectIface(name: string | null) {
    setBusy(true);
    try {
      const s = await lanSyncApi.setInterface(name);
      setStatus(s);
      if (s.running) message.success("已切换网卡，请在手机上重新扫一次二维码");
    } catch (e) {
      message.error(`切换网卡失败：${e}`);
    } finally {
      setBusy(false);
    }
  }

  async function handleResetPairing() {
    setBusy(true);
    try {
      setStatus(await lanSyncApi.resetPairing());
      setQrNonce((n) => n + 1);
      message.success("已重新生成配对码，之前配对的设备需要重新扫码");
    } catch (e) {
      message.error(`重新生成失败：${e}`);
    } finally {
      setBusy(false);
    }
  }

  async function handleForget(c: LanClient) {
    setBusy(true);
    try {
      setStatus(await lanSyncApi.forgetClient(c.name, c.ip));
    } catch (e) {
      message.error(`移除失败：${e}`);
    } finally {
      setBusy(false);
    }
  }

  if (!status) return null;
  const running = status.running;

  return (
    <div>
      <Paragraph type="secondary" style={{ fontSize: 12, marginBottom: 12 }}>
        在家里让手机和这台电脑直接同步，数据不经过任何云端。需要电脑开着知识库，两台设备连同一个 Wi-Fi。
        传输全程加密，只有扫过这台电脑二维码的设备才能连上。
      </Paragraph>

      <div className="flex items-center justify-between py-1">
        <Space>
          <Text>开启局域网同步</Text>
          {running ? <Tag color="success">运行中</Tag> : status.enabled ? <Tag color="warning">未运行</Tag> : null}
        </Space>
        <Switch checked={running} loading={busy} onChange={(v) => void handleToggle(v)} />
      </div>

      <div className="flex items-center justify-between py-1">
        <Text>端口</Text>
        <InputNumber
          min={1024}
          max={65535}
          value={port}
          disabled={running || busy}
          onChange={(v) => v && setPort(v)}
          style={{ width: 120 }}
        />
      </div>

      <div className="flex items-center justify-between py-1">
        <Text>网卡</Text>
        <Select<string>
          value={status.selectedIface ?? AUTO_IFACE}
          disabled={busy}
          onChange={(v) => void handleSelectIface(v === AUTO_IFACE ? null : v)}
          // 展开时重新取网卡列表（刚插上网线 / 开了热点）；只更新 status，不动用户正在改的端口
          onOpenChange={(open) => {
            if (open) void lanSyncApi.status().then(setStatus).catch(() => {});
          }}
          style={{ width: 320 }}
          popupMatchSelectWidth={false}
          options={[
            { value: AUTO_IFACE, label: "自动（推荐）" },
            ...groupByName(status.interfaces).map((i) => ({
              value: i.name,
              label: (
                <span>
                  {i.name} · {i.ips.join("、")}
                  {i.isVirtual && (
                    <Tag className="ml-1" variant="filled">
                      虚拟
                    </Tag>
                  )}
                  {!i.isPrivate && (
                    <Tag className="ml-1" variant="filled" color="orange">
                      非局域网段
                    </Tag>
                  )}
                </span>
              ),
            })),
            // 选过的网卡暂时不在（拔了网线等）：仍显示在下拉里，用户看得到当前选择
            ...(status.selectedIface && status.selectedIfaceMissing
              ? [{ value: status.selectedIface, label: `${status.selectedIface}（未连接）` }]
              : []),
          ]}
        />
      </div>
      <Paragraph type="secondary" style={{ fontSize: 12, margin: "0 0 4px" }}>
        电脑装了虚拟机、VPN、WSL 或有多块网卡时，手机可能连错地址，可以在这里指定和手机在同一个 Wi-Fi 的那块网卡。
        换了网卡后，手机要重新扫一次二维码。
      </Paragraph>
      {status.selectedIfaceMissing && (
        <Alert
          type="warning"
          showIcon
          className="mt-1"
          title={`指定的网卡「${status.selectedIface}」现在没有连接，暂时按自动选择地址`}
        />
      )}

      {status.enabled && !running && (
        <Alert
          type="warning"
          showIcon
          className="mt-2"
          title="已开启但服务没在运行（多半是端口被占用），换个端口再打开试试"
        />
      )}

      {running && (
        <>
          <div className="mt-3 flex gap-4" style={{ alignItems: "flex-start" }}>
            <div
              style={{
                width: 220,
                height: 220,
                flexShrink: 0,
                borderRadius: 8,
                background: "#fff",
                border: `1px solid ${token.colorBorderSecondary}`,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              {qr ? <img src={qr} alt="局域网同步配对二维码" width={210} height={210} /> : <Text type="secondary">生成中…</Text>}
            </div>
            <div className="min-w-0 flex-1" style={{ fontSize: 13, lineHeight: 1.9 }}>
              <div>
                <Text type="secondary">本机：</Text>
                {status.deviceName}
              </div>
              <div>
                <Text type="secondary">地址：</Text>
                {status.hosts.length ? (
                  status.hosts.map((h) => (
                    <Text key={h} code>
                      {h}:{status.port}
                    </Text>
                  ))
                ) : (
                  <Text type="warning">没获取到本机局域网地址，请确认电脑已连上 Wi-Fi 或网线</Text>
                )}
              </div>
              {status.fingerprint && (
                <div>
                  <Text type="secondary">证书指纹：</Text>
                  <Text code style={{ fontSize: 11 }} title={status.fingerprint}>
                    {status.fingerprint.slice(0, 23)}…
                  </Text>
                </div>
              )}
              <Popconfirm
                title="重新生成配对码？"
                description="之前扫码配对过的设备都会失效，需要重新扫码。"
                okText="重新生成"
                cancelText="取消"
                onConfirm={() => void handleResetPairing()}
              >
                <Button size="small" icon={<ReloadOutlined />} disabled={busy} className="mt-1">
                  重新生成配对码
                </Button>
              </Popconfirm>
            </div>
          </div>

          <div className="mt-3" style={{ fontSize: 13 }}>
            <Text type="secondary">最近一次收到手机的改动：</Text>
            {status.lastClientSync ? relativeTime(status.lastClientSync) : <Text type="secondary">还没有</Text>}
          </div>
          <ClientList clients={status.clients} busy={busy} onForget={(c) => void handleForget(c)} />
          {status.hostLastError && (
            <Alert
              type="error"
              showIcon
              className="mt-2"
              title="把手机的改动合并到本机时出错"
              description={status.hostLastError}
            />
          )}

          <Alert
            type="info"
            showIcon
            className="mt-4"
            title="手机上怎么连"
            description={
              <ol className="m-0 pl-4">
                <li>手机和这台电脑连同一个 Wi-Fi。</li>
                <li>手机知识库：我的 → 云端同步 → 右上角「+」→ 类型选「局域网」→ 扫描上面的二维码 → 保存。</li>
                <li>之后在手机上点「一键同步」；手机的改动会立即合并进这台电脑。</li>
              </ol>
            }
          />
          <Alert
            type="warning"
            showIcon
            className="mt-3"
            title="连不上时先看这几项"
            description={
              <ul className="m-0 pl-4">
                <li>Windows 首次开启会弹防火墙询问，要允许「专用网络」；点过「取消」的话去 Windows 防火墙里放行知识库。</li>
                <li>电脑睡眠或关掉知识库时手机连不上；电脑换了 Wi-Fi 后地址会变，在手机上重新扫一次码。</li>
                <li>二维码等同于这台电脑的访问凭据，不要截图发给别人；泄露了就点「重新生成配对码」。</li>
                <li>
                  电脑上的笔记由同步源「局域网同步（本机中转）」每 5 分钟同步进中转库，也可以在「多端实时同步」里手动同步它。
                </li>
              </ul>
            }
          />
        </>
      )}
    </div>
  );
}

/**
 * 已配对设备：扫码后来同步过（或测试过连接）的设备，最近连接的在前。
 * 令牌是所有设备共用的，这里只是「谁来过」的记录：移除只是不再显示，要让设备连不上得重新生成配对码
 */
function ClientList({
  clients,
  busy,
  onForget,
}: {
  clients: LanClient[];
  busy: boolean;
  onForget: (c: LanClient) => void;
}) {
  return (
    <div className="mt-3" style={{ fontSize: 13 }}>
      <Text type="secondary">已配对设备：</Text>
      {clients.length === 0 ? (
        <Text type="secondary">还没有设备连过来。手机扫码保存后点一次「测试」或「一键同步」就会出现在这里</Text>
      ) : (
        <div className="mt-1 flex flex-col gap-1">
          {clients.map((c) => (
            <div key={`${c.name}|${c.ip}`} className="flex items-center gap-2">
              <span style={{ fontWeight: 500 }}>{c.name || "未知设备（旧版本）"}</span>
              <Text type="secondary" style={{ fontSize: 12 }}>
                {c.ip} · 最近连接 {relativeTime(c.lastSeen)}
              </Text>
              <Popconfirm
                title="从列表里移除？"
                description="只是不再显示，这台设备仍能同步；要让它连不上，请点「重新生成配对码」。"
                okText="移除"
                cancelText="取消"
                onConfirm={() => onForget(c)}
              >
                <Button type="link" size="small" disabled={busy} style={{ padding: 0, height: "auto" }}>
                  移除
                </Button>
              </Popconfirm>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
