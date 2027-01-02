/**
 * 更新后首次打开时的「新功能」提示。
 *
 * 起因（QQ 群反馈 2026-12-09）：有用户更新时直接点了重启，没看更新摘要，
 * 完全不知道待办里已经有「贴到桌面」，还来提需求要这个功能。
 *
 * 规则：
 * - 记下「上次看过新功能的版本」（localStorage），当前版本比它新时，
 *   把这之间所有版本的条目合起来弹一次；看过就记成当前版本，不再弹
 * - 从没记过（第一次装，或从没有这个机制的旧版升上来）：只弹当前版本自己的条目
 * - 发版时在 WHATS_NEW 顶部加一条即可；没加条目的版本什么都不弹
 */

export interface WhatsNewItem {
  title: string;
  desc: string;
  /** 「去看看」跳转的路由；不填则不显示按钮 */
  path?: string;
  /** 只在桌面端有的功能（手机上不显示） */
  desktopOnly?: boolean;
}

export interface WhatsNewEntry {
  /** 引入这些功能的版本（发版号 ≥ 它的都算包含） */
  version: string;
  items: WhatsNewItem[];
}

/** 新的在前 */
export const WHATS_NEW: WhatsNewEntry[] = [
  {
    version: "4.0.1",
    items: [
      {
        title: "隐藏笔记可以一键全部加密",
        desc: "隐藏只是不显示，笔记在文件里仍是明文；要防别人直接翻文件，在隐藏笔记页点「全部加密」。",
        path: "/hidden",
      },
      {
        title: "加密笔记不再留下明文",
        desc: "加密后，这篇笔记的历史版本和搜索索引里的原文会一起清掉。以前加密过的笔记，升级后首次打开会自动清除它们的旧历史版本。附件和以前的备份不在加密范围内。",
      },
      {
        title: "公式可以插入和编辑了",
        desc: "修复插入公式、编辑公式没有反应的问题，公式按标准的 $…$ 写法保存。",
      },
    ],
  },
  {
    version: "4.0.0",
    items: [
      {
        title: "AI 对话：常驻笔记",
        desc: "在 AI 对话里「附加笔记」后，点标签上的图钉设为常驻，以后每个对话都会自动带上这篇笔记，适合放给 AI 的行为规范、写作要求。智能模式下附加的笔记现在也会生效。",
        path: "/ai",
      },
      {
        title: "笔记任务勾选后不再乱跳",
        desc: "待办 → 笔记任务 默认按日期排（日记按日记日期），勾选任务时位置不变；右上角还能切换按修改时间或标题排序。",
        path: "/tasks?filter=notes",
        desktopOnly: true,
      },
      {
        title: "「已完成」可以折叠",
        desc: "待办列表下方的「已完成」点一下标题就能收起来，列表不再被拉得很长，折叠状态会记住。",
        path: "/tasks",
        desktopOnly: true,
      },
      {
        title: "Claude Code / Codex 多实例一键接入",
        desc: "设置 → MCP 服务器 会列出所有 Claude Code / Codex 实例，逐个一键接入；写进 CLAUDE.md / AGENTS.md 的知识库使用规则有新版时，启动会提示一键更新。",
        desktopOnly: true,
      },
      {
        title: "阅读模式可以右键复制",
        desc: "阅读模式下选中文字，右键菜单里就有「复制」。",
        desktopOnly: true,
      },
    ],
  },
  {
    version: "3.9.2",
    items: [
      {
        title: "AI 能按月统计表格了",
        desc: "问「哪个月跑得最多」「9 月一共花了多少」这类问题，AI 会按年 / 月 / 日汇总 Excel 数据，也能只算某段日期。以前导入的表格如果日期显示成 46025 这样的数字，在附件预览的「数据集」里点「重新识别」即可。",
      },
    ],
  },
  {
    version: "3.9.1",
    items: [
      {
        title: "笔记可以另存为模板",
        desc: "在笔记上右键，或在编辑器的导出菜单里选「另存为模板…」，就能把写好的笔记存成模板，下次新建笔记直接套用。模板里的日期还能用 {{date:YYYY年M月D日}} 这类写法自定义格式。",
      },
    ],
  },
  {
    version: "3.9.0",
    items: [
      {
        title: "待办看板：列内拖拽排序、多条置顶",
        desc: "看板视图里可以在同一列内拖动卡片调整顺序，点卡片上的图钉可把多条待办置顶，顺序会记住。",
        path: "/tasks",
      },
      {
        title: "笔记任务也有看板了",
        desc: "待办 → 笔记任务 右上角可切换到看板视图，按状态分列查看笔记里的 - [ ] 任务。",
        path: "/tasks?filter=notes",
      },
      {
        title: "流程图（Mermaid）预览更好用",
        desc: "单击流程图选中整块，双击进入源码编辑，选中后可用 Ctrl+C 或右键复制。",
      },
      {
        title: "局域网同步可以指定网卡",
        desc: "设置 → 同步 → 局域网同步 里可选用哪块网卡，二维码只带所选网卡的地址；虚拟网卡会自动排到后面。",
        desktopOnly: true,
      },
      {
        title: "一键接入 DeepSeek Harness",
        desc: "设置里的 MCP 接入页新增 DeepSeek Harness，一键把知识库接给 DeepSeek 使用。",
        desktopOnly: true,
      },
    ],
  },
  {
    version: "3.8.0",
    items: [
      {
        title: "桌面便签：置顶时贴边自动隐藏",
        desc: "在待办页右上角点「贴到桌面」把列表贴成便签，层级选「置顶」后拖到屏幕左 / 右 / 上边缘，鼠标移开就缩进去，碰一下边缘再滑出来，随手记待办不用切回桌面。",
        path: "/tasks",
        desktopOnly: true,
      },
      {
        title: "笔记任务：自动汇总笔记里的 - [ ]",
        desc: "所有笔记里以「- [ ]」开头的行会自动出现在 待办 → 笔记任务 里。在这里勾选会同步改原笔记，关联了外部 md 文件的也会写回文件。",
        path: "/tasks?filter=notes",
      },
    ],
  },
];

