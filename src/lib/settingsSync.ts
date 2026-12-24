/**
 * 设置同步：正文排版 / AI 模型配置 / 界面偏好 / 应用行为，跟着多端同步走，**应用前先让用户确认**。
 *
 * 和笔记同步的区别：
 * - 笔记是逐条合并、自动落库；设置是「一台设备改了，其它设备下次同步时弹窗列出变化，勾选后才替换」。
 *   设置往往因设备而异（手机想要大字号、电脑想要宽列），自动覆盖会让人以为设置丢了。
 * - 远端只有一个文件 `settings/profile.json`（后端原样存取，见 commands/sync_v1.rs），每个分类一段：
 *   `{ updatedAt, device, hash, data }`。谁最后改了就整段上传，别的设备按段比对。
 *
 * 每台设备、每个同步源各记一份状态（app_config `settings_sync.state.<id>`）：
 * - `hash`：上次同步时本机这类设置的指纹 → 判断本机改没改过
 * - `remoteAt`：上次处理过的远端版本时间 → 判断远端有没有新版本
 * - `seen`：上次处理过的远端内容 → 用户拒绝过的项，远端没再变就不再问
 *
 * 不同步的：API Key、同步源本身（凭据）、只对本机有意义的设置（窗口 / 缩放 / 本库 id / 本机路径，
 * 见 store 的 DEVICE_LOCAL_PERSIST_KEYS 和 configShare 的 PORTABLE_CONFIG_KEYS）。
 * 模型服务只增改不删：别的设备删了某个模型，本机不跟着删（删了这台设备上的 Key 就没了）。
 */

import { aiModelApi, configApi, syncV1Api } from "@/lib/api";
import { applyEnvelope, exportBundle, isPortableConfigKey, SECRET_CONFIG_KEYS } from "@/lib/configShare";
import {
  collectPortablePrefs,
  EDITOR_FONT_LABELS,
  EDITOR_HEADING_FONT_FOLLOW,
  EDITOR_PARAGRAPH_SPACING_LABELS,
  EDITOR_READING_WIDTH_LABELS,
  EDITOR_RULE_LABELS,
  EDITOR_TABLE_DENSITY_LABELS,
} from "@/store";
import type { AiModel, AiModelInput } from "@/types";

// ─── 分类 ─────────────────────────────────────────

export type SettingsSyncCategory = "typography" | "aiModels" | "uiPrefs" | "appConfig";

export const SETTINGS_SYNC_CATEGORIES: {
  key: SettingsSyncCategory;
  label: string;
  desc: string;
  defaultOn: boolean;
}[] = [
  {
    key: "typography",
    label: "正文排版",
    desc: "字体、字号、行距、段间距、阅读列宽、首行缩进、标题编号等",
    defaultOn: true,
  },
  {
    key: "aiModels",
    label: "AI 模型配置",
    desc: "服务商、地址、模型和限额；API Key 不同步，每台设备自己填",
    defaultOn: true,
  },
  {
    key: "uiPrefs",
    label: "界面与编辑器",
    desc: "主题、自动保存、默认视图、列表显示等",
    defaultOn: false,
  },
  {
    key: "appConfig",
    label: "应用行为",
    desc: "待办提醒与提醒音、功能模块、快捷键、MCP 权限等",
    defaultOn: false,
  },
];

/** 「正文排版」包含的 settings store 键（都在 collectPortablePrefs 里） */
export const TYPOGRAPHY_KEYS = [
  "editorFontFamily",
  "editorHeadingFontFamily",
  "editorFontSize",
  "editorLineHeight",
  "editorParagraphSpacing",
  "editorCodeFontSize",
  "editorReadingWidth",
  "editorPaper",
  "editorRuleLines",
  "editorFirstLineIndent",
  "editorHeadingNumber",
  "editorHeadingNumberFormat",
  "editorHeadingNumberStartLevel",
  "editorHeadingNumberSkipManual",
  "editorGuideLine",
  "editorTableVCenter",
  "editorTableDensity",
] as const;

