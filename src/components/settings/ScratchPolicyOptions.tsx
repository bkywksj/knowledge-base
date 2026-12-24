import { useEffect, useState } from "react";
import { App as AntdApp, Checkbox } from "antd";
import { scratchPolicyApi } from "@/lib/api";
import type { ScratchPolicy } from "@/types";

/**
 * 「临时打开的文件」开关（电脑端同步设置页）。
 *
 * 双击 / 拖进来「临时编辑」的外部 .md：改动照常写回原文件，但它不是知识库内容，
 * 默认不同步到其它设备、不存历史版本（用户反馈：只是打开看看顺手改了几处，也被记录、推到了手机上）。
 * 想要以前的行为可以在这里打开。逻辑见 Rust `services::scratch_policy`
 */
export function ScratchPolicyOptions() {
  const { message } = AntdApp.useApp();
  const [policy, setPolicy] = useState<ScratchPolicy | null>(null);

  useEffect(() => {
    scratchPolicyApi
      .get()
      .then(setPolicy)
      .catch((e) => message.error(`读取临时文件设置失败：${e}`));
  }, [message]);

  const update = async (patch: Partial<ScratchPolicy>) => {
    if (!policy) return;
    const prev = policy;
    const next = { ...policy, ...patch };
    setPolicy(next);
    try {
      setPolicy(await scratchPolicyApi.set(next));
    } catch (e) {
      message.error(`保存失败：${e}`);
      setPolicy(prev);
    }
  };

  return (
    <div>
      <div style={{ fontSize: 13, fontWeight: 500, marginBottom: 4 }}>临时打开的文件</div>
      <div style={{ fontSize: 12, opacity: 0.65, marginBottom: 8, lineHeight: 1.6 }}>
        以「临时编辑」方式打开的外部 .md，改动始终写回原文件。下面两项默认不勾：只是打开看看、顺手改几处，不会被记成历史版本或推到其它设备。转成正式笔记后照常同步。
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
        <Checkbox
          className="kb-setsync-item"
          disabled={!policy}
          checked={policy?.sync ?? false}
          onChange={(e) => void update({ sync: e.target.checked })}
        >
          同步到其它设备
          <span style={{ fontSize: 12, opacity: 0.6, marginLeft: 8 }}>
            含文中的图片附件；关掉后已经同步过去的不会从其它设备上删除，只是不再更新
          </span>
        </Checkbox>
        <Checkbox
          className="kb-setsync-item"
          disabled={!policy}
          checked={policy?.snapshot ?? false}
          onChange={(e) => void update({ snapshot: e.target.checked })}
        >
          自动保存历史版本
          <span style={{ fontSize: 12, opacity: 0.6, marginLeft: 8 }}>手动「存档当前版本」不受影响</span>
        </Checkbox>
      </div>
    </div>
  );
}
