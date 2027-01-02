import { useCallback } from "react";
import { message, Modal } from "antd";
import { vaultApi } from "@/lib/api";
import { useAppStore } from "@/store";
import type { Folder } from "@/types";
import { ENCRYPT_SCOPE_NOTICE } from "./encryptNotice";
import { useVaultGate } from "./useVaultGate";

/**
 * 文件夹右键 / 长按菜单的「加密文件夹 / 取消文件夹加密」：电脑端侧栏和手机笔记页共用。
 *
 * - 先确保保险库解锁（没设主密码弹设置），再二次确认，最后批量加 / 解密并刷新树和列表
 * - `inherited`：这个文件夹自己没标，但祖先是加密文件夹 —— 只提示，不让单独取消（取消要到祖先上操作）
 */
export function useFolderEncrypt() {
  const { ensureUnlocked, modal } = useVaultGate();

  const toggle = useCallback(
    async (folder: Folder, inherited: boolean) => {
      if (inherited && !folder.is_encrypted) {
        Modal.info({
          title: "上级文件夹已加密",
          content: "这个文件夹在一个加密文件夹里面，里面的笔记已经自动加密。要取消，请在上级加密文件夹上操作。",
          okText: "知道了",
          centered: true,
        });
        return;
      }
      if (!(await ensureUnlocked())) return;
      const encrypting = !folder.is_encrypted;
      Modal.confirm({
        title: encrypting ? `加密「${folder.name}」？` : `取消「${folder.name}」的加密？`,
        content: encrypting
          ? `里面（含子文件夹）的笔记会全部加密，之后新建或移进来的笔记也自动加密。${ENCRYPT_SCOPE_NOTICE}`
          : "里面的笔记会全部还原成普通笔记，可被搜索和 AI 读取。",
        okText: encrypting ? "加密" : "取消加密",
        cancelText: "取消",
        centered: true,
        onOk: async () => {
          const hide = message.loading(encrypting ? "正在加密…" : "正在解密…", 0);
          try {
            const r = encrypting
              ? await vaultApi.encryptFolder(folder.id)
              : await vaultApi.decryptFolder(folder.id);
            const verb = encrypting ? "加密" : "解密";
            if (r.failed > 0) message.warning(`已${verb} ${r.done} 篇，${r.failed} 篇失败（保留原状）`);
            else message.success(encrypting ? `已加密文件夹（${r.done} 篇笔记）` : `已取消加密（${r.done} 篇笔记）`);
          } catch (e) {
            message.error(String(e));
          } finally {
            hide();
            const s = useAppStore.getState();
            s.bumpFoldersRefresh();
            s.bumpNotesRefresh();
          }
        },
      });
    },
    [ensureUnlocked],
  );

  return { toggle, modal };
}