const TYPOGRAPHY_SET = new Set<string>(TYPOGRAPHY_KEYS);

/**
 * 「界面与编辑器」里不同步的键：随手就会切换的面板状态 / 窗口行为。
 * 同步它们的话，在一台设备上开关一下大纲，另一台就要弹一次确认
 */
const UI_PREFS_SKIP = new Set<string>([
  "alwaysOnTop",
  "sidePanelVisible",
  "narrowPanelPinned",
  "notesPanelTab",
  "outlineVisible",
  "notesShowOnlyFolders",
  "notesListColumnPrefs",
]);

// ─── 数据形状 ─────────────────────────────────────

/** 同步用的模型配置：不含 Key，按名字对应 */
export interface AiModelSync {
  name: string;
  provider: string;
  api_url: string;
  model_id: string;
  max_context: number | null;
  max_tokens: number | null;
  limits_source: AiModel["limits_source"];
  max_output: number | null;
}

export type CategoryData = Record<string, unknown> | AiModelSync[];

export interface RemoteCategory {
  updatedAt: string;
  /** 给用户看的来源，如「Android 手机」 */
  device: string;
  hash: string;
  data: CategoryData;
}

export interface RemoteProfile {
  version: 1;
  categories: Partial<Record<SettingsSyncCategory, RemoteCategory>>;
}

export interface CategoryState {
  hash: string;
  remoteAt: string | null;
  seen: CategoryData | null;
}

export type SyncState = Partial<Record<SettingsSyncCategory, CategoryState>>;

/** 弹窗里的一项 */
export interface SettingsDiffItem {
  /** 分类内唯一：设置键名，模型是 `model:<名字>` */
  id: string;
  category: SettingsSyncCategory;
  label: string;
  local: string;
  remote: string;
}

// ─── 纯函数：指纹 / 比对 / 决策（有单测） ────────────

/** 键排序后的 JSON：同样的内容不管键顺序都得到同一串 */
export function stableStringify(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(stableStringify).join(",")}]`;
  if (v && typeof v === "object") {
    const o = v as Record<string, unknown>;
    return `{${Object.keys(o)
      .filter((k) => o[k] !== undefined)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${stableStringify(o[k])}`)
      .join(",")}}`;
  }
  return JSON.stringify(v ?? null);
}

/**
 * 内容指纹（cyrb53，53 位）。只用来判断「变没变」，不需要抗碰撞；
 * 不用 crypto.subtle：安卓 WebView 的 http://tauri.localhost 不一定算安全上下文
 */
export function contentHash(v: unknown): string {
  const s = stableStringify(v);
  let h1 = 0xdeadbeef;
  let h2 = 0x41c6ce57;
  for (let i = 0; i < s.length; i++) {
    const ch = s.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
  }
  h1 = Math.imul(h1 ^ (h1 >>> 16), 2246822507) ^ Math.imul(h2 ^ (h2 >>> 13), 3266489909);
  h2 = Math.imul(h2 ^ (h2 >>> 16), 2246822507) ^ Math.imul(h1 ^ (h1 >>> 13), 3266489909);
  return (4294967296 * (2097151 & h2) + (h1 >>> 0)).toString(36);
}

const same = (a: unknown, b: unknown) => stableStringify(a) === stableStringify(b);

export type Decision = "none" | "record" | "upload" | "ask";

/**
 * 一个分类这次该做什么：
 * - 两边一样 → record（只记状态）
 * - 远端有本机没处理过的新版本 → ask（两边都改过也是问：让用户看清楚再选）
 * - 本机改过 / 远端还没有 → upload
 */
export function decide(localHash: string, st: CategoryState | undefined, remote: RemoteCategory | undefined): Decision {
  if (remote && remote.hash === localHash) {
    return st && st.hash === localHash && st.remoteAt === remote.updatedAt ? "none" : "record";
  }
  if (remote && remote.updatedAt !== (st?.remoteAt ?? null)) return "ask";
  if (!remote || !st || st.hash !== localHash) return "upload";
  return "none";
}

