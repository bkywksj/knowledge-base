import { useEffect, useState, useCallback, useRef } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import {
  CloudUpload,
  CloudDownload,
  Plus,
  Plug,
  Trash2,
  CheckCircle2,
  AlertCircle,
  Pencil,
  Share2,
  Download,
  RefreshCw,
  Smartphone,
  ChevronRight,
} from "lucide-react";
import { ShareConfigModal } from "@/components/config-share/ShareConfigModal";
import { ImportConfigModal } from "@/components/config-share/ImportConfigModal";
import { ConflictResolveModal } from "@/components/settings/ConflictResolveModal";
import { SettingsSyncOptions } from "@/components/settings/SettingsSyncOptions";
import { exportSyncBackend, type Envelope } from "@/lib/configShare";
import { Modal, Form, Input, Segmented, message } from "antd";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { syncV1Api } from "@/lib/api";
import { listUserSyncBackends } from "@/lib/mobileSyncBackends";
import { confirmHeldDeletions } from "@/lib/syncGuards";
import { notifySystem } from "@/lib/notify";
import { useAppStore } from "@/store";
import type {
  SyncBackend,
  SyncBackendKind,
  SyncPullResult,
  SyncV1ProgressEvent,
  WebDavConfig,
} from "@/types";
import { relativeTime } from "@/lib/utils";
import { findSamePairing, lanAddress, uniqueLanName } from "@/lib/lanBackend";
import { MNavBar } from "@/components/mobile/primitives";
import { QrScanner } from "@/components/mobile/QrScanner";
import { MobileLanHostSheet } from "@/components/mobile/MobileLanHostSheet";

/**
 * 移动端云端同步管理（v4 样式，交互同原版；支持 WebDAV、S3 与局域网直连电脑）
 *
 * 路由 /sync —— 移动端独立路由（不在 LayoutSwitch 子路由下）
 *
 * 功能：
 * - 列出所有 V1 同步后端 + 上次推送/拉取时间 + 启用状态
 * - 每个后端单独的 推送 / 拉取 / 测试 / 编辑 / 删除 操作
 * - 新增 / 编辑 backend：仅支持 WebDAV（移动端 S3 已被 cfg gate 掉）
 *
 * 桌面端零影响：MobileSync 只通过 /sync 路由触达，且桌面端入口在 settings/SyncSettings 里走另一套。
 */

/**
 * 拉取结果里"需要用户知道"的问题：后端放进 errors 的原因（远端没数据 / 版本不符 / 单条失败）
 * 和被跳过的加密笔记数。之前手机端只弹「拉取完成：下载 0」，用户以为成功了其实什么都没拉到。
 */
function pullProblems(r: SyncPullResult): string[] {
  const out = [...r.errors];
  const skipped = r.encryptedSkipped ?? 0;
  if (skipped > 0) {
    out.push(
      `${skipped} 篇加密笔记未同步：本机加密保险库与远端不匹配（密码 / salt 不一致），请确认两台设备用的是同一个保险库密码。`,
    );
  }
  return out;
}

function showPullProblems(title: string, problems: string[]) {
  Modal.warning({
    title,
    content: (
      <div style={{ maxHeight: "50vh", overflowY: "auto", fontSize: 13, lineHeight: 1.6 }}>
        {problems.slice(0, 20).map((p, i) => (
          <div key={i} style={{ marginBottom: 6 }}>
            {problems.length > 1 ? `${i + 1}. ` : ""}
            {p}
          </div>
        ))}
        {problems.length > 20 && <div>…另有 {problems.length - 20} 条</div>}
      </div>
    ),
    okText: "知道了",
  });
}

/** 统一承载 WebDAV + S3 两种后端的表单字段（按 kind 显示对应字段） */
interface BackendForm {
  name: string;
  // WebDAV
  url: string;
  username: string;
  password: string;
  // S3（endpoint/region/bucket/accessKey/secretKey/prefix，与后端 parse_auth 对齐）
  endpoint: string;
  region: string;
  bucket: string;
  accessKey: string;
  secretKey: string;
  prefix: string;
}

/**
 * 局域网同步配对码（电脑端「设置 → 数据同步与备份 → 局域网同步」的二维码内容，
 * 对应 Rust `services::lan_sync::PairingPayload`）
 */
