import { useCallback, useRef, useState } from "react";
import { message } from "antd";
import { vaultApi } from "@/lib/api";
import type { Folder } from "@/types";
import { VaultModal } from "./VaultModal";

/**
 * 「先确保保险库已解锁」的通用入口：没设主密码弹设置、锁着弹解锁，成功 resolve(true)、取消 resolve(false)。
 *
 * 用法：
 * ```tsx
 * const vault = useVaultGate();
 * if (!(await vault.ensureUnlocked())) return;
 * ...
 * return <>{...}{vault.modal}</>;
 * ```
 */
export function useVaultGate() {
  const [state, setState] = useState<{ open: boolean; mode: "setup" | "unlock" }>({
    open: false,
    mode: "unlock",
  });
  const resolver = useRef<((ok: boolean) => void) | null>(null);

  const finish = useCallback((ok: boolean) => {
    const r = resolver.current;
    resolver.current = null;
    setState((s) => ({ ...s, open: false }));
    r?.(ok);
  }, []);

  const ensureUnlocked = useCallback(async (): Promise<boolean> => {
    let status;
    try {
      status = await vaultApi.status();
    } catch (e) {
      message.error(`读取保险库状态失败：${e}`);
      return false;
    }
    if (status === "unlocked") return true;
    // 上一个还没答复就又来一次：先当作取消
    resolver.current?.(false);
    return new Promise<boolean>((resolve) => {
      resolver.current = resolve;
      setState({ open: true, mode: status === "notset" ? "setup" : "unlock" });
    });
  }, []);

  const modal = (
    <VaultModal
      open={state.open}
      mode={state.mode}
      onSuccess={() => finish(true)}
      onClose={() => {
        // VaultModal 成功时会先 onSuccess 再 onClose；resolver 已清空就什么也不做
        if (resolver.current) finish(false);
      }}
    />
  );

  return { ensureUnlocked, modal };
}

/** 文件夹自身或任一祖先标了加密（加密文件夹的子文件夹也算加密区） */
export function isFolderEncrypted(folders: Folder[], folderId: number | null | undefined): boolean {
  if (folderId == null) return false;
  const byId = new Map<number, Folder>();
  const walk = (list: Folder[]) => {
    for (const f of list) {
      byId.set(f.id, f);
      if (f.children?.length) walk(f.children);
    }
  };
  walk(folders);
  let cur = byId.get(folderId);
  let guard = 0;
  while (cur && guard++ < 256) {
    if (cur.is_encrypted) return true;
    cur = cur.parent_id != null ? byId.get(cur.parent_id) : undefined;
  }
  return false;
}