/**
 * 弹窗处理完一个分类后要不要把本机结果推出去：
 * 本机在上次同步后自己改过（有上次的状态且指纹变了），并且选完后和远端还不一样。
 * 不推的话，「这次不用」保留下来的本机改动别的设备永远收不到（直到本机再改一次）
 */
export function shouldPushAfterPrompt(
  prev: CategoryState | undefined,
  localHashBefore: string,
  localHashAfter: string,
  remoteHash: string,
): boolean {
  return !!prev && prev.hash !== localHashBefore && localHashAfter !== remoteHash;
}

function asRecord(d: CategoryData | null | undefined): Record<string, unknown> {
  return d && !Array.isArray(d) ? d : {};
}

function asModels(d: CategoryData | null | undefined): AiModelSync[] {
  return Array.isArray(d) ? d : [];
}

/**
 * 列出要问用户的项：远端和本机不一样，且远端这一项相对上次处理过的版本（seen）变过。
 * 用户上次没勾的项，远端没再改就不会每次同步都冒出来。
 */
export function diffCategory(
  category: SettingsSyncCategory,
  local: CategoryData,
  remote: CategoryData,
  seen: CategoryData | null,
): SettingsDiffItem[] {
  if (category === "aiModels") return diffModels(asModels(local), asModels(remote), seen ? asModels(seen) : null);
  const l = asRecord(local);
  const r = asRecord(remote);
  const s = seen ? asRecord(seen) : null;
  const items: SettingsDiffItem[] = [];
  for (const key of Object.keys(r)) {
    if (r[key] === undefined || same(l[key], r[key])) continue;
    if (s && key in s && same(s[key], r[key])) continue;
    items.push({
      id: key,
      category,
      label: settingLabel(key),
      local: formatValue(key, l[key]),
      remote: formatValue(key, r[key]),
    });
  }
  return items;
}

function modelSummary(m: AiModelSync): string {
  return `${m.provider} · ${m.model_id} · ${m.api_url}`;
}

function diffModels(local: AiModelSync[], remote: AiModelSync[], seen: AiModelSync[] | null): SettingsDiffItem[] {
  const byName = new Map(local.map((m) => [m.name, m]));
  const seenByName = seen ? new Map(seen.map((m) => [m.name, m])) : null;
  const items: SettingsDiffItem[] = [];
  for (const m of remote) {
    const mine = byName.get(m.name);
    if (mine && same(mine, m)) continue;
    const prev = seenByName?.get(m.name);
    if (prev && same(prev, m)) continue;
    items.push({
      id: `model:${m.name}`,
      category: "aiModels",
      label: mine ? `模型「${m.name}」` : `新增模型「${m.name}」`,
      // 弹窗显示成「本机 无 → …」
      local: mine ? modelSummary(mine) : "无",
      remote: modelSummary(m),
    });
  }
  return items;
}

// ─── 显示用：名称 / 取值 ──────────────────────────