interface LanPairing {
  t: "kb-lan";
  v: number;
  name: string;
  hosts: string[];
  port: number;
  fp: string;
  token: string;
}

/** 解析配对码；不是局域网配对码 / 缺字段返回 null */
function parseLanPairing(text: string): LanPairing | null {
  try {
    const p = JSON.parse(text.trim()) as Partial<LanPairing>;
    if (p.t !== "kb-lan" || !Array.isArray(p.hosts) || !p.port || !p.fp || !p.token) return null;
    return p as LanPairing;
  } catch {
    return null;
  }
}

/** S3 后端 configJson 结构（与桌面 SyncV1Section + 后端 parse_auth 对齐） */
interface S3Config {
  endpoint?: string;
  region?: string;
  bucket?: string;
  accessKey?: string;
  secretKey?: string;
  prefix?: string;
}

export function MobileSync() {
  const navigate = useNavigate();
  const [backends, setBackends] = useState<SyncBackend[]>([]);
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState<number | null>(null);
  const [progress, setProgress] = useState<SyncV1ProgressEvent | null>(null);
  const [editorOpen, setEditorOpen] = useState(false);
  const [editingId, setEditingId] = useState<number | null>(null);
  // 当前编辑的后端类型（WebDAV / S3），决定表单显示哪组字段
  const [formKind, setFormKind] = useState<SyncBackendKind>("webdav");
  /** 局域网：本次扫到 / 粘贴的配对码（编辑时为 null = 沿用原配对） */
  const [lanPair, setLanPair] = useState<LanPairing | null>(null);
  const [lanScanning, setLanScanning] = useState(false);
  const [form] = Form.useForm<BackendForm>();
  // 配置分享 / 导入
  const [shareEnv, setShareEnv] = useState<Envelope | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [hostOpen, setHostOpen] = useState(false);
  // 同步冲突：同一篇笔记电脑和手机都改过。以前手机端只在提示里写「N 冲突」，没地方处理
  const [conflictCount, setConflictCount] = useState(0);
  const [conflictOpen, setConflictOpen] = useState(false);

  const refreshConflicts = useCallback(async () => {
    try {
      setConflictCount((await syncV1Api.listConflicts()).length);
    } catch (e) {
      console.error("[MobileSync] list conflicts failed:", e);
    }
  }, []);

  // 监听后端推/拉进度事件，渲染到对应 backend 卡片下
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    void (async () => {
      const fn = await listen<SyncV1ProgressEvent>("sync_v1:progress", (e) => {
        setProgress(e.payload);
      });
      if (cancelled) fn();
      else unlisten = fn;
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      setBackends(await listUserSyncBackends());
    } catch (e) {
      console.error("[MobileSync] load failed:", e);
    } finally {
      setLoading(false);
    }
    void refreshConflicts();
  }, [refreshConflicts]);

  useEffect(() => {
    void load();
  }, [load]);

  // 「我的」页同步卡点「立即同步」会带 state.syncNow = 后端 id 跳过来：列表加载完就对它跑一键同步。
  // 同步流程（推 → 拉、删除确认、问题汇总、系统通知）只在本页维护一份，不在「我的」页复制
  const location = useLocation();
  const syncNowRef = useRef<number | null>((location.state as { syncNow?: number } | null)?.syncNow ?? null);
  useEffect(() => {
    const id = syncNowRef.current;
    if (id == null || loading) return;
    syncNowRef.current = null;
    navigate(location.pathname, { replace: true, state: null });
    if (backends.some((b) => b.id === id)) void syncAll(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loading, backends]);

  function openAdd() {
    setEditingId(null);
    setFormKind("webdav");
    setLanPair(null);
    setLanScanning(false);
    form.resetFields();
    form.setFieldsValue({
      name: "WebDAV",
      url: "https://",
      username: "",
      password: "",
      endpoint: "https://",
      region: "auto",
      bucket: "",
      accessKey: "",
      secretKey: "",
      prefix: "",
    });
    setEditorOpen(true);
  }

  function openEdit(b: SyncBackend) {
    const kind = (b.kind as SyncBackendKind) ?? "webdav";
    setEditingId(b.id);
    setFormKind(kind);
    setLanPair(null);
    setLanScanning(false);
    if (kind === "lan") {
      // 编辑只改名称；要换电脑 / 重新配对就再扫一次码
      form.setFieldsValue({ name: b.name });
    } else if (kind === "s3") {
      let cfg: S3Config = {};
      try {
        cfg = JSON.parse(b.configJson) as S3Config;
      } catch {
        // 静默失败：表单显示空值
      }
      form.setFieldsValue({
        name: b.name,
        endpoint: cfg.endpoint ?? "",
        region: cfg.region ?? "auto",
        bucket: cfg.bucket ?? "",
        accessKey: cfg.accessKey ?? "",
        secretKey: "", // 留空 = 不修改
        prefix: cfg.prefix ?? "",
      });
    } else {
      let cfg: WebDavConfig = { url: "", username: "" };
      try {
        cfg = JSON.parse(b.configJson) as WebDavConfig;
      } catch {
        // 静默失败：表单显示空值
      }
      form.setFieldsValue({
        name: b.name,
        url: cfg.url ?? "",
        username: cfg.username ?? "",
        password: "", // 留空 = 不修改
      });
    }
    setEditorOpen(true);
  }

  async function submitForm() {
    try {
      const values = await form.validateFields();
      let input;
      if (formKind === "lan") {
        let cfg: Record<string, unknown>;
        if (lanPair) {
          cfg = { hosts: lanPair.hosts, port: lanPair.port, fp: lanPair.fp, token: lanPair.token };
        } else if (editingId !== null) {
          // 没重新扫码：沿用原配对。令牌字段不传 = 后端保留原值（同 WebDAV 密码留空）
          const old = backends.find((b) => b.id === editingId);
          const parsed = old ? (JSON.parse(old.configJson) as Record<string, unknown>) : {};
          cfg = { hosts: parsed.hosts, port: parsed.port, fp: parsed.fp };
        } else {
          message.warning("请先扫描电脑上的配对二维码");
          return;
        }
        let name = values.name.trim();
        if (editingId === null && lanPair) {
          // 同一台主机重新扫码（换了 IP / 重新生成过配对码）：更新原来的源。
          // 再加一个的话两个源指向同一个库，列表里还是两个同名的，分不清哪个能用
          const same = findSamePairing(backends, lanPair.fp);
          if (same) {
            await syncV1Api.updateBackend(same.id, { kind: "lan", name: same.name, configJson: JSON.stringify(cfg) });
            message.success(`已更新原来的「${same.name}」，没有重复添加`);
            setEditorOpen(false);
            await load();
            return;
          }
          // 两台不同的主机同名：名字后面带上地址
          name = uniqueLanName(name, lanPair.hosts, backends.map((b) => b.name));
        }
        input = { kind: "lan" as const, name, configJson: JSON.stringify(cfg) };
      } else if (formKind === "s3") {
        // 编辑时 secretKey 留空 = 保留原密钥（后端按 configJson 缺失字段处理）
        const cfg: S3Config = {
          endpoint: values.endpoint.trim(),
          region: (values.region || "auto").trim(),
          bucket: values.bucket.trim(),
          accessKey: values.accessKey.trim(),
          ...(values.secretKey ? { secretKey: values.secretKey } : {}),
          prefix: (values.prefix || "").trim(),
        };
        input = {
          kind: "s3" as const,
          name: values.name.trim(),
          configJson: JSON.stringify(cfg),
        };
      } else {
        const cfg: WebDavConfig = {
          url: values.url.trim(),
          username: values.username,
          ...(values.password ? { password: values.password } : {}),
        };
        input = {
          kind: "webdav" as const,
          name: values.name.trim(),
          configJson: JSON.stringify(cfg),
        };
      }
      if (editingId !== null) {
        await syncV1Api.updateBackend(editingId, input);
        message.success("已更新");
      } else {
        await syncV1Api.createBackend(input);
        message.success("已添加");
      }
      setEditorOpen(false);
      await load();
    } catch (e) {
      if ((e as { errorFields?: unknown }).errorFields) return;
      message.error(`保存失败: ${e}`);
    }
  }

  async function testConn(id: number) {
    setBusyId(id);
    try {
      await syncV1Api.testConnection(id);
      // 目录可达 ≠ 能同步：填错一级目录 / 选了快照归档目录时也会「连接正常」，顺带查一下有没有同步数据
      const hint = await syncV1Api.remoteDataHint(id).catch(() => null);
      if (hint) {
        Modal.warning({ title: "连接正常，但远端还没有同步数据", content: hint });
      } else {
        message.success("连接正常");
      }
    } catch (e) {
      message.error(`连接失败: ${e}`);
    } finally {
      setBusyId(null);
    }
  }

  async function push(id: number) {
    setBusyId(id);
    setProgress(null);
    try {
      const r = await syncV1Api.push(id);
      message.success(
        `推送完成：上传 ${r.uploaded} · 删除 ${r.deletedRemote} · 跳过 ${r.skipped}` +
          ((r.conflicts ?? 0) > 0 ? ` · ${r.conflicts} 篇两边都改过，未推送` : "") +
          (r.errors.length > 0 ? ` · ${r.errors.length} 错误` : ""),
      );
      await load();
    } catch (e) {
      message.error(`推送失败: ${e}`);
      void load(); // 刷新卡片上的「上次同步失败」（后端 last_error）
    } finally {
      setBusyId(null);
      setProgress(null);
    }
  }

  async function pull(id: number) {
    setBusyId(id);
    setProgress(null);
    try {
      let r = await syncV1Api.pull(id);
      if (await confirmHeldDeletions(Modal.confirm, r)) r = await syncV1Api.pull(id, true);
      const summary =
        `下载 ${r.downloaded} · 删除本地 ${r.deletedLocal}` +
        (r.conflicts > 0 ? ` · ${r.conflicts} 冲突` : "");
      const problems = pullProblems(r);
      if (problems.length > 0) {
        showPullProblems(`拉取有问题（${summary}）`, problems);
      } else {
        message.success(`拉取完成：${summary}`);
      }
      useAppStore.getState().bumpNotesRefresh();
      await load();
    } catch (e) {
      message.error(`拉取失败: ${e}`);
      void load();
    } finally {
      setBusyId(null);
      setProgress(null);
    }
  }

  // 一键同步：先推后拉（先把本地新改动传上去，再合并远端），串行复用同一进度条。
  // 完成/失败都发系统通知（用户常"点完切走"，需后台可见结果）。
  async function syncAll(id: number) {
    setBusyId(id);
    setProgress(null);
    try {
      const p = await syncV1Api.push(id);
      // High-3：push 有失败条目（弱网下单条上传失败）→ 不继续 pull。
      // 后端已保证 manifest 只宣告成功上传的内容，但本地仍有改动没传上去；此时拉取远端只会
      // 让"本地未传完"的状态更难判断，也给不了用户明确的重试信号。停在这里、提示重试更稳。
      if (p.errors.length > 0) {
        const summary = `上传 ${p.uploaded} · ${p.errors.length} 项失败，已暂停拉取，请重试`;
        message.warning(`同步未完成：${summary}`);
        void notifySystem("同步未完成", summary);
        await load();
        return;
      }
      let q = await syncV1Api.pull(id);
      if (await confirmHeldDeletions(Modal.confirm, q)) q = await syncV1Api.pull(id, true);
      const summary =
        `上传 ${p.uploaded} · 下载 ${q.downloaded}` +
        (p.deletedRemote + q.deletedLocal > 0
          ? ` · 删除 ${p.deletedRemote + q.deletedLocal}`
          : "") +
        (q.conflicts > 0 ? ` · ${q.conflicts} 冲突` : "") +
        (p.errors.length > 0 ? ` · ${p.errors.length} 错误` : "");
      const problems = pullProblems(q);
      if (problems.length > 0) {
        showPullProblems(`同步有问题（${summary}）`, problems);
        void notifySystem("同步有问题", problems[0].slice(0, 120));
      } else {
        message.success(`同步完成：${summary}`);
        void notifySystem("同步完成", summary);
      }
      useAppStore.getState().bumpNotesRefresh();
      await load();
    } catch (e) {
      const reason = String(e);
      message.error(`同步失败: ${reason}`);
      void notifySystem("同步失败", reason.slice(0, 120));
      void load();
    } finally {
      setBusyId(null);
      setProgress(null);
    }
  }

  function remove(b: SyncBackend) {
    Modal.confirm({
      title: `删除「${b.name}」？`,
      content: "本地的同步配置将被清除（远端数据不动）。",
      okText: "删除",
      okType: "danger",
      cancelText: "取消",
      onOk: async () => {
        try {
          await syncV1Api.deleteBackend(b.id);
          message.success("已删除");
          await load();
        } catch (e) {
          message.error(`删除失败: ${e}`);
        }
      },
    });
  }

  return (
    <div
      className="m-root fixed inset-0 z-50 flex flex-col"
      style={{ background: "var(--m-page)", color: "var(--m-ink)", paddingTop: "var(--kb-safe-top)" }}
    >
      <div className="shrink-0">
        <MNavBar
          onBack={() => navigate(-1)}
          title="云端同步"
          actions={
            <>
              <button type="button" onClick={() => setImportOpen(true)} aria-label="导入配置" className="m-icon-btn">
                <Download size={20} />
              </button>
              <button type="button" onClick={openAdd} aria-label="新增" className="m-icon-btn" style={{ color: "var(--m-accent-ink)" }}>
                <Plus size={22} />
              </button>
            </>
          }
        />
      </div>

      {/* 信息横幅 */}
      <div className="m-gutter shrink-0">
        <div className="flex items-start gap-2 rounded-[var(--m-r-l)] px-3 py-2.5" style={{ background: "var(--m-info-soft)", color: "var(--m-info)" }}>
          <CloudUpload size={16} className="mt-0.5 shrink-0" />
          <p className="text-[13px] leading-relaxed">
            移动端手动同步，建议每次记录后「一键同步」。支持 WebDAV、S3（AWS / 阿里云 OSS / 腾讯云 COS / R2 / MinIO），以及同一 Wi-Fi 下直连电脑或另一台手机的局域网同步。
          </p>
        </div>
      </div>

      {/* 列表 */}
      <main className="m-gutter flex-1 overflow-y-auto pt-3 pb-6">
        {/* 手机之间直连：本机当主机，另一台手机扫码同步（不用电脑、不经云端） */}
        <button
          type="button"
          onClick={() => setHostOpen(true)}
          className="mb-3 flex w-full items-center gap-3 rounded-[var(--m-r-l)] px-3 py-3 text-left"
          style={{ background: "var(--m-surface)" }}
        >
          <Smartphone size={20} className="shrink-0" style={{ color: "var(--m-accent-ink)" }} />
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="text-[15px]">让本机当主机</span>
            <span className="m-t-cap">手机之间同步：另一台手机扫码即可，不用电脑</span>
          </span>
          <ChevronRight size={18} className="shrink-0" style={{ color: "var(--m-ink3)" }} />
        </button>
        {conflictCount > 0 && (
          <button
            type="button"
            onClick={() => setConflictOpen(true)}
            className="mb-3 flex w-full items-center gap-3 rounded-[var(--m-r-l)] px-3 py-3 text-left"
            style={{ background: "var(--m-bad-soft)", color: "var(--m-bad)" }}
          >
            <AlertCircle size={20} className="shrink-0" />
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="text-[15px] font-semibold">{conflictCount} 篇笔记两边都改过</span>
              <span className="text-[12px]">这几篇暂不同步，点这里选留哪一份或合并</span>
            </span>
            <ChevronRight size={18} className="shrink-0" />
          </button>
        )}
        {loading ? (
          <div className="m-t-meta py-8 text-center">加载中…</div>
        ) : backends.length === 0 ? (
          <div className="flex flex-col items-center gap-2 py-16 text-center">
            <CloudUpload size={36} style={{ color: "var(--m-ink4)" }} />
            <span className="m-t-body" style={{ color: "var(--m-ink2)" }}>还没有配置同步</span>
            <span className="m-t-cap">点右上 + 添加 WebDAV / S3</span>
          </div>
        ) : (
          <div className="space-y-3">
            {backends.map((b) => (
              <BackendCard
                key={b.id}
                backend={b}
                busy={busyId === b.id}
                progress={busyId === b.id && progress?.backendId === b.id ? progress : null}
                onSyncAll={() => syncAll(b.id)}
                onPush={() => push(b.id)}
                onPull={() => pull(b.id)}
                onTest={() => testConn(b.id)}
                onEdit={() => openEdit(b)}
                onDelete={() => remove(b)}
                onShare={() => setShareEnv(exportSyncBackend(b))}
              />
            ))}
          </div>
        )}
        {backends.length > 0 && (
          <div className="mt-3 rounded-[var(--m-r-l)] px-3 py-3" style={{ background: "var(--m-surface)" }}>
            <SettingsSyncOptions compact />
          </div>
        )}
      </main>

      <MobileLanHostSheet
        open={hostOpen}
        onClose={() => {
          setHostOpen(false);
          // 对方同步过的话本机库已变；刷新列表与「最近同步」时间
          void load();
        }}
      />

      {/* 添加 / 编辑 Modal */}
      <Modal
        title={
          editingId === null
            ? formKind === "s3"
              ? "添加 S3 同步"
              : formKind === "lan"
                ? "添加局域网同步"
                : "添加 WebDAV 同步"
            : "编辑同步"
        }
        open={editorOpen}
        onOk={submitForm}
        onCancel={() => setEditorOpen(false)}
        okText="保存"
        cancelText="取消"
        destroyOnClose
      >
        <Form form={form} layout="vertical" preserve={false}>
          {/* 类型选择：仅新增时可切换（编辑已存在后端不改类型，避免 configJson 结构错位） */}
          {editingId === null && (
            <Form.Item label="类型">
              <Segmented
                block
                value={formKind}
                onChange={(v) => {
                  setFormKind(v as SyncBackendKind);
                  setLanScanning(false);
                }}
                options={[
                  { label: "WebDAV", value: "webdav" },
                  { label: "S3", value: "s3" },
                  { label: "局域网", value: "lan" },
                ]}
              />
            </Form.Item>
          )}

          <Form.Item
            name="name"
            label="名称"
            rules={[{ required: true, message: "请输入名称" }]}
          >
            <Input
              placeholder={
                formKind === "s3" ? "如：R2 / MinIO / 阿里云" : formKind === "lan" ? "如：家里的电脑" : "如：坚果云 / Nextcloud"
              }
            />
          </Form.Item>

          {formKind === "lan" ? (
            <div>
              <div className="mb-2" style={{ fontSize: 13, color: "var(--m-ink3)", lineHeight: 1.7 }}>
                在电脑上打开「设置 → 数据同步与备份 → 局域网同步」，或在另一台手机的「同步 → 让本机当主机」，扫描显示的二维码。两台设备要连同一个 Wi-Fi（或一台开热点、另一台连上）。
              </div>
              {lanScanning ? (
                <QrScanner
                  onResult={(text) => {
                    setLanScanning(false);
                    const p = parseLanPairing(text);
                    if (!p) {
                      message.error("这不是知识库的局域网配对码");
                      return;
                    }
                    setLanPair(p);
                    if (!form.getFieldValue("name") || form.getFieldValue("name") === "WebDAV") {
                      form.setFieldsValue({ name: p.name });
                    }
                  }}
                  onError={() => setLanScanning(false)}
                />
              ) : (
                <button
                  type="button"
                  className="m-row"
                  style={{ justifyContent: "center", color: "var(--m-accent-ink)", borderRadius: 10, border: "1px dashed var(--m-hair)" }}
                  onClick={() => setLanScanning(true)}
                >
                  {lanPair || editingId !== null ? "重新扫码配对" : "扫描电脑上的配对二维码"}
                </button>
              )}
              {lanPair && (
                <div className="mt-2" style={{ fontSize: 13, lineHeight: 1.8 }}>
                  已识别：<b>{lanPair.name}</b>
                  <div style={{ color: "var(--m-ink3)" }}>地址：{lanPair.hosts.map((h) => `${h}:${lanPair.port}`).join("、")}</div>
                </div>
              )}
            </div>
          ) : formKind === "s3" ? (
            <>
              <Form.Item
                name="endpoint"
                label="Endpoint"
                tooltip="AWS: https://s3.<region>.amazonaws.com；R2: https://<账户ID>.r2.cloudflarestorage.com；阿里云 OSS / MinIO 填各自地址"
                rules={[{ required: true, message: "请输入 endpoint" }]}
              >
                <Input placeholder="https://<账户ID>.r2.cloudflarestorage.com" />
              </Form.Item>
              <Form.Item name="bucket" label="Bucket" rules={[{ required: true, message: "请输入 bucket" }]}>
                <Input placeholder="桶名" />
              </Form.Item>
              <Form.Item name="region" label="Region" tooltip="不确定填 auto（R2）或 us-east-1">
                <Input placeholder="auto" />
              </Form.Item>
              <Form.Item name="accessKey" label="Access Key" rules={[{ required: true, message: "请输入 Access Key" }]}>
                <Input placeholder="Access Key ID" autoComplete="off" />
              </Form.Item>
              <Form.Item
                name="secretKey"
                label="Secret Key"
                rules={editingId === null ? [{ required: true, message: "请输入 Secret Key" }] : []}
              >
                <Input.Password placeholder={editingId === null ? "Secret Access Key" : "留空 = 不修改"} autoComplete="off" />
              </Form.Item>
              <Form.Item name="prefix" label="路径前缀（可选）" tooltip="在 bucket 内做隔离，如 kb/；留空放桶根">
                <Input placeholder="kb/" />
              </Form.Item>
            </>
          ) : (
            <>
              <Form.Item
                name="url"
                label="WebDAV 地址"
                rules={[{ required: true, message: "请输入完整 URL" }]}
              >
                <Input placeholder="https://dav.jianguoyun.com/dav/knowledge_base" />
              </Form.Item>
              <Form.Item
                name="username"
                label="用户名"
                rules={[{ required: true, message: "请输入用户名" }]}
              >
                <Input placeholder="账号 / 邮箱" />
              </Form.Item>
              <Form.Item
                name="password"
                label="应用密码"
                tooltip="坚果云需在「账户信息 → 安全选项」生成第三方应用密码"
                rules={editingId === null ? [{ required: true, message: "请输入密码" }] : []}
              >
                <Input.Password placeholder={editingId === null ? "" : "留空 = 不修改密码"} />
              </Form.Item>
            </>
          )}
        </Form>
      </Modal>

      {/* 配置分享 */}
      <ShareConfigModal
        open={shareEnv !== null}
        onClose={() => setShareEnv(null)}
        envelope={shareEnv}
      />

      {/* 配置导入 */}
      <ImportConfigModal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        onImported={() => void load()}
      />

      {/* 同步冲突处理（和电脑端设置页同一个面板） */}
      <ConflictResolveModal
        open={conflictOpen}
        onClose={() => {
          setConflictOpen(false);
          void refreshConflicts();
          useAppStore.getState().bumpNotesRefresh();
        }}
        onChanged={() => void refreshConflicts()}
      />
    </div>
  );
}

