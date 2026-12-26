import { useCallback, useEffect, useState } from "react";
import { Alert, App as AntdApp, Button, Empty, List, Modal, Popconfirm, Space, Tag, Typography } from "antd";
import { ReloadOutlined } from "@ant-design/icons";
import { aiClientApi } from "@/lib/api";
import type { CliInstanceInfo, CliKind, GuidancePreview, GuidanceState } from "@/types";

const { Text } = Typography;

const CLIENT_LABEL: Record<CliKind, string> = {
  claude_code: "Claude Code",
  codex: "Codex",
};

const GUIDANCE_FILE: Record<CliKind, string> = {
  claude_code: "CLAUDE.md",
  codex: "AGENTS.md",
};

function instanceLabel(i: CliInstanceInfo): string {
  return i.isGlobal ? "默认（全局）" : `智码实例 ${i.instanceNumber}`;
}

/** 规则状态的标签。没接入时不显示规则状态（规则跟着接入走） */
function guidanceTag(state: GuidanceState | null) {
  switch (state) {
    case "up_to_date":
      return <Tag color="success">规则已是最新</Tag>;
    case "outdated":
      return <Tag color="warning">规则待更新</Tag>;
    case "legacy":
      return <Tag color="warning">发现旧版规则</Tag>;
    case "no_block":
    case "missing":
      return <Tag>规则未写入</Tag>;
    default:
      return null;
  }
}

interface Props {
  kind: CliKind;
}

/**
 * Claude Code / Codex 多实例接入列表。
 *
 * 每个实例 = 连接配置（`.claude.json` / `config.toml`）+ 规则文件（`CLAUDE.md` / `AGENTS.md` 里带标记的一小段），
 * 接入时两样一起写，取消接入时一起删；规则块外的内容一个字不动。
 * 以后升级知识库，已接入实例的规则在启动时自动更新（见 `ClientAutoUpdateListener`）。
 */