const LABELS: Record<string, string> = {
  // 正文排版
  editorFontFamily: "正文字体",
  editorHeadingFontFamily: "标题字体",
  editorFontSize: "正文字号",
  editorLineHeight: "行距",
  editorParagraphSpacing: "段间距",
  editorCodeFontSize: "代码块字号",
  editorReadingWidth: "阅读列宽",
  editorPaper: "纸张卡片",
  editorRuleLines: "背景纹理",
  editorFirstLineIndent: "首行缩进",
  editorHeadingNumber: "标题编号",
  editorHeadingNumberFormat: "标题编号格式",
  editorHeadingNumberStartLevel: "标题编号起始级别",
  editorHeadingNumberSkipManual: "标题已手写编号时不再编号",
  editorGuideLine: "缩进参考线",
  editorTableVCenter: "表格文字垂直居中",
  editorTableDensity: "表格行距",
  // 界面与编辑器
  lightTheme: "浅色主题",
  darkTheme: "深色主题",
  themeCategory: "明暗模式",
  autoHideActivityBar: "自动隐藏左侧栏",
  activityBarShowLabels: "左侧栏显示文字",
  focusModeKeepTabs: "专注模式保留标签页",
  editorHighlightShortcut: "高亮快捷键",
  autoSaveEnabled: "自动保存",
  autoSaveDelay: "自动保存延迟（毫秒）",
  pasteCodeAsBlock: "粘贴代码自动转代码块",
  defaultViewMode: "笔记默认视图",
  tasksDefaultView: "待办默认视图",
  tasksCalendarColorBy: "待办日历着色依据",
  outlinePosition: "大纲位置",
  listDensity: "列表密度",
  listPageSize: "每页条数",
  notesCollapseFoldersOnStartup: "启动时折叠文件夹",
  notesTreeGuideLines: "笔记树参考线",
  themeOverridesEnabled: "自定义主题",
  customAccent: "主题色",
  customBgDim: "背景遮罩",
  customBgBlur: "背景模糊",
  customBgFit: "背景填充方式",
  customSurfaceAlpha: "面板不透明度",
  // 应用行为
  all_day_reminder_time: "全天待办提醒时间",
  start_minimized: "启动时最小化",
  "window.close_action": "关闭窗口时",
  "update.auto_check": "自动检查更新",
  "update.install_timing": "更新安装时机",
  reminder_sound_enabled: "提醒音",
  reminder_sound_normal: "普通提醒音",
  reminder_sound_urgent: "紧急提醒音",
  reminder_sound_volume: "提醒音量",
  reminder_sound_repeat: "提醒音重复",
  task_recognize_mode: "待办识别方式",
  enabled_views: "功能模块",
  mobile_dashboard_items: "手机首页卡片",
  mobile_tab_keys: "手机底部标签",
  ai_writable: "允许 AI 修改笔记",
  mcp_tool_whitelist: "MCP 工具白名单",
  mcp_external_writable: "允许外部 MCP 修改笔记",
};

export function settingLabel(key: string): string {
  if (LABELS[key]) return LABELS[key];
  if (key.startsWith("shortcut.")) return `快捷键：${key.slice("shortcut.".length)}`;
  return key;
}

export function formatValue(key: string, v: unknown): string {
  if (v === undefined || v === null || v === "") return "未设置";
  if (typeof v === "boolean" || v === "true" || v === "false") return v === true || v === "true" ? "开" : "关";
  if (key === "editorFontFamily" || key === "editorHeadingFontFamily") {
    if (v === EDITOR_HEADING_FONT_FOLLOW) return "跟随正文";
    return EDITOR_FONT_LABELS[v as keyof typeof EDITOR_FONT_LABELS] ?? String(v);
  }
  if (key === "editorParagraphSpacing" && typeof v === "number") return EDITOR_PARAGRAPH_SPACING_LABELS[v] ?? `${v}em`;
  if (key === "editorReadingWidth" && typeof v === "number") return EDITOR_READING_WIDTH_LABELS[v] ?? `${v}px`;
  if (key === "editorCodeFontSize" && v === 0) return "跟随正文";
  if (key === "editorRuleLines") return EDITOR_RULE_LABELS[v as keyof typeof EDITOR_RULE_LABELS] ?? String(v);
  if (key === "editorTableDensity") return EDITOR_TABLE_DENSITY_LABELS[v as keyof typeof EDITOR_TABLE_DENSITY_LABELS] ?? String(v);
  if (Array.isArray(v)) return `${v.length} 项`;
  if (typeof v === "object") return "已自定义";
  // app_config 里的列表是 JSON 字符串
  if (typeof v === "string" && v.startsWith("[")) {
    try {
      const arr = JSON.parse(v);
      if (Array.isArray(arr)) return `${arr.length} 项`;
    } catch {
      /* 不是 JSON 就原样显示 */
    }
  }
  const s = String(v);
  return s.length > 40 ? `${s.slice(0, 40)}…` : s;
}

// ─── 本机读写 ─────────────────────────────────────

