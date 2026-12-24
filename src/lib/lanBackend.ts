/**
 * 手机端局域网同步源的小工具：同名区分、认出「扫的还是同一台电脑」。
 *
 * 局域网源的名字默认取主机的设备名（电脑主机名 / 手机机型），两台主机同名、
 * 或同一台电脑扫了两次，同步列表里就是两个一模一样的「Ye」，分不清哪个是哪个。
 */
import type { SyncBackend } from "@/types";

/** 局域网源 configJson 里界面用得到的字段（令牌不回传前端，这里也不需要） */
export interface LanConfigLite {
  hosts?: string[];
  port?: number;
  fp?: string;
}

export function parseLanConfig(configJson: string): LanConfigLite {
  try {
    const v = JSON.parse(configJson) as LanConfigLite;
    return v && typeof v === "object" ? v : {};
  } catch {
    return {};
  }
}

/** 主机的第一个地址（卡片上显示，区分同名的源）；拿不到返回 null */
export function lanAddress(b: Pick<SyncBackend, "kind" | "configJson">): string | null {
  if (b.kind !== "lan") return null;
  const cfg = parseLanConfig(b.configJson);
  const h = cfg.hosts?.find((x) => typeof x === "string" && x.trim());
  if (!h) return null;
  return h.includes(":") || !cfg.port ? h : `${h}:${cfg.port}`;
}

/** 已经配对过同一台主机（证书指纹相同）的局域网源：重新扫码应更新它，而不是再加一个 */
export function findSamePairing<T extends Pick<SyncBackend, "kind" | "configJson">>(
  backends: T[],
  fp: string,
): T | undefined {
  const want = fp.trim().toLowerCase();
  if (!want) return undefined;
  return backends.find((b) => b.kind === "lan" && (parseLanConfig(b.configJson).fp ?? "").toLowerCase() === want);
}

/**
 * 新增局域网源时的名字：和已有的同步源重名就在后面带上主机地址，还重名再加序号。
 * `taken` 是其它同步源的名字（编辑时不含自己）
 */
export function uniqueLanName(name: string, hosts: string[], taken: string[]): string {
  const used = new Set(taken.map((n) => n.trim()));
  const base = name.trim();
  if (!used.has(base)) return base;
  const host = hosts.find((h) => h.trim())?.trim();
  const withHost = host ? `${base}（${host}）` : base;
  if (!used.has(withHost)) return withHost;
  for (let i = 2; ; i++) {
    const n = `${withHost} ${i}`;
    if (!used.has(n)) return n;
  }
}
