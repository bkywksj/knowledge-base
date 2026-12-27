import { Store } from "@tauri-apps/plugin-store";

import { WHATS_NEW_STORAGE_KEY } from "@/lib/whatsNew";
import { SETTINGS_STORE_FILE } from "@/lib/appFlavor";

/**
 * 「新功能」弹窗的两项偏好：上次看过的版本、是否关闭弹窗。
 *
 * 为什么不只放 localStorage：有用户反馈 v3.9.0 每次启动都弹、点「知道了」也记不住。
 * WebView2 的 localStorage 是延迟落盘的，进程被强退 / 数据目录被清理时会丢；
 * 这里改为写 settings.json（tauri-plugin-store，立即 save 落盘），localStorage 只作兜底与旧数据迁移。
 * 与 homeWidgets 同样用**独立键**，不进主 store 的 persist 清单。
 */

/** 与 `@/store/index.ts` 的 STORE_FILE 同口径（dev / prod 数据隔离） */
const STORE_FILE = SETTINGS_STORE_FILE;

const LAST_SEEN_KEY = "whatsNewLastSeenVersion";
const DISABLED_KEY = "whatsNewDisabled";
const DISABLED_LS_KEY = "kb.whatsNew.disabled";

export interface WhatsNewPrefs {
  lastSeen: string | null;
  disabled: boolean;
}

function lsGet(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function lsSet(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // localStorage 不可用时以 settings.json 为准
  }
}

export async function loadWhatsNewPrefs(): Promise<WhatsNewPrefs> {
  let lastSeen: string | null = null;
  let disabled: boolean | null = null;
  try {
    const store = await Store.load(STORE_FILE);
    const v = await store.get<unknown>(LAST_SEEN_KEY);
    if (typeof v === "string" && v) lastSeen = v;
    const d = await store.get<unknown>(DISABLED_KEY);
    if (typeof d === "boolean") disabled = d;
  } catch {
    // 读不到就退回 localStorage
  }
  // 旧版本只写过 localStorage：兜底读它（也算迁移）
  if (lastSeen == null) lastSeen = lsGet(WHATS_NEW_STORAGE_KEY);
  if (disabled == null) disabled = lsGet(DISABLED_LS_KEY) === "1";
  return { lastSeen, disabled };
}

async function writeStore(key: string, value: unknown): Promise<void> {
  try {
    const store = await Store.load(STORE_FILE);
    await store.set(key, value);
    await store.save();
  } catch {
    // 静默：localStorage 那份还在
  }
}

/** 记下已看过的版本（两处都写） */
export async function saveWhatsNewSeen(version: string): Promise<void> {
  if (!version) return;
  lsSet(WHATS_NEW_STORAGE_KEY, version);
  await writeStore(LAST_SEEN_KEY, version);
}

/** 设置页开关：关闭后更新也不再弹「新功能」 */
export async function setWhatsNewDisabled(disabled: boolean): Promise<void> {
  lsSet(DISABLED_LS_KEY, disabled ? "1" : "0");
  await writeStore(DISABLED_KEY, disabled);
}