const CATEGORIES_KEY = "settings_sync.categories";
const stateKey = (backendId: number) => `settings_sync.state.${backendId}`;

async function readConfig(key: string): Promise<string | null> {
  try {
    const v = await configApi.get(key);
    return v || null;
  } catch {
    return null;
  }
}

/** 本机勾选了同步哪些分类（没设置过 = 默认：正文排版 + AI 模型配置） */
export async function loadEnabledCategories(): Promise<SettingsSyncCategory[]> {
  const raw = await readConfig(CATEGORIES_KEY);
  if (raw) {
    try {
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) {
        const known = new Set(SETTINGS_SYNC_CATEGORIES.map((c) => c.key));
        return arr.filter((k): k is SettingsSyncCategory => known.has(k));
      }
    } catch {
      /* 坏值按默认 */
    }
  }
  return SETTINGS_SYNC_CATEGORIES.filter((c) => c.defaultOn).map((c) => c.key);
}

export async function saveEnabledCategories(cats: SettingsSyncCategory[]): Promise<void> {
  await configApi.set(CATEGORIES_KEY, JSON.stringify(cats));
}

async function loadState(backendId: number): Promise<SyncState> {
  const raw = await readConfig(stateKey(backendId));
  if (!raw) return {};
  try {
    const v = JSON.parse(raw);
    return v && typeof v === "object" ? (v as SyncState) : {};
  } catch {
    return {};
  }
}

async function saveState(backendId: number, st: SyncState): Promise<void> {
  await configApi.set(stateKey(backendId), JSON.stringify(st));
}

function toModelSync(m: AiModel): AiModelSync {
  return {
    name: m.name,
    provider: m.provider,
    api_url: m.api_url,
    model_id: m.model_id,
    max_context: m.max_context > 0 ? m.max_context : null,
    max_tokens: m.max_tokens,
    limits_source: m.limits_source,
    max_output: m.max_output,
  };
}

/** 收集本机某个分类的当前值 */
export async function collectLocal(category: SettingsSyncCategory): Promise<CategoryData> {
  switch (category) {
    case "typography": {
      const prefs = collectPortablePrefs();
      return Object.fromEntries(TYPOGRAPHY_KEYS.filter((k) => k in prefs).map((k) => [k, prefs[k]]));
    }
    case "uiPrefs": {
      const prefs = collectPortablePrefs();
      return Object.fromEntries(
        Object.entries(prefs).filter(([k]) => !TYPOGRAPHY_SET.has(k) && !UI_PREFS_SKIP.has(k)),
      );
    }
    case "appConfig": {
      const out: Record<string, string> = {};
      for (const { key, value } of await configApi.getAll()) {
        if (isPortableConfigKey(key) && !SECRET_CONFIG_KEYS.has(key)) out[key] = value;
      }
      return out;
    }
    case "aiModels":
      return (await aiModelApi.list()).map(toModelSync).sort((a, b) => a.name.localeCompare(b.name));
  }
}

/** 远端文件上显示的来源设备 */
export function deviceLabel(ua: string = navigator.userAgent): string {
  if (/Android/i.test(ua)) return "Android 手机";
  if (/iPhone|iPad/i.test(ua)) return "iPhone / iPad";
  if (/Mac OS X|Macintosh/i.test(ua)) return "Mac 电脑";
  if (/Windows/i.test(ua)) return "Windows 电脑";
  if (/Linux/i.test(ua)) return "Linux 电脑";
  return "其它设备";
}

export function parseProfile(raw: string | null): RemoteProfile | null {
  if (!raw) return { version: 1, categories: {} };
  try {
    const v = JSON.parse(raw);
    if (v && typeof v === "object" && v.categories && typeof v.categories === "object") return v as RemoteProfile;
  } catch {
    /* 落到下面 */
  }
  return null;
}

// ─── 应用用户勾选的项 ──────────────────────────────

