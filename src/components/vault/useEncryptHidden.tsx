import { useCallback, useEffect, useState } from "react";
import { message, Modal } from "antd";
import { vaultApi } from "@/lib/api";
import { useAppStore } from "@/store";
import { ENCRYPT_SCOPE_NOTICE } from "./encryptNotice";
import { useVaultGate } from "./useVaultGate";

/**
 * 隐藏笔记页的「全部加密」：电脑端和手机端共用。
 *
 * 隐藏只是不显示，文件仍是明文；这里把还没加密的隐藏笔记一次性交给保险库（主密码，与隐藏 PIN 无关）。
 * `plainCount` 为 0 时不用显示按钮。`enabled = false`（手机端还没过 PIN）时先不查。
 */
export function useEncryptHidden(onDone: () => void, enabled = true) {
  const { ensureUnlocked, modal } = useVaultGate();
  const [plainCount, setPlainCount] = useState(0);

  const refreshCount = useCallback(async () => {
    try {
      setPlainCount(await vaultApi.countPlainHidden());
    } catch (e) {
      console.warn("[hidden] 查询未加密篇数失败:", e);
    }
  }, []);

  useEffect(() => {
    if (enabled) void refreshCount();
  }, [enabled, refreshCount]);

  const encryptAll = useCallback(async () => {
    if (!(await ensureUnlocked())) return;
    Modal.confirm({
      title: `加密全部 ${plainCount} 篇隐藏笔记？`,
      content: `${ENCRYPT_SCOPE_NOTICE}白板不会加密。`,
      okText: "全部加密",
      cancelText: "取消",
      centered: true,
      onOk: async () => {
        const hide = message.loading("正在加密…", 0);
        try {
          const r = await vaultApi.encryptHidden();
          if (r.failed > 0) message.warning(`已加密 ${r.done} 篇，${r.failed} 篇失败（保留原状）`);
          else message.success(`已加密 ${r.done} 篇隐藏笔记`);
        } catch (e) {
          message.error(String(e));
        } finally {
          hide();
          void refreshCount();
          useAppStore.getState().bumpNotesRefresh();
          onDone();
        }
      },
    });
  }, [ensureUnlocked, plainCount, refreshCount, onDone]);

  return { plainCount, refreshCount, encryptAll, modal };
}
