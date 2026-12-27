import { useCallback, useEffect, useState, type CSSProperties } from "react";
import { Alert, App as AntdApp, Button, Collapse, Empty, List, Modal, Popconfirm, Space, Tag, Typography } from "antd";
import { ReloadOutlined } from "@ant-design/icons";
import { aiClientApi } from "@/lib/api";
import { GUIDANCE_UPDATED_EVENT } from "./ClientAutoUpdateListener";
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

/** 规则状态标签（每行都显示，与连接状态分开） */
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

/** 规则这一行要不要提醒用户处理（标黄 + 「规则」按钮高亮） */
function guidanceNeedsAttention(i: CliInstanceInfo): boolean {
  const s = i.guidanceState;
  if (s === "outdated" || s === "legacy") return true;
  // 没写规则：只有已接入时才算待办（没接入的实例不催）
  return i.installed && (s === "missing" || s === "no_block");
}

/** 每种状态下点「写入」会发生什么，给一句明确预期 */
function actionText(state: GuidanceState, file: string): string {
  switch (state) {
    case "missing":
      return `${file} 还不存在，会新建它并写入知识库规则。`;
    case "no_block":
      return `会在 ${file} 末尾追加一段带标记的知识库规则，原有内容一个字不动。`;
    case "outdated":
      return `${file} 里的知识库规则是旧版，会把带标记的那一段换成新版，其余内容不动。`;
    case "legacy":
      return `发现以前手动复制进来的旧版长规则（约 145 行，每次对话都要多花不少 token）。会把那一段换成下面的新版短规则，其余内容不动。`;
    case "up_to_date":
      return `${file} 里的知识库规则已是最新，不需要改动。`;
  }
}

function okText(state: GuidanceState): string {
  switch (state) {
    case "outdated":
      return "更新规则";
    case "legacy":
      return "替换旧版规则";
    case "up_to_date":
      return "已是最新";
    default:
      return "写入规则";
  }
}

const preStyle: CSSProperties = {
  background: "var(--ant-color-fill-quaternary)",
  padding: 8,
  borderRadius: 6,
  fontSize: 12,
  overflow: "auto",
  margin: 0,
  whiteSpace: "pre-wrap",
  wordBreak: "break-all",
};

interface Props {
  kind: CliKind;
}

/**
 * Claude Code / Codex 多实例接入列表。
 *
 * 每个实例两层，状态分开显示、分开操作：
 * - 连接：`.claude.json` / `config.toml` 里的 MCP 条目 —— 「接入（只读 / 可写）」「改为可写 / 只读」「取消接入」；
 * - 规则：`CLAUDE.md` / `AGENTS.md` 里带标记的一小段 —— 每行都有「规则」按钮，接没接入都能单独写入 / 更新 / 替换旧版。
 *
 * 「接入」会顺带写规则，「取消接入」会顺带删规则；块外内容一个字不动。
 * 以后升级知识库，规则过期时启动会弹窗问是否更新（见 `ClientAutoUpdateListener`）。
 */