/** 把勾选的项写进本机，返回写入条数和错误 */
export async function applyItems(
  items: SettingsDiffItem[],
  remote: Partial<Record<SettingsSyncCategory, RemoteCategory>>,
): Promise<{ applied: number; errors: string[] }> {
  const errors: string[] = [];
  let applied = 0;

  // 设置项：拼成配置包，复用「导入配置」的写入（带取值校验、功能模块重载）
  const uiPrefs: Record<string, unknown> = {};
  const appConfig: Record<string, string> = {};
  for (const it of items) {
    if (it.category === "typography" || it.category === "uiPrefs") {
      uiPrefs[it.id] = asRecord(remote[it.category]?.data)[it.id];
    } else if (it.category === "appConfig") {
      const v = asRecord(remote.appConfig?.data)[it.id];
      if (typeof v === "string") appConfig[it.id] = v;
    }
  }
  if (Object.keys(uiPrefs).length + Object.keys(appConfig).length > 0) {
    const summary = await applyEnvelope(
      exportBundle({
        uiPrefs: Object.keys(uiPrefs).length ? uiPrefs : undefined,
        appConfig: Object.keys(appConfig).length ? appConfig : undefined,
      }),
    );
    applied += summary.uiPrefs + summary.appConfig;
    errors.push(...summary.errors);
  }

  // 模型：有同名的改地址 / 模型（Key 不传 = 保留本机的），没有的新建（不带 Key）
  const modelItems = items.filter((it) => it.category === "aiModels");
  if (modelItems.length > 0) {
    const remoteModels = new Map(asModels(remote.aiModels?.data).map((m) => [m.name, m]));
    const localByName = new Map((await aiModelApi.list()).map((m) => [m.name, m]));
    for (const it of modelItems) {
      const m = remoteModels.get(it.id.slice("model:".length));
      if (!m) continue;
      const input: AiModelInput = {
        name: m.name,
        provider: m.provider,
        api_url: m.api_url,
        model_id: m.model_id,
        max_context: m.max_context,
        max_tokens: m.max_tokens,
        limits_source: m.limits_source,
        max_output: m.max_output,
      };
      try {
        const mine = localByName.get(m.name);
        if (mine) await aiModelApi.update(mine.id, input);
        else await aiModelApi.create({ ...input, api_key: null });
        applied += 1;
      } catch (e) {
        errors.push(`模型「${m.name}」写入失败：${e}`);
      }
    }
  }
  return { applied, errors };
}

// ─── 一次同步 ─────────────────────────────────────

export interface SettingsSyncPrompt {
  items: SettingsDiffItem[];
  /** 各分类的来源，用于弹窗说明 */
  sources: { category: SettingsSyncCategory; device: string; updatedAt: string }[];
}

/** 返回用户勾选要应用的项；null = 这次不用 */
export type AskUser = (prompt: SettingsSyncPrompt) => Promise<SettingsDiffItem[] | null>;

let running = false;

/**
 * 对一个同步源跑一次设置同步：本机改过的上传，远端有新版本的问用户。
 * 同一时间只跑一个（弹窗等用户时别的同步源的触发直接跳过，下次同步再来）。
 * 返回实际应用的条数（没问 / 没应用为 0）。
 */