export function CliInstancesPanel({ kind }: Props) {
  const { message } = AntdApp.useApp();
  const [items, setItems] = useState<CliInstanceInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [preview, setPreview] = useState<{ inst: CliInstanceInfo; data: GuidancePreview } | null>(null);
  const label = CLIENT_LABEL[kind];
  const file = GUIDANCE_FILE[kind];

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const all = await aiClientApi.listInstances();
      setItems(all.filter((i) => i.kind === kind));
    } catch (e) {
      message.error(`读取 ${label} 实例失败：${e}`);
    } finally {
      setLoading(false);
    }
  }, [kind, label, message]);

  useEffect(() => {
    void load();
  }, [load]);

  async function run(inst: CliInstanceInfo, action: () => Promise<void>) {
    setBusy(inst.configPath);
    try {
      await action();
    } catch (e) {
      message.error(String(e));
    } finally {
      setBusy(null);
      void load();
    }
  }

  async function openPreview(inst: CliInstanceInfo) {
    try {
      const data = await aiClientApi.previewGuidance(inst.kind, inst.configPath);
      setPreview({ inst, data });
    } catch (e) {
      message.error(`读取 ${file} 失败：${e}`);
    }
  }

  function install(inst: CliInstanceInfo, writable: boolean) {
    void run(inst, async () => {
      const r = await aiClientApi.install(inst.kind, inst.configPath, writable);
      const mode = writable ? "可写" : "只读";
      if (r.guidanceError) {
        message.warning(`已接入（${mode}），但规则没写进 ${file}：${r.guidanceError}`, 6);
      } else {
        message.success(`已接入 ${label} ${instanceLabel(inst)}（${mode}），重启 ${label} 后生效`);
      }
      // 旧版长模板没动它：给用户看对比，确认后再换
      if (r.legacyFound) await openPreview(inst);
    });
  }

  function uninstall(inst: CliInstanceInfo) {
    void run(inst, async () => {
      const r = await aiClientApi.uninstall(inst.kind, inst.configPath);
      message.success(
        r.removed || r.guidanceRemoved
          ? `已取消接入 ${instanceLabel(inst)}（连接配置和 ${file} 里的规则都已移除）`
          : "本来就没有接入",
      );
    });
  }

  function applyGuidance(inst: CliInstanceInfo) {
    void run(inst, async () => {
      await aiClientApi.applyGuidance(inst.kind, inst.configPath);
      message.success(`已更新 ${instanceLabel(inst)} 的 ${file} 规则`);
    });
  }

  return (
    <div>
      <Alert
        type="info"
        showIcon
        className="mb-2"
        message={`一键接入 ${label}：每个实例会写入两样`}
        description={
          <ol style={{ marginBottom: 0, paddingLeft: 20 }}>
            <li>连接配置：让 {label} 能调用知识库工具（只读或可写，其它 MCP 配置原样保留）</li>
            <li>
              使用规则：在 <code>{file}</code> 末尾加一小段带标记的规则，告诉 AI 什么时候该查知识库；你自己写的内容不动
            </li>
            <li>以后升级知识库，已接入实例的规则会在启动时自动更新；改写前都会在同目录留备份（.kb.bak）</li>
          </ol>
        }
      />
      <div className="mb-2 text-right">
        <Button size="small" icon={<ReloadOutlined />} loading={loading} onClick={() => void load()}>
          刷新
        </Button>
      </div>
      <List
        size="small"
        bordered
        loading={loading && items.length === 0}
        dataSource={items}
        locale={{ emptyText: <Empty description={`没有找到 ${label} 的配置目录`} /> }}
        renderItem={(inst) => {
          const isBusy = busy === inst.configPath;
          const needsGuidance =
            inst.installed &&
            (inst.guidanceState === "outdated" ||
              inst.guidanceState === "no_block" ||
              inst.guidanceState === "missing");
          return (
            <List.Item
              actions={[
                inst.installed ? (
                  <Space key="installed" size="small" wrap>
                    {needsGuidance && (
                      <Button size="small" type="primary" loading={isBusy} onClick={() => applyGuidance(inst)}>
                        {inst.guidanceState === "outdated" ? "更新规则" : "写入规则"}
                      </Button>
                    )}
                    {inst.guidanceState === "legacy" && (
                      <Button size="small" type="primary" onClick={() => void openPreview(inst)}>
                        替换旧版规则
                      </Button>
                    )}
                    <Button size="small" loading={isBusy} onClick={() => install(inst, !inst.writable)}>
                      {inst.writable ? "改为只读" : "改为可写"}
                    </Button>
                    <Popconfirm
                      title={`取消接入 ${instanceLabel(inst)}？`}
                      description={`会删掉连接配置里的知识库条目和 ${file} 里的规则段落，其它内容不动`}
                      onConfirm={() => uninstall(inst)}
                    >
                      <Button size="small" danger loading={isBusy}>
                        取消接入
                      </Button>
                    </Popconfirm>
                  </Space>
                ) : (
                  <Space key="install" size="small">
                    <Button size="small" type="primary" loading={isBusy} onClick={() => install(inst, false)}>
                      接入（只读）
                    </Button>
                    <Button size="small" loading={isBusy} onClick={() => install(inst, true)}>
                      接入（可写）
                    </Button>
                  </Space>
                ),
              ]}
            >
              <List.Item.Meta
                title={
                  <Space size="small" wrap>
                    <Text strong>{instanceLabel(inst)}</Text>
                    {inst.installed ? (
                      <Tag color={inst.writable ? "orange" : "blue"}>
                        已接入 · {inst.writable ? "可写" : "只读"}
                      </Tag>
                    ) : (
                      <Tag>未接入</Tag>
                    )}
                    {inst.installed && guidanceTag(inst.guidanceState)}
                  </Space>
                }
                description={
                  <div style={{ fontSize: 12 }}>
                    <div style={{ fontFamily: "monospace", wordBreak: "break-all" }}>{inst.configPath}</div>
                    <div style={{ fontFamily: "monospace", wordBreak: "break-all" }}>{inst.guidancePath}</div>
                    {inst.error && <Text type="danger">{inst.error}</Text>}
                  </div>
                }
              />
            </List.Item>
          );
        }}
      />

      <Modal
        open={preview !== null}
        width={900}
        title={
          preview?.data.state === "legacy"
            ? `发现旧版知识库规则：替换成新版？`
            : `${file} 写入后的样子`
        }
        okText={preview?.data.state === "legacy" ? "替换" : "写入"}
        onCancel={() => setPreview(null)}
        onOk={() => {
          if (!preview) return;
          const inst = preview.inst;
          setPreview(null);
          applyGuidance(inst);
        }}
      >
        {preview && (
          <div>
            <Alert
              type="info"
              showIcon
              className="mb-2"
              message={
                preview.data.state === "legacy"
                  ? "以前手动复制进来的那份长规则（约 145 行）每次对话都要多花不少 token。新版只有几行，完整规则随 MCP 连接自动下发。只替换旧规则那一段，其余内容不动，改之前会留备份。"
                  : "只改知识库那一段，其余内容不动，改之前会留备份。"
              }
            />
            <Text type="secondary" style={{ fontSize: 12, wordBreak: "break-all" }}>
              {preview.data.guidancePath}
            </Text>
            <div className="grid grid-cols-2 gap-2 mt-2">
              {(["current", "next"] as const).map((k) => (
                <div key={k}>
                  <Text strong style={{ fontSize: 12 }}>
                    {k === "current" ? "现在" : "替换后"}
                  </Text>
                  <pre
                    style={{
                      background: "var(--ant-color-fill-quaternary)",
                      padding: 8,
                      borderRadius: 6,
                      fontSize: 12,
                      height: 360,
                      overflow: "auto",
                      margin: 0,
                      whiteSpace: "pre-wrap",
                      wordBreak: "break-all",
                    }}
                  >
                    {preview.data[k] || "（空）"}
                  </pre>
                </div>
              ))}
            </div>
          </div>
        )}
      </Modal>
    </div>
  );
}