export function CliInstancesPanel({ kind }: Props) {
  const { message } = AntdApp.useApp();
  const [items, setItems] = useState<CliInstanceInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [preview, setPreview] = useState<{ inst: CliInstanceInfo; data: GuidancePreview } | null>(null);
  const [applying, setApplying] = useState(false);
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

  // 启动弹窗里点了「全部更新」→ 刷新状态
  useEffect(() => {
    const onUpdated = () => void load();
    window.addEventListener(GUIDANCE_UPDATED_EVENT, onUpdated);
    return () => window.removeEventListener(GUIDANCE_UPDATED_EVENT, onUpdated);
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

  async function openRules(inst: CliInstanceInfo) {
    try {
      const data = await aiClientApi.previewGuidance(inst.kind, inst.configPath);
      setPreview({ inst, data });
    } catch (e) {
      message.error(`读取 ${file} 失败：${e}`);
    }
  }

  async function applyRules() {
    if (!preview) return;
    const { inst } = preview;
    setApplying(true);
    try {
      await aiClientApi.applyGuidance(inst.kind, inst.configPath);
      message.success(`已写入 ${instanceLabel(inst)} 的 ${file} 规则（重启 ${label} 后生效）`);
      setPreview(null);
    } catch (e) {
      message.error(`写入 ${file} 失败：${e}`);
    } finally {
      setApplying(false);
      void load();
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
      // 旧版长模板没动它：打开规则弹窗给用户看对比，确认后再换
      if (r.legacyFound) await openRules(inst);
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

  const state = preview?.data.state;

  return (
    <div>
      <Alert
        type="info"
        showIcon
        className="mb-2"
        message={`一键接入 ${label}：每个实例有两样`}
        description={
          <ol style={{ marginBottom: 0, paddingLeft: 20 }}>
            <li>连接配置：让 {label} 能调用知识库工具（只读或可写，其它 MCP 配置原样保留）</li>
            <li>
              使用规则：<code>{file}</code> 里一小段带标记的规则，告诉 AI 什么时候该查知识库。「接入」会顺带写入，
              也可以点每行的「规则」单独写入 / 更新；你自己写的内容不动
            </li>
            <li>以后升级知识库，规则有新版时启动会提示你一键更新；改写前都会在同目录留备份（.kb.bak）</li>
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
          const attention = guidanceNeedsAttention(inst);
          const rulesButton = (
            <Button
              key="rules"
              size="small"
              type={attention ? "primary" : "default"}
              disabled={inst.guidanceState === null}
              onClick={() => void openRules(inst)}
            >
              规则
            </Button>
          );
          return (
            <List.Item
              actions={[
                inst.installed ? (
                  <Space key="installed" size="small" wrap>
                    {rulesButton}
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
                  <Space key="install" size="small" wrap>
                    {rulesButton}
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
                    {guidanceTag(inst.guidanceState)}
                  </Space>
                }
                description={
                  <div style={{ fontSize: 12 }}>
                    <div style={{ fontFamily: "monospace", wordBreak: "break-all" }}>{inst.configPath}</div>
                    <div
                      style={{
                        fontFamily: "monospace",
                        wordBreak: "break-all",
                        color: attention ? "var(--ant-color-warning-text)" : undefined,
                      }}
                    >
                      {inst.guidancePath}
                    </div>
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
        title={preview ? `知识库规则 · ${label} ${instanceLabel(preview.inst)}` : ""}
        onCancel={() => !applying && setPreview(null)}
        footer={[
          <Button key="cancel" disabled={applying} onClick={() => setPreview(null)}>
            {state === "up_to_date" ? "关闭" : "取消"}
          </Button>,
          <Button
            key="ok"
            type="primary"
            loading={applying}
            disabled={state === "up_to_date"}
            onClick={() => void applyRules()}
          >
            {state ? okText(state) : "写入规则"}
          </Button>,
        ]}
      >
        {preview && state && (
          <div>
            <Space size="small" className="mb-2" wrap>
              {guidanceTag(state)}
              <Text type="secondary" style={{ fontSize: 12, wordBreak: "break-all" }}>
                {preview.data.guidancePath}
              </Text>
            </Space>
            <Alert
              type={state === "up_to_date" ? "success" : "info"}
              showIcon
              className="mb-2"
              message={actionText(state, file)}
              description="规则正文由知识库统一维护：以后升级有新版时会提示更新，所以这一段请不要手改（手改的内容会在更新时被换掉）。改写前会在同目录留备份。"
            />
            <Text strong style={{ fontSize: 12 }}>
              要写入的规则
            </Text>
            <pre style={{ ...preStyle, maxHeight: 220, marginTop: 4 }}>{preview.data.block}</pre>
            {state !== "up_to_date" && (
              <Collapse
                className="mt-2"
                size="small"
                defaultActiveKey={state === "legacy" ? ["diff"] : []}
                items={[
                  {
                    key: "diff",
                    label: `查看 ${file} 写入前后的全文对比`,
                    children: (
                      <div className="grid grid-cols-2 gap-2">
                        {(["current", "next"] as const).map((k) => (
                          <div key={k}>
                            <Text strong style={{ fontSize: 12 }}>
                              {k === "current" ? "现在" : "写入后"}
                            </Text>
                            <pre style={{ ...preStyle, height: 320, marginTop: 4 }}>
                              {preview.data[k] || "（空文件 / 文件不存在）"}
                            </pre>
                          </div>
                        ))}
                      </div>
                    ),
                  },
                ]}
              />
            )}
          </div>
        )}
      </Modal>
    </div>
  );
}