export async function runSettingsSync(
  backendId: number,
  ask: AskUser,
): Promise<{ applied: number; uploaded: SettingsSyncCategory[]; errors: string[] }> {
  const result = { applied: 0, uploaded: [] as SettingsSyncCategory[], errors: [] as string[] };
  if (running) return result;
  running = true;
  try {
    const cats = await loadEnabledCategories();
    if (cats.length === 0) return result;
    const profile = parseProfile(await syncV1Api.readSettings(backendId));
    // 远端文件坏了（别的版本写的 / 被人手改）：不覆盖，免得把别的设备的设置冲掉
    if (!profile) {
      result.errors.push("远端设置文件无法解析，已跳过设置同步");
      return result;
    }
    const state = await loadState(backendId);
    const local: Partial<Record<SettingsSyncCategory, { data: CategoryData; hash: string }>> = {};
    const toUpload: SettingsSyncCategory[] = [];
    const toAsk: SettingsSyncCategory[] = [];
    for (const c of cats) {
      const data = await collectLocal(c);
      const hash = contentHash(data);
      local[c] = { data, hash };
      const remote = profile.categories[c];
      switch (decide(hash, state[c], remote)) {
        case "record":
          state[c] = { hash, remoteAt: remote!.updatedAt, seen: remote!.data };
          break;
        case "upload":
          toUpload.push(c);
          break;
        case "ask":
          toAsk.push(c);
          break;
      }
    }

    if (toUpload.length > 0) {
      const now = new Date().toISOString();
      const device = deviceLabel();
      for (const c of toUpload) {
        const { data, hash } = local[c]!;
        profile.categories[c] = { updatedAt: now, device, hash, data };
      }
      await syncV1Api.writeSettings(backendId, JSON.stringify({ ...profile, version: 1 }));
      for (const c of toUpload) {
        const { data, hash } = local[c]!;
        state[c] = { hash, remoteAt: now, seen: data };
      }
      result.uploaded = toUpload;
    }
    // 先把上传 / 记录的状态落下：等用户确认期间应用被关掉，也不会重复上传
    await saveState(backendId, state);

    if (toAsk.length > 0) {
      // 本机在上次同步后也改过（两边都改了）：用户选完后本机的值要推出去，见 shouldPushAfterPrompt
      const before = new Map(toAsk.map((c) => [c, { prev: state[c], hash: local[c]!.hash }]));
      const items = toAsk.flatMap((c) =>
        diffCategory(c, local[c]!.data, profile.categories[c]!.data, state[c]?.seen ?? null),
      );
      let chosen: SettingsDiffItem[] | null = [];
      if (items.length > 0) {
        chosen = await ask({
          items,
          sources: toAsk
            .filter((c) => items.some((it) => it.category === c))
            .map((c) => ({
              category: c,
              device: profile.categories[c]!.device,
              updatedAt: profile.categories[c]!.updatedAt,
            })),
        });
      }
      if (chosen && chosen.length > 0) {
        const r = await applyItems(chosen, profile.categories);
        result.applied = r.applied;
        result.errors.push(...r.errors);
      }
      // 不管应用了几项，这个远端版本都算处理过了；本机指纹按应用后的重新算。
      // 只有本机自己也改过时才把选完的结果推出去（「保留我的」）；本机没改过、只是没勾的项不推，
      // 免得新设备第一次同步点了「这次不用」就把别的设备的设置盖掉
      const pushBack: { c: SettingsSyncCategory; data: CategoryData; hash: string }[] = [];
      for (const c of toAsk) {
        const data = await collectLocal(c);
        const hash = contentHash(data);
        const remote = profile.categories[c]!;
        state[c] = { hash, remoteAt: remote.updatedAt, seen: remote.data };
        const b = before.get(c)!;
        if (shouldPushAfterPrompt(b.prev, b.hash, hash, remote.hash)) pushBack.push({ c, data, hash });
      }
      if (pushBack.length > 0) {
        // 用户在弹窗前可能停了很久：重读一遍远端，期间别的设备又改过的分类这次不推（下次同步再问）
        const fresh = parseProfile(await syncV1Api.readSettings(backendId));
        if (fresh) {
          const now = new Date().toISOString();
          const device = deviceLabel();
          const ok = pushBack.filter(({ c }) => fresh.categories[c]?.updatedAt === profile.categories[c]!.updatedAt);
          for (const { c, data, hash } of ok) fresh.categories[c] = { updatedAt: now, device, hash, data };
          if (ok.length > 0) {
            await syncV1Api.writeSettings(backendId, JSON.stringify({ ...fresh, version: 1 }));
            for (const { c, data, hash } of ok) state[c] = { hash, remoteAt: now, seen: data };
            result.uploaded.push(...ok.map((x) => x.c));
          }
        }
      }
      await saveState(backendId, state);
    }
    return result;
  } finally {
    running = false;
  }
}