const PHASE_LABELS: Record<string, string> = {
  compute: "计算清单",
  diff: "对比远端",
  upload: "上传",
  download: "下载",
  manifest: "更新清单",
  apply: "应用本地",
  done: "完成",
};

function BackendCard({
  backend,
  busy,
  progress,
  onSyncAll,
  onPush,
  onPull,
  onTest,
  onEdit,
  onDelete,
  onShare,
}: {
  backend: SyncBackend;
  busy: boolean;
  progress: SyncV1ProgressEvent | null;
  onSyncAll: () => void;
  onPush: () => void;
  onPull: () => void;
  onTest: () => void;
  onEdit: () => void;
  onDelete: () => void;
  onShare: () => void;
}) {
  const lastPush = backend.lastPushTs ? relativeTime(backend.lastPushTs) : "从未";
  const lastPull = backend.lastPullTs ? relativeTime(backend.lastPullTs) : "从未";
  const secondary = { background: "var(--m-well)", color: "var(--m-ink)" };
  // 局域网源显示主机地址：两台主机同名时靠它区分。名字里已经带了地址（同名自动加的）就不再重复，免得把名字挤没
  const addr = lanAddress(backend);
  const lanAddr = addr && !backend.name.includes(addr.split(":")[0]) ? addr : null;
  return (
    <div className="rounded-[var(--m-r-xl)] p-4" style={{ background: "var(--m-surface)" }}>
      <div className="flex items-start gap-3">
        <span className="flex w-6 shrink-0 justify-center pt-0.5" style={{ color: "var(--m-accent-ink)" }}>
          <CloudUpload size={22} />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="truncate text-[15px] font-semibold" style={{ color: "var(--m-ink)" }}>
              {backend.name}
            </span>
            <span className="m-tag shrink-0 uppercase" style={{ background: "var(--m-well)", color: "var(--m-ink2)" }}>
              {backend.kind}
            </span>
            {lanAddr && (
              <span className="m-t-cap min-w-0 truncate" style={{ color: "var(--m-ink3)" }}>
                {lanAddr}
              </span>
            )}
            {backend.enabled ? (
              <CheckCircle2 size={14} className="shrink-0" style={{ color: "var(--m-ok)" }} aria-label="已启用" />
            ) : (
              <AlertCircle size={14} className="shrink-0" style={{ color: "var(--m-ink3)" }} aria-label="未启用" />
            )}
          </div>
          <div className="m-t-cap mt-1 grid grid-cols-2">
            <span>↑ 推送 · {lastPush}</span>
            <span>↓ 拉取 · {lastPull}</span>
          </div>
          {/* 最近一次同步失败（后端成功后自动清空）。移动端没有 hover，直接展示两行摘要 */}
          {backend.lastError && (
            <div className="mt-1.5 line-clamp-2 break-all rounded-[var(--m-r-m)] px-2 py-1 text-[12px] leading-snug" style={{ background: "var(--m-bad-soft)", color: "var(--m-bad)" }}>
              上次同步失败
              {backend.lastErrorAt ? `（${relativeTime(backend.lastErrorAt)}）` : ""}：
              {backend.lastError}
            </div>
          )}
        </div>
      </div>

      {/* 进度条（仅在 busy 时显示） */}
      {busy && (
        <div className="mt-3 rounded-[var(--m-r-m)] px-3 py-2" style={{ background: "var(--m-accent-soft)" }}>
          <div className="flex items-center justify-between text-[12px]" style={{ color: "var(--m-accent-ink)" }}>
            <span className="font-semibold">{progress ? PHASE_LABELS[progress.phase] ?? progress.phase : "准备中…"}</span>
            {progress && progress.total > 0 && (
              <span className="m-num">
                {progress.current} / {progress.total}
              </span>
            )}
          </div>
          {progress?.message && <div className="m-t-cap mt-0.5 truncate">{progress.message}</div>}
          <div className="mt-1.5 h-1 overflow-hidden rounded-full" style={{ background: "var(--m-well)" }}>
            <div
              className="h-full transition-all"
              style={{
                background: "var(--m-btn)",
                width: progress && progress.total > 0 ? `${Math.min(100, Math.round((progress.current / progress.total) * 100))}%` : "8%",
              }}
            />
          </div>
        </div>
      )}

      {/* 一键同步（主操作）：先推后拉 */}
      <button type="button" onClick={onSyncAll} disabled={busy} className="m-btn mt-3 w-full gap-1.5">
        <RefreshCw size={16} className={busy ? "animate-spin" : ""} /> 一键同步
      </button>

      {/* 单向操作（次级）：分别推/拉 */}
      <div className="mt-2 grid grid-cols-2 gap-2">
        <button type="button" onClick={onPush} disabled={busy} className="m-btn gap-1 px-2 text-[14px] font-semibold" style={secondary}>
          <CloudUpload size={15} /> 仅推送
        </button>
        <button type="button" onClick={onPull} disabled={busy} className="m-btn gap-1 px-2 text-[14px] font-semibold" style={secondary}>
          <CloudDownload size={15} /> 仅拉取
        </button>
      </div>
      <div className="mt-2 grid grid-cols-4 gap-2">
        <SmallAction icon={<Plug size={14} />} label="测试" disabled={busy} onClick={onTest} />
        <SmallAction icon={<Share2 size={14} />} label="分享" disabled={busy} onClick={onShare} />
        <SmallAction icon={<Pencil size={14} />} label="编辑" disabled={busy} onClick={onEdit} />
        <SmallAction icon={<Trash2 size={14} />} label="删除" disabled={busy} onClick={onDelete} danger />
      </div>
    </div>
  );
}

function SmallAction({ icon, label, disabled, onClick, danger }: { icon: React.ReactNode; label: string; disabled: boolean; onClick: () => void; danger?: boolean }) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className="flex h-11 items-center justify-center gap-1 rounded-[var(--m-r-l)] text-[13px] font-medium disabled:opacity-45"
      style={danger ? { background: "var(--m-bad-soft)", color: "var(--m-bad)" } : { background: "var(--m-well)", color: "var(--m-ink2)" }}
    >
      {icon} {label}
    </button>
  );
}