export const WHATS_NEW_STORAGE_KEY = "kb.whatsNew.lastSeenVersion";

/** 比较 x.y.z 版本号；忽略 -beta 之类后缀。a > b 返回正数 */
export function compareVersion(a: string, b: string): number {
  const parse = (v: string) =>
    v
      .replace(/^v/i, "")
      .split(/[-+]/)[0]
      .split(".")
      .map((n) => Number.parseInt(n, 10) || 0);
  const pa = parse(a);
  const pb = parse(b);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d !== 0) return d;
  }
  return 0;
}

/**
 * 这次该弹哪些条目。
 * @param current 当前应用版本
 * @param lastSeen 上次看过的版本；null = 从没记过
 * @param isMobile 手机上去掉 desktopOnly 的条目
 */
export function pendingWhatsNew(
  current: string,
  lastSeen: string | null,
  isMobile = false,
  entries: WhatsNewEntry[] = WHATS_NEW,
): WhatsNewItem[] {
  const inRange = (v: string) =>
    compareVersion(v, current) <= 0 &&
    (lastSeen == null
      ? // 没记录：只认「当前版本线」的最新一条，避免新装用户看到一长串历史
        v === newestUpTo(current, entries)
      : compareVersion(v, lastSeen) > 0);
  return entries
    .filter((e) => inRange(e.version))
    .flatMap((e) => e.items)
    .filter((it) => !(isMobile && it.desktopOnly));
}

/** 不超过 current 的最新一条条目的版本号 */
function newestUpTo(current: string, entries: WhatsNewEntry[]): string | undefined {
  return entries
    .map((e) => e.version)
    .filter((v) => compareVersion(v, current) <= 0)
    .sort((a, b) => compareVersion(b, a))[0];
}
