import { useState, useEffect, useRef, useMemo, startTransition } from "react";
import { useNavigate, useLocation } from "react-router-dom";
import {
  Tree,
  Button,
  Skeleton,
  theme as antdTheme,
  Input,
  message,
  Modal,
  TreeSelect,
  Space,
  Dropdown,
} from "antd";
import {
  ContextMenuOverlay,
  type ContextMenuEntry,
} from "@/components/ui/ContextMenuOverlay";
import {
  NotebookText,
  FolderPlus,
  BrushCleaning,
  ChevronDown,
  ChevronRight,
  Edit3,
  Trash,
  Trash2,
  Plus,
  FolderOpen,
  FileText,
  ChevronsDownUp,
  Folder as FolderIcon,
  LayoutTemplate,
  ExternalLink,
  AppWindow,
  Copy,
  Pin,
  PinOff,
  Inbox,
  GitCompare,
  Sparkles,
  Search,
  Hash,
  PenTool,
  FolderOutput,
  FileDown,
  ArrowUp,
  ArrowDown,
  ArrowUpToLine,
  ArrowDownToLine,
  ArrowDownAZ,
  FolderInput,
  Lock,
  Unlock,
} from "lucide-react";
import { useFolderEncrypt } from "@/components/vault/useFolderEncrypt";
import { isFolderEncrypted } from "@/components/vault/useVaultGate";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { DataNode } from "antd/es/tree";
import { NotesTagPills } from "./NotesTagPills";
import { useAppStore } from "@/store";
import { MicButton } from "@/components/MicButton";
import { useTabsStore } from "@/store/tabs";
import { aiChatApi, folderApi, importApi, noteApi, searchApi, trashApi } from "@/lib/api";
import { showExternalMdIntroOnce } from "@/lib/externalMdIntro";
import { FOLDER_SORT_OPTIONS, sortFolderLevel, type FolderSortMode } from "@/lib/folderSort";
import { notifyNoteSourceSynced, resolveOpenMdMode } from "@/lib/openMdChoice";
import { ScratchFilesModal } from "@/components/notes/ScratchFilesModal";
import {
  ExportFolderModal,
  type ExportFolderTarget,
} from "@/components/notes/ExportFolderModal";
import {
  exportNoteAsHtml,
  exportNoteAsMarkdown,
  exportNoteAsWord,
  exportNotesBatchAsMarkdown,
} from "@/lib/exportActions";
import { highlightText, highlightSnippet } from "@/lib/highlight";
import type {
  EmptyFolderInfo,
  Folder,
  Note,
  ScannedFile,
  SearchResult,
} from "@/types";
import { parseEmojiPrefix } from "@/lib/treeIcons";
import { NewNoteButton } from "@/components/NewNoteButton";
import { FileTypeIcon } from "@/components/FileTypeIcon";
import { TemplatePickerModal } from "@/components/TemplatePickerModal";
import { SaveAsTemplateModal } from "@/components/SaveAsTemplateModal";
import { NoteComparePicker } from "@/components/editor/NoteComparePicker";
import {
  targetFromSidebarKey,
  UNCATEGORIZED_KEY as SHARED_UNCATEGORIZED_KEY,
} from "@/lib/newNoteTarget";
import {
  createBlankAndOpen,
  importExcelFlow,
  importPdfsFlow,
  importTextFlow,
  importWordFlow,
} from "@/lib/noteCreator";
import { beginTrackedImportJob } from "@/lib/importJob";
import { folderKeysFromDepth, maxFolderDepth } from "@/lib/folderDepth";
import { ImportPreviewModal } from "@/components/ImportPreviewModal";
import { TagColorPicker } from "@/components/TagColorPicker";
import { Palette } from "lucide-react";
import { notifyNotesTrashed } from "@/lib/undoDelete";

/**
 * NotesPanel —— Activity Bar 模式下"笔记"视图的主面板内容。
 *
 * 负责：
 *   · 顶部：视图标题 + 新建笔记 + 打开本机 md
 *   · 主体：文件夹树（创建 / 重命名 / 删除 / 拖拽 / 右键菜单 / 导入）
 *
 * 实现基线：从原 Sidebar.tsx 的文件夹树部分拆出，交互零改动。
 */

/** 临时"新建子文件夹"节点的 key 前缀 */
const NEW_NODE_PREFIX = "__new_under_";

/** 笔记叶节点 key 前缀（与文件夹 id 区分） */
const NOTE_KEY_PREFIX = "note:";

/** 「未分类」虚拟根节点 key（folder_id IS NULL 的笔记挂在这里） */
// 从 lib/newNoteTarget 引入，避免这边的 key 约定和那边的判定各写一份字面量后漂移
const UNCATEGORIZED_KEY = SHARED_UNCATEGORIZED_KEY;

/** 单个文件夹直属笔记每页条数（后端 page_size 上限也是 100），超过时末尾挂「加载更多」 */
const NOTES_PER_FOLDER_LIMIT = 100;

/** 「还有 N 篇，加载更多」节点 key 前缀，后接文件夹 id 或 UNCATEGORIZED_KEY */
const MORE_NODE_PREFIX = "__more_";
function isMoreKey(key: string): boolean {
  return key.startsWith(MORE_NODE_PREFIX);
}

/** 拖拽悬停「空文件夹」满 HOVER_EXPAND_DELAY 后临时挂上的占位子节点 key 前缀，后接文件夹 id。
 *  空文件夹没有子节点，rc-tree 不会走「已展开节点 → 放进里面」分支，只能靠鼠标右偏判 inside，
 *  而 allowDrop 又把未展开文件夹的 inside 关掉了（防误入）；挂一个占位子节点让它变成
 *  「已展开且有子节点」，落点判定就和普通展开文件夹一致，同时给用户一个「可以松手了」的提示。 */
const DROP_HINT_PREFIX = "__drophint_";
function isDropHintKey(key: string): boolean {
  return key.startsWith(DROP_HINT_PREFIX);
}

/** 在树数据里按 key 找节点（拖拽占位注入用） */
function findTreeNode(nodes: EnrichedNode[], key: string): EnrichedNode | null {
  for (const n of nodes) {
    if (String(n.key) === key) return n;
    if (n.children?.length) {
      const found = findTreeNode(n.children as EnrichedNode[], key);
      if (found) return found;
    }
  }
  return null;
}

/** 已加载条数 < 总数时生成「加载更多」叶子（之前超过 100 篇的直接看不到，也没有任何提示） */
function moreNode(folderKey: string, loaded: number, total: number | undefined): EnrichedNode[] {
  if (total == null || loaded >= total) return [];
  return [
    {
      key: `${MORE_NODE_PREFIX}${folderKey}`,
      title: `还有 ${total - loaded} 篇`,
      isLeaf: true,
    },
  ];
}

/** 拖拽悬停多久（ms）后自动展开折叠文件夹（spring-loaded）。
 *  取 600ms：低于 ~400 仍易误触，高于 ~800 等得不耐烦；与 Finder / VS Code 体感一致。 */
const HOVER_EXPAND_DELAY = 600;

/** 「移动到…」TreeSelect 里代表"根目录（未分类）"的哨兵值。
 *  TreeSelect 不接受 null 作为可选项 value，用 -1 占位，提交时映射回 null。 */
const ROOT_FOLDER_VALUE = -1;

function isNoteKey(key: string): boolean {
  return key.startsWith(NOTE_KEY_PREFIX);
}
function noteIdFromKey(key: string): number {
  return Number(key.slice(NOTE_KEY_PREFIX.length));
}
function noteKey(id: number): string {
  return `${NOTE_KEY_PREFIX}${id}`;
}

/** 收集所有文件夹 id 字符串（用于 defaultExpandAll 场景） */
function collectAllKeys(folders: Folder[]): string[] {
  const keys: string[] = [];
  const walk = (list: Folder[]) => {
    for (const f of list) {
      keys.push(String(f.id));
      if (f.children.length) walk(f.children);
    }
  };
  walk(folders);
  return keys;
}

/** Tree DataNode 扩展：携带 isNote 标志和原始数据，便于 renderTitle 区分 */
type TreeNoteData = { isNote: true; note: Note };
/** isChild：是否为子文件夹（非根级），用于 renderTitle 加视觉小点区分层级；
 *  count：本层 + 所有子文件夹的笔记数（原型 .row .ct，行尾小灰字） */
type TreeFolderData = { isNote: false; isChild: boolean; color: string | null; count: number; encrypted?: boolean };

/** 文件夹子树内的笔记总数：note_count 只算本层，原型的数字含子文件夹 */
function folderSubtreeCount(f: Folder): number {
  return f.children.reduce((sum, c) => sum + folderSubtreeCount(c), f.note_count);
}
type TreeNodeData = TreeNoteData | TreeFolderData;
type EnrichedNode = DataNode & { data?: TreeNodeData };

/** 文件夹行尾的笔记数（原型 .row .ct：11.5 小灰等宽字）；0 篇不显示 */
function FolderCount({ node }: { node: DataNode }) {
  const d = (node as EnrichedNode).data;
  if (!d || d.isNote || !d.count) return null;
  return <span className="kb-tree-ct">{d.count}</span>;
}

/** 将 Folder[] + 各文件夹直属笔记 转为 antd Tree 的 DataNode[]
 *
 * 子节点顺序：先所有子文件夹（保持原有顺序），后所有直属笔记（按 updated_at 倒序，
 * 由后端排序）。单个文件夹笔记数 > NOTES_PER_FOLDER_LIMIT 时只展示前 N 条。
 */
function foldersToTreeData(
  folders: Folder[],
  creatingUnderKey: string | null,
  notesByFolder: Map<number, Note[]>,
  tabTitleByNoteId: Map<number, string>,
  showOnlyFolders: boolean,
  folderTotals: Map<string, number>,
  depth: number = 0,
): EnrichedNode[] {
  return folders.map((f) => {
    const subFolders: EnrichedNode[] = f.children.length
      ? foldersToTreeData(f.children, creatingUnderKey, notesByFolder, tabTitleByNoteId, showOnlyFolders, folderTotals, depth + 1)
      : [];

    // showOnlyFolders 开启时彻底跳过笔记叶节点，只保留子文件夹层级
    const loadedNotes = notesByFolder.get(f.id) ?? [];
    const noteLeaves: EnrichedNode[] = showOnlyFolders
      ? []
      : loadedNotes
          .map((n) => ({
            key: noteKey(n.id),
            // 当该笔记 tab 已打开时，优先用 tabs store 的实时 title（编辑器
            // handleTitleChange 同步进去）→ 用户在编辑器键入即可看到侧边栏跟随。
            // 没打开 tab 时回退到 DB 拉的 n.title。
            title: tabTitleByNoteId.get(n.id) || n.title || "未命名",
            isLeaf: true,
            data: { isNote: true, note: n },
          }) as EnrichedNode)
          .concat(moreNode(String(f.id), loadedNotes.length, folderTotals.get(String(f.id))));

    const children: EnrichedNode[] = [...subFolders, ...noteLeaves];

    if (creatingUnderKey === String(f.id)) {
      children.unshift({
        key: `${NEW_NODE_PREFIX}${f.id}`,
        title: "",
        isLeaf: true,
      });
    }

    return {
      key: String(f.id),
      title: f.name,
      // 显式 isLeaf:false：children 为 undefined 时 antd Tree 会推断成叶子，
      // 拖拽落在叶子上会被当成"同级排序"，无法 drop-into 折叠的空文件夹。
      isLeaf: false,
      children: children.length ? children : undefined,
      data: { isNote: false, isChild: depth > 0, color: f.color ?? null, count: folderSubtreeCount(f), encrypted: !!f.is_encrypted },
    };
  });
}

/** 在文件夹树中按 id 查找名称 */
function findFolderName(folders: Folder[], id: number): string | null {
  for (const f of folders) {
    if (f.id === id) return f.name;
    if (f.children.length) {
      const found = findFolderName(f.children, id);
      if (found !== null) return found;
    }
  }
  return null;
}

/** 在文件夹树中按 id 查找当前 color（未设返回 null） */
function findFolderColor(folders: Folder[], id: number): string | null {
  for (const f of folders) {
    if (f.id === id) return f.color ?? null;
    if (f.children.length) {
      const found = findFolderColor(f.children, id);
      if (found !== null) return found;
    }
  }
  return null;
}

/** 获取指定父节点下的所有直接子文件夹 id（parent_id == null 代表根级） */
function getChildIds(folders: Folder[], parentId: number | null): number[] {
  if (parentId === null) return folders.map((f) => f.id);
  let result: number[] = [];
  const walk = (list: Folder[]) => {
    for (const f of list) {
      if (f.id === parentId) {
        result = f.children.map((c) => c.id);
        return;
      }
      if (f.children.length) walk(f.children);
    }
  };
  walk(folders);
  return result;
}

/** 按 id 在文件夹树中找节点 */
function findFolderNode(folders: Folder[], id: number): Folder | null {
  for (const f of folders) {
    if (f.id === id) return f;
    const hit = findFolderNode(f.children, id);
    if (hit) return hit;
  }
  return null;
}


/** 在文件夹树中按 id 查找父节点 id（根节点返回 null；未找到返回 null） */
function findFolderParentId(folders: Folder[], id: number): number | null {
  let result: number | null = null;
  let found = false;
  const walk = (list: Folder[]) => {
    for (const f of list) {
      if (found) return;
      if (f.id === id) {
        result = f.parent_id;
        found = true;
        return;
      }
      if (f.children.length) walk(f.children);
    }
  };
  walk(folders);
  return result;
}

/**
 * 收集从根到 targetId（含）的所有祖先文件夹 id 路径
 *
 * 用于"跳到笔记 → 自动展开树"：把这条路径上的所有文件夹从 collapsed 集合中移除，
 * 即可把目标笔记所在层级展开到可见。targetId 不在树里时返回空数组。
 */
function collectAncestorFolderIds(folders: Folder[], targetId: number): number[] {
  let path: number[] = [];
  const walk = (list: Folder[], stack: number[]): boolean => {
    for (const f of list) {
      const next = [...stack, f.id];
      if (f.id === targetId) {
        path = next;
        return true;
      }
      if (f.children.length && walk(f.children, next)) return true;
    }
    return false;
  };
  walk(folders, []);
  return path;
}

export function NotesPanel() {
  const navigate = useNavigate();
  const location = useLocation();
  const isUncategorizedActive =
    location.pathname === "/notes" &&
    new URLSearchParams(location.search).get("folder") === "uncategorized";
  const foldersRefreshTick = useAppStore((s) => s.foldersRefreshTick);
  const notesRefreshTick = useAppStore((s) => s.notesRefreshTick);
  // 订阅 tabs：编辑器 handleTitleChange 实时调 updateTabTitle，这里把 tab.title
  // 当作 ephemeral overlay 覆盖渲染——用户在编辑器输入标题立刻能看到侧边栏跟随，
  // 不必等保存。tab 关闭后 overlay 自然消失，回退到 DB 标题。
  const tabs = useTabsStore((s) => s.tabs);
  const tabTitleByNoteId = useMemo(
    () => new Map(tabs.map((t) => [t.id, t.title])),
    [tabs],
  );
  const { token } = antdTheme.useToken();

  // 文件夹直属笔记缓存（按 folderId 索引）。
  // 展开时按需加载；notesRefreshTick 变化时清空已加载的项触发重拉。
  const [notesByFolder, setNotesByFolder] = useState<Map<number, Note[]>>(
    () => new Map(),
  );
  // 正在请求的 folderId 集合，避免同一个文件夹并发请求
  const loadingNotesRef = useRef<Set<number>>(new Set());
  // 每个文件夹（key = 文件夹 id / UNCATEGORIZED_KEY）的直属笔记总数，用来判断要不要挂「加载更多」
  const [folderTotals, setFolderTotals] = useState<Map<string, number>>(new Map());
  // 每个文件夹已经加载到第几页：刷新（notesRefreshTick）时按这个页数重拉，点过的「加载更多」不会被收回
  const loadedPagesRef = useRef<Map<string, number>>(new Map());

  // 未分类笔记（folder_id IS NULL）：底部"未分类"虚拟节点展开时按需加载，
  // 让用户在 NotesPanel 顶部"+ 新建笔记"建出来的 null-folder 笔记能立刻看到。
  // 展开/收起态走 store 持久化（跨视图保留），笔记列表本地缓存（首次展开后秒开）。
  const uncategorizedExpanded = useAppStore((s) => s.notesUncategorizedExpanded);
  const setUncategorizedExpanded = useAppStore((s) => s.setNotesUncategorizedExpanded);
  const showOnlyFolders = useAppStore((s) => s.notesShowOnlyFolders);
  const setShowOnlyFolders = useAppStore((s) => s.setNotesShowOnlyFolders);
  const [uncategorizedNotes, setUncategorizedNotes] = useState<Note[]>([]);
  // 是否完成过至少一次拉取——区分"未加载（空数组占位）"和"加载完确实是空"，
  // 后者才允许把"未分类"虚拟节点从树上隐藏。
  const [uncategorizedLoaded, setUncategorizedLoaded] = useState(false);
  const loadingUncategorizedRef = useRef(false);
  // 「临时文件」弹层：临时笔记不进笔记树（不属于文件夹体系），按需拉起列表查看
  const [scratchModalOpen, setScratchModalOpen] = useState(false);

  /** 按页拉一个文件夹（或未分类）的前 pages 页并拼起来，返回条目与总数 */
  async function fetchFolderPages(
    query: { folder_id: number; include_descendants: false } | { uncategorized: true },
    pages: number,
  ): Promise<{ items: Note[]; total: number }> {
    const items: Note[] = [];
    const seen = new Set<number>();
    let total = 0;
    for (let page = 1; page <= pages; page++) {
      const r = await noteApi.list({
        ...query,
        page,
        page_size: NOTES_PER_FOLDER_LIMIT,
        // 树是组织视图，按用户自定义顺序展示（sort_order ASC）；
        // 未拖排过的笔记 sort_order 由 v31 迁移按 updated_at DESC 初始化，
        // 肉眼仍是时间序，拖排后立刻可见
        sort_by: "custom",
        // 树上只显示标题：不带正文。以前展开过的文件夹里每篇笔记的全文都常驻内存，
        // 大笔记库能占到几百 MB（用户反馈内存越占越多）
        with_content: false,
      });
      total = r.total;
      // 翻页期间别处新增 / 删除会让页边界错位，按 id 去重兜底
      for (const n of r.items) {
        if (!seen.has(n.id)) {
          seen.add(n.id);
          items.push(n);
        }
      }
      if (items.length >= total || r.items.length < NOTES_PER_FOLDER_LIMIT) break;
    }
    return { items, total };
  }

  function setFolderTotal(key: string, total: number) {
    setFolderTotals((prev) => {
      if (prev.get(key) === total) return prev;
      const next = new Map(prev);
      next.set(key, total);
      return next;
    });
  }

  /** 拉某个文件夹的直属笔记（include_descendants=false） */
  async function loadNotesForFolder(folderId: number) {
    if (loadingNotesRef.current.has(folderId)) return;
    loadingNotesRef.current.add(folderId);
    try {
      const pages = loadedPagesRef.current.get(String(folderId)) ?? 1;
      const r = await fetchFolderPages(
        { folder_id: folderId, include_descendants: false },
        pages,
      );
      setNotesByFolder((prev) => {
        const next = new Map(prev);
        next.set(folderId, r.items);
        return next;
      });
      setFolderTotal(String(folderId), r.total);
    } catch (e) {
      console.warn(`[notes-panel] 加载文件夹 ${folderId} 笔记失败:`, e);
    } finally {
      loadingNotesRef.current.delete(folderId);
    }
  }

  /** 拉未分类笔记（folder_id IS NULL） */
  async function loadUncategorizedNotes() {
    if (loadingUncategorizedRef.current) return;
    loadingUncategorizedRef.current = true;
    try {
      const pages = loadedPagesRef.current.get(UNCATEGORIZED_KEY) ?? 1;
      const r = await fetchFolderPages({ uncategorized: true }, pages);
      setUncategorizedNotes(r.items);
      setFolderTotal(UNCATEGORIZED_KEY, r.total);
      setUncategorizedLoaded(true);
    } catch (e) {
      console.warn("[notes-panel] 加载未分类笔记失败:", e);
    } finally {
      loadingUncategorizedRef.current = false;
    }
  }

  /** 点「加载更多」：多拉一页（总页数记下来，后续刷新保持已展开的数量） */
  function loadMoreNotes(folderKey: string) {
    const loaded =
      folderKey === UNCATEGORIZED_KEY
        ? uncategorizedNotes.length
        : (notesByFolder.get(Number(folderKey))?.length ?? 0);
    loadedPagesRef.current.set(
      folderKey,
      Math.floor(loaded / NOTES_PER_FOLDER_LIMIT) + 1,
    );
    if (folderKey === UNCATEGORIZED_KEY) void loadUncategorizedNotes();
    else void loadNotesForFolder(Number(folderKey));
  }

  // 用 store 里的预热缓存做种子，避免首次打开 Panel 时空白闪烁；
  // useEffect 仍会后台 loadFolders 拿最新数据替换。
  const [folders, setFolders] = useState<Folder[]>(
    () => useAppStore.getState().prefetchedFolders ?? [],
  );
  const folderEnc = useFolderEncrypt();
  // 仅当无预热缓存且尚未首次 loadFolders 时为 true → 显示 Skeleton 而不是"暂无文件夹"
  const [initialLoading, setInitialLoading] = useState(
    () => useAppStore.getState().prefetchedFolders === null,
  );
  const [folderExpanded, setFolderExpanded] = useState(true);

  // 文件夹展开状态由 store 的"折叠集合"派生：collapsed 之外的所有文件夹 id 视为展开。
  // 这样新建文件夹默认展开（因为不在 collapsed 集合里），符合直觉；
  // 用户每次操作 → setNotesFolderCollapsed → 自动 persist → 跨视图/重启保留。
  const collapsedFolderKeys = useAppStore((s) => s.notesCollapsedFolderKeys);
  const allFolderKeys = useMemo(() => collectAllKeys(folders), [folders]);
  const folderMaxDepth = useMemo(() => maxFolderDepth(folders), [folders]);
  const treeGuideLines = useAppStore((s) => s.notesTreeGuideLines);
  const expandedKeys = useMemo<React.Key[]>(() => {
    const collapsed = new Set(collapsedFolderKeys);
    const folderExpanded: React.Key[] = allFolderKeys.filter(
      (k) => !collapsed.has(k),
    );
    if (uncategorizedExpanded) folderExpanded.push(UNCATEGORIZED_KEY);
    return folderExpanded;
  }, [allFolderKeys, collapsedFolderKeys, uncategorizedExpanded]);

  // 首次进入（含老版本升级后第一次打开）：把全部文件夹默认折叠。
  // 之后由用户操作驱动，flag 持久化后不再重置。
  const initialCollapseDone = useAppStore(
    (s) => s.notesFoldersInitialCollapseDone,
  );
  useEffect(() => {
    if (initialCollapseDone) return;
    if (folders.length === 0) return;
    useAppStore.getState().setNotesAllFoldersCollapsed(allFolderKeys);
    useAppStore.getState().markNotesFoldersInitialCollapseDone();
  }, [initialCollapseDone, folders.length, allFolderKeys]);

  // 「每次启动默认收起所有文件夹」：开关开启时，每次应用启动后首次拿到文件夹，
  // 把全部文件夹折叠一次；之后由用户操作驱动展开/折叠（本次会话内记忆，重启再次收起）。
  // notesStartupCollapseApplied 是会话级标志（不持久化），应用重启后归 false → 再收一次。
  const collapseFoldersOnStartup = useAppStore(
    (s) => s.notesCollapseFoldersOnStartup,
  );
  const startupCollapseApplied = useAppStore(
    (s) => s.notesStartupCollapseApplied,
  );
  useEffect(() => {
    if (!collapseFoldersOnStartup) return;
    if (startupCollapseApplied) return;
    if (folders.length === 0) return;
    useAppStore.getState().setNotesAllFoldersCollapsed(allFolderKeys);
    useAppStore.getState().markNotesStartupCollapseApplied();
  }, [
    collapseFoldersOnStartup,
    startupCollapseApplied,
    folders.length,
    allFolderKeys,
  ]);

  const [creatingRoot, setCreatingRoot] = useState(false);
  const [newRootName, setNewRootName] = useState("");

  const [creatingUnderKey, setCreatingUnderKey] = useState<string | null>(null);
  const [newChildName, setNewChildName] = useState("");

  const [editingKey, setEditingKey] = useState<string | null>(null);
  const [editingName, setEditingName] = useState("");

  const [selectedKey, setSelectedKey] = useState<string | null>(null);

  /** 选中态 → 新建笔记落点。判定规则见 lib/newNoteTarget.ts（有单测锁着）。 */
  const newNoteTarget = useMemo(
    () => targetFromSidebarKey(selectedKey),
    [selectedKey],
  );

  // ─── 面板内就地搜索 ─────────────────────────────
  // 输入关键词 → 防抖走后端 search_notes 全文搜索（标题+正文），结果以扁平列表
  // 临时替换文件夹树；清空恢复树。树是懒加载的（展开才拉笔记），故不能只过滤已渲染
  // 节点，必须走后端全量搜索。与活动栏「搜索」页/Ctrl+K 区别：这里是就近快速找+打开。
  const [searchQuery, setSearchQuery] = useState("");
  const [searchResults, setSearchResults] = useState<SearchResult[]>([]);
  const [searching, setSearching] = useState(false);
  const searchActive = searchQuery.trim().length > 0;

  // 多选（仅笔记）：Ctrl/Cmd 点击切换、Shift 点击选区间。独立于 antd Tree 的单选
  // selectedKey（那个表示"当前打开的笔记"），这里只做"标记一批笔记待批量操作"的视觉层。
  // 选中后整批可一起拖到目标文件夹（handleDrop 里走 noteApi.moveBatch）。
  const [selectedNoteKeys, setSelectedNoteKeys] = useState<Set<string>>(new Set());
  // Shift 连选的锚点（上一次普通/Ctrl 点击的笔记 key）
  const multiSelectAnchorRef = useRef<string | null>(null);
  // 「移动到…」弹窗：TreeSelect 选目标文件夹后批量移动。
  // moveModalIds 在打开弹窗时快照，避免弹窗开着时多选集合再变化导致移错。
  const [moveModalOpen, setMoveModalOpen] = useState(false);
  const [moveModalIds, setMoveModalIds] = useState<number[]>([]);
  // TreeSelect 选中值：数字=目标文件夹 id；ROOT_FOLDER_VALUE 哨兵=移到根（未分类）
  const [moveTargetValue, setMoveTargetValue] = useState<number | null>(null);
  // 文件夹「移动到…」：右键菜单打开，与笔记移动共用 moveTargetValue（两个弹窗不会同时开）
  const [folderMoveTarget, setFolderMoveTarget] = useState<{ id: number; name: string } | null>(null);
  // 文件夹右键「排序子文件夹…」的目标（菜单不支持二级，弹小窗选方式）
  const [folderSortTarget, setFolderSortTarget] = useState<{ id: number; name: string } | null>(null);

  const [contextMenu, setContextMenu] = useState<{
    key: string;
    name: string;
    x: number;
    y: number;
    ts: number;
  } | null>(null);

  /** OS 文件拖拽到面板时的高亮态（只对包含 Files 的 dataTransfer 生效，不干扰 Tree 内部拖拽） */
  const [fileDragOver, setFileDragOver] = useState(false);

  // 扫描文件夹导入的预览弹窗状态
  const [importPreview, setImportPreview] = useState<{
    files: ScannedFile[];
    rootPath: string;
    folderId: number | null;
  } | null>(null);

  // 右键"从模板…"弹窗状态：folderId=null 表示尚未打开
  const [templatePickerFolder, setTemplatePickerFolder] = useState<number | null>(null);
  const [exportTarget, setExportTarget] = useState<ExportFolderTarget | null>(null);

  // 右键"与另一篇笔记对比…"：第一篇笔记 id；null = 未打开
  const [compareFirstNoteId, setCompareFirstNoteId] = useState<number | null>(null);
  // 右键「另存为模板…」的目标笔记（null = 弹窗关闭）
  const [saveTplTarget, setSaveTplTarget] = useState<{ id: number; name: string } | null>(null);

  // 外部点击 / Esc 关闭由 ContextMenuOverlay 内部自管，无需在此挂监听

  // 双击判定：300ms 内同一节点视为双击（进入重命名）
  const lastClickRef = useRef<{ key: string; time: number } | null>(null);
  // Esc 取消编辑时置 true，后续 onBlur 跳过提交
  const cancelEditRef = useRef(false);
  // 拖拽悬停展开（spring-loaded folder）：记录"当前正在计时展开的目标 key"和定时器。
  // 改自"一进入折叠文件夹就立即展开"——那样拖去深层目标时一路经过的文件夹会全炸开、
  // 树结构狂跳导致目标位置乱移。改为悬停 ~0.6s 才展开，路过不展开（与 Finder / VS Code 一致）。
  const hoverExpandTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hoverExpandKeyRef = useRef<string | null>(null);
  const cancelHoverExpand = () => {
    if (hoverExpandTimerRef.current) {
      clearTimeout(hoverExpandTimerRef.current);
      hoverExpandTimerRef.current = null;
    }
    hoverExpandKeyRef.current = null;
  };
  // 悬停满 HOVER_EXPAND_DELAY 的文件夹 key：若它没有子节点，treeData 给它临时挂一个
  // DROP_HINT 占位子节点，使其可被「放进里面」（见 DROP_HINT_PREFIX 说明）。拖拽结束即清空。
  const [dropHintFolderKey, setDropHintFolderKey] = useState<string | null>(null);
  // 树内拖拽进行中（onDragStart 置位）。悬停展开只对树内拖拽生效，OS 文件拖入不触发
  const treeDraggingRef = useRef(false);

  useEffect(() => {
    loadFolders();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [foldersRefreshTick]);

  // 搜索防抖：query 变化后 300ms 才打后端，避免逐字符狂发请求。
  // 空 query 立即清结果（不打后端）。notesRefreshTick 变化时也重搜，保证
  // 搜索态下新建/删除笔记后结果跟随刷新。
  useEffect(() => {
    const q = searchQuery.trim();
    if (!q) {
      setSearchResults([]);
      setSearching(false);
      return;
    }
    setSearching(true);
    let cancelled = false;
    const timer = setTimeout(() => {
      searchApi
        .search(q, 50)
        .then((items) => {
          if (!cancelled) setSearchResults(items);
        })
        .catch((e) => {
          if (!cancelled) {
            console.warn("[notes-panel] 搜索失败:", e);
            setSearchResults([]);
          }
        })
        .finally(() => {
          if (!cancelled) setSearching(false);
        });
    }, 300);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [searchQuery, notesRefreshTick]);

  /**
   * 打开搜索结果里的某篇笔记：跳转 + 高亮。
   * 不清空搜索词 —— 命中多篇时用户常要挨个点开比对，清空就得每次重输；
   * 点 × 或按 Esc 才退出搜索，届时树已按 URL 展开到最后打开的那篇
   */
  function openSearchResult(id: number) {
    setSelectedKey(noteKey(id));
    navigate(`/notes/${id}`);
  }

  /**
   * URL → 树状态同步：当路由进入 /notes/:id（来自搜索面板、Ctrl+K、首页 dropdown 等）时，
   *
   *   1. 立刻把 selectedKey 设到该笔记，让侧栏高亮一致
   *   2. 异步查 note.folder_id：
   *        - null → 展开"未分类"虚拟节点 + 触发拉取
   *        - 非 null → 收集从根到 folder 的所有祖先 id，
   *          从 collapsed 集合中移除，让该层级在树上可见 + 拉笔记列表
   *
   * 不依赖任何缓存（直接 noteApi.get 拿权威 folder_id），避免缓存陈旧导致跳错位置。
   * folders 加进 deps：首次 panel mount 时 folders 可能还在加载，等加载完会重跑这条 effect。
   */
  const noteIdFromUrl = useMemo<number | null>(() => {
    const m = location.pathname.match(/^\/notes\/(\d+)$/);
    return m ? Number(m[1]) : null;
  }, [location.pathname]);

  useEffect(() => {
    if (noteIdFromUrl == null) return;

    // ① 立即高亮（不等异步）—— 用户视觉立刻有反馈
    setSelectedKey(noteKey(noteIdFromUrl));

    // 路由进入具体笔记 → 自动关闭"只显示文件夹"，否则目标笔记被隐藏，
    // 与"自动展开祖先文件夹"是同一意图：让用户能立刻看到目标。
    if (useAppStore.getState().notesShowOnlyFolders) {
      useAppStore.getState().setNotesShowOnlyFolders(false);
    }

    // ② 异步：查 folder_id 并展开到对应位置
    let cancelled = false;
    noteApi
      .get(noteIdFromUrl)
      .then((note) => {
        if (cancelled) return;
        const fid = note.folder_id;
        if (fid === null) {
          // 未分类：展开虚拟节点 + 拉笔记
          const store = useAppStore.getState();
          if (!store.notesUncategorizedExpanded) {
            store.setNotesUncategorizedExpanded(true);
          }
          if (uncategorizedNotes.length === 0) {
            void loadUncategorizedNotes();
          }
        } else {
          // 在文件夹下：把祖先全展开
          const path = collectAncestorFolderIds(folders, fid);
          if (path.length > 0) {
            const expandKeys = new Set(path.map(String));
            const store = useAppStore.getState();
            const newCollapsed = store.notesCollapsedFolderKeys.filter(
              (k) => !expandKeys.has(k),
            );
            if (
              newCollapsed.length !== store.notesCollapsedFolderKeys.length
            ) {
              store.setNotesAllFoldersCollapsed(newCollapsed);
            }
          }
          // 拉这个文件夹的直属笔记（懒加载缓存）
          if (!notesByFolder.has(fid)) {
            void loadNotesForFolder(fid);
          }
        }
      })
      .catch(() => {
        // 笔记不存在 / 已删，安静失败：保留高亮即可，不打扰用户
      });

    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [noteIdFromUrl, folders]);

  // notes 数据变化时（新建/编辑/删除）：清空缓存 + 重拉所有已展开的文件夹。
  // 避免遗留旧标题。expand 阶段没拉过的文件夹不需要预热。
  useEffect(() => {
    const expandedFolderIds: number[] = [];
    for (const k of expandedKeys) {
      const s = String(k);
      if (!s.startsWith(NEW_NODE_PREFIX) && !isNoteKey(s)) {
        const id = Number(s);
        if (Number.isFinite(id)) expandedFolderIds.push(id);
      }
    }
    setNotesByFolder(new Map());
    expandedFolderIds.forEach((id) => void loadNotesForFolder(id));
    // 始终重拉未分类：需要知道数量来决定"未分类"虚拟节点是否隐藏（空时隐藏）。
    // 折叠态也拉一次（极轻量：page_size=NOTES_PER_FOLDER_LIMIT），首次 mount 同样命中。
    void loadUncategorizedNotes();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [notesRefreshTick]);

  // 切换"未分类"展开：展开时第一次进入要拉数据；折叠不卸载缓存（下次展开秒开）
  useEffect(() => {
    if (uncategorizedExpanded && uncategorizedNotes.length === 0) {
      void loadUncategorizedNotes();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [uncategorizedExpanded]);

  /**
   * 展开/收起：把 antd 给的 keys 视作"用户期望展开的全集"，
   * 反推折叠集合 = 所有现存文件夹 id - 期望展开的 → 写入 store 持久化。
   * 同时对"新出现"的展开节点触发按需加载。
   */
  function handleExpand(keys: React.Key[]) {
    const expandedFolderSet = new Set<string>();
    let nextUncatExpanded = false;
    for (const k of keys) {
      const s = String(k);
      if (s === UNCATEGORIZED_KEY) {
        nextUncatExpanded = true;
        continue;
      }
      if (s.startsWith(NEW_NODE_PREFIX) || isNoteKey(s)) continue;
      if (Number.isFinite(Number(s))) expandedFolderSet.add(s);
    }

    // 同步未分类节点的展开态到 store（持久化跨视图保留）
    if (nextUncatExpanded !== uncategorizedExpanded) {
      setUncategorizedExpanded(nextUncatExpanded);
      if (nextUncatExpanded && uncategorizedNotes.length === 0) {
        void loadUncategorizedNotes();
      }
    }

    const prevSet = new Set(expandedKeys.map(String));
    const newCollapsed = allFolderKeys.filter((k) => !expandedFolderSet.has(k));
    useAppStore.getState().setNotesAllFoldersCollapsed(newCollapsed);

    for (const k of expandedFolderSet) {
      if (prevSet.has(k)) continue;
      const id = Number(k);
      if (Number.isFinite(id) && !notesByFolder.has(id)) {
        void loadNotesForFolder(id);
      }
    }
  }

  // 初次拿到文件夹后，对默认展开的文件夹批量预热笔记，避免一打开就要点一下才显示
  useEffect(() => {
    if (folders.length === 0 || expandedKeys.length === 0) return;
    for (const k of expandedKeys) {
      const s = String(k);
      if (s.startsWith(NEW_NODE_PREFIX) || isNoteKey(s)) continue;
      const id = Number(s);
      if (Number.isFinite(id) && !notesByFolder.has(id)) {
        void loadNotesForFolder(id);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [folders, expandedKeys]);

  async function loadFolders() {
    try {
      const list = await folderApi.list();
      setFolders(list);
      // 顺手清理已删除文件夹在折叠集合里的孤儿 id，避免持久化无限沉淀
      useAppStore.getState().pruneNotesCollapsedFolders(collectAllKeys(list));
    } catch (e) {
      console.error("加载文件夹失败:", e);
    } finally {
      setInitialLoading(false);
    }
  }

  /** 打开本机 .md / .txt 文件 → 导入/复用笔记 → 跳转 */
  async function handleOpenMarkdown() {
    const key = "open-md:picker";
    try {
      const picked = await openDialog({
        multiple: false,
        filters: [
          { name: "文本", extensions: ["md", "markdown", "txt"] },
        ],
      });
      const path = Array.isArray(picked) ? picked[0] : picked;
      if (!path) return;
      // 先问以什么方式打开（已记住偏好则直接返回，不弹窗）
      const fileName = path.split(/[\\/]/).pop() || path;
      const mode = await resolveOpenMdMode(fileName);
      // 网络图片要先下载完才返回，可能要等几秒，期间给个提示（同 AppLayout 双击打开）
      message.loading({ content: `正在打开「${fileName}」…`, key, duration: 0 });
      const result = await importApi.openMarkdownFile(path, mode === "scratch");
      if (result.wasSynced) {
        message.info({ content: "已根据最新 md 文件同步笔记内容", key });
        // 同 AppLayout：已开着的编辑器要重新加载正文
        notifyNoteSourceSynced(result.noteId);
      } else {
        message.destroy(key);
      }
      // Q-003：首次打开外部 .md 弹一次说明，让用户知道"已加入本地库 + 编辑会写回原文件"
      // 临时编辑不弹：那条说明讲的是"已加入知识库"，与临时模式的预期相反
      if (!result.isScratch) showExternalMdIntroOnce();
      useAppStore.getState().bumpNotesRefresh();
      navigate(`/notes/${result.noteId}`);
    } catch (e) {
      message.error({ content: `打开失败: ${e}`, key });
    }
  }

  // ─── 创建（根级 / 子级） ───────────────────────

  async function submitCreateRoot() {
    if (cancelEditRef.current) {
      cancelEditRef.current = false;
      setCreatingRoot(false);
      setNewRootName("");
      return;
    }
    const name = newRootName.trim();
    if (!name) {
      setCreatingRoot(false);
      setNewRootName("");
      return;
    }
    try {
      await folderApi.create(name);
      setNewRootName("");
      setCreatingRoot(false);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  async function submitCreateChild() {
    if (cancelEditRef.current) {
      cancelEditRef.current = false;
      setCreatingUnderKey(null);
      setNewChildName("");
      return;
    }
    const name = newChildName.trim();
    const parentKey = creatingUnderKey;
    if (!name || !parentKey) {
      setCreatingUnderKey(null);
      setNewChildName("");
      return;
    }
    try {
      await folderApi.create(name, Number(parentKey));
      setNewChildName("");
      setCreatingUnderKey(null);
      useAppStore.getState().setNotesFolderCollapsed(parentKey, false);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  function startCreateChild(parentKey: string) {
    setCreatingUnderKey(parentKey);
    setNewChildName("");
    useAppStore.getState().setNotesFolderCollapsed(parentKey, false);
  }

  // ─── 重命名 ─────────────────────────────────

  function startRename(key: string, currentName: string) {
    setEditingKey(key);
    setEditingName(currentName);
  }

  async function submitRename() {
    if (cancelEditRef.current) {
      cancelEditRef.current = false;
      setEditingKey(null);
      setEditingName("");
      return;
    }
    if (!editingKey) return;
    const key = editingKey;
    const name = editingName.trim();

    // 笔记重命名：复用 update_note Command（带原 content / folder_id 一起更新）
    if (isNoteKey(key)) {
      const id = noteIdFromKey(key);
      const note = findNoteById(id);
      if (!note) {
        setEditingKey(null);
        setEditingName("");
        return;
      }
      if (!name || name === note.title) {
        setEditingKey(null);
        setEditingName("");
        return;
      }
      // 树上的笔记不带正文（with_content: false），也可能已经过时：改名前重新取一份最新的，
      // 否则会把空正文 / 旧正文写回去。
      // 加密笔记的 content 是占位符：原样传回去，后端识别出是占位符就只改标题、密文不动
      try {
        const fresh = await noteApi.get(id);
        await noteApi.update(id, {
          title: name,
          content: fresh.content,
          folder_id: fresh.folder_id,
        });
        setEditingKey(null);
        setEditingName("");
        useAppStore.getState().bumpNotesRefresh();
        // 同步 TabBar：编辑器只在自己改 title 时调 updateTabTitle，从这里
        // 改名要主动通知 tabs store，否则顶部标签栏还在显示旧标题
        useTabsStore.getState().updateTabTitle(id, name);
      } catch (e) {
        message.error(String(e));
      }
      return;
    }

    const original = findFolderName(folders, Number(key));
    if (!name || name === original) {
      setEditingKey(null);
      setEditingName("");
      return;
    }
    try {
      await folderApi.rename(Number(key), name);
      setEditingKey(null);
      setEditingName("");
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  // ─── 删除 ─────────────────────────────────

  async function confirmDelete(key: string, name: string) {
    const id = Number(key);
    // 删除收尾：清理选中态 + 刷新文件夹树 + 刷新笔记列表（笔记可能被移入回收站）
    const finishCleanup = () => {
      if (selectedKey === key) setSelectedKey(null);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
      useAppStore.getState().bumpNotesRefresh();
    };

    // 先查子树统计，决定走"普通删除"还是"级联删除确认"
    let stats = { folders: 0, notes: 0, dailies: 0 };
    try {
      stats = await folderApi.subtreeStats(id);
    } catch {
      // 统计查询失败不阻断：按空处理走普通删除，后端非空会兜底报错
    }
    // 日记不算"占用"：它在笔记列表里不显示，删文件夹也不会删它（只会让它回到未分类），
    // 所以有日记的文件夹在用户眼里就是空的，照空文件夹流程走，只是文案里说明白。
    const isEmpty = stats.folders === 0 && stats.notes === 0;

    if (isEmpty) {
      Modal.confirm({
        title: `删除文件夹"${name}"`,
        content:
          stats.dailies > 0
            ? `该文件夹为空，但关联着 ${stats.dailies} 篇日记（日记不在笔记列表里显示）。删除后这些日记会回到「未分类」，内容和日期都不受影响，仍可在每日笔记里查看。`
            : "该文件夹为空。删除后文件夹本身不可恢复。",
        width: stats.dailies > 0 ? 460 : undefined,
        okText: "删除",
        okType: "danger",
        cancelText: "取消",
        async onOk() {
          try {
            await folderApi.delete(id);
            finishCleanup();
          } catch (e) {
            message.error(String(e));
            throw e;
          }
        },
      });
      return;
    }

    // 非空 → 级联删除确认：明确列出将删内容，笔记进回收站可恢复
    const parts: string[] = [];
    if (stats.folders > 0) parts.push(`${stats.folders} 个子文件夹`);
    if (stats.notes > 0) parts.push(`${stats.notes} 篇笔记`);
    Modal.confirm({
      title: `删除文件夹"${name}"及其内容？`,
      width: 460,
      content: (
        <div style={{ fontSize: 13, lineHeight: 1.7 }}>
          <div>
            该文件夹下还有 <b>{parts.join(" 和 ")}</b>，将一并处理：
          </div>
          <ul style={{ margin: "8px 0 0", paddingLeft: 20 }}>
            {stats.notes > 0 && (
              <li>
                {stats.notes} 篇笔记<b>移入回收站</b>（可在回收站恢复）
              </li>
            )}
            <li>本文件夹{stats.folders > 0 ? `及 ${stats.folders} 个子文件夹` : ""}一并删除</li>
            {/* 日记在笔记列表里根本不显示，不写清楚用户会以为"文件夹是空的却说有内容" */}
            {stats.dailies > 0 && (
              <li>
                {stats.dailies} 篇日记<b>不会被删除</b>，只是回到「未分类」，
                仍可在每日笔记里查看
              </li>
            )}
          </ul>
        </div>
      ),
      okText: "全部删除",
      okType: "danger",
      cancelText: "取消",
      async onOk() {
        try {
          const r = await folderApi.deleteCascade(id);
          message.success(
            r.notes_trashed > 0
              ? `已删除文件夹，${r.notes_trashed} 篇笔记已移入回收站`
              : "已删除文件夹",
          );
          finishCleanup();
        } catch (e) {
          message.error(String(e));
          throw e;
        }
      },
    });
  }

  /**
   * 清理空文件夹：扫出「子树内没有任何未回收笔记」的文件夹，预览后批量删。
   *
   * 「导入历史日记」按 `日期文件夹/笔记.md` 建出成百上千个日期文件夹，日记摘走后
   * 全成了空壳 —— 一个个右键删不现实，而且空壳多了侧栏树也变重。
   * 判空口径比列表宽（日记 / 隐藏 / 加密笔记都算内容），宁可少删也不误删。
   */
  async function handleCleanupEmptyFolders() {
    let list: EmptyFolderInfo[] = [];
    try {
      list = await folderApi.listEmpty();
    } catch (e) {
      message.error(String(e));
      return;
    }
    if (list.length === 0) {
      message.info("没有找到空文件夹");
      return;
    }
    // 预览只列前 12 条：几百个路径全铺出来弹窗会长到没法看
    const preview = list.slice(0, 12);
    Modal.confirm({
      title: "清理空文件夹",
      width: 460,
      content: (
        <div style={{ fontSize: 13, lineHeight: 1.7 }}>
          <div>
            找到 <b>{list.length}</b> 个空文件夹（里面没有任何未回收的笔记，
            日记也算内容）：
          </div>
          <div
            style={{
              maxHeight: 200,
              overflow: "auto",
              margin: "8px 0 0",
              padding: "6px 10px",
              background: token.colorFillQuaternary,
              borderRadius: 6,
              fontSize: 12,
            }}
          >
            {preview.map((f) => (
              <div key={f.id} className="truncate" title={f.path}>
                {f.path}
              </div>
            ))}
            {list.length > preview.length && (
              <div style={{ color: token.colorTextTertiary }}>
                …另有 {list.length - preview.length} 个
              </div>
            )}
          </div>
          <div style={{ marginTop: 8, color: token.colorTextTertiary }}>
            文件夹删除后不可恢复；笔记不受影响。
          </div>
        </div>
      ),
      okText: `删除 ${list.length} 个`,
      okType: "danger",
      cancelText: "取消",
      async onOk() {
        try {
          const r = await folderApi.cleanupEmpty(list.map((f) => f.id));
          message.success(`已清理 ${r.deleted} 个空文件夹`);
          loadFolders();
          useAppStore.getState().bumpFoldersRefresh();
        } catch (e) {
          message.error(String(e));
          throw e;
        }
      },
    });
  }

  // ─── 拖拽移动 ───────────────────────────────

  type DropInfo = {
    node: { key: React.Key; pos: string };
    dragNode: { key: React.Key };
    dropPosition: number;
    dropToGap: boolean;
  };

  /**
   * 拖拽落点白名单（rc-tree 每次 dragover 都会问一遍，返回 false 的落点不显示指示线、不触发 onDrop）。
   *
   * 为什么要它：rc-tree 判「放进节点里面」靠鼠标相对起拖点的右偏量 / indent，侧栏把
   * indent 压到了 10px（global.css），右偏约 3px 就会把同级排序判成「放进上一个节点」——
   * 文件夹被塞进隔壁文件夹、笔记被塞进上方的子文件夹。这里不改缩进，改成：
   *   - 未展开（或展开了但没子节点）的文件夹不接受「放进里面」，rc-tree 自动退化成「排在它后面」；
   *     想放进去就悬停 HOVER_EXPAND_DELAY 等它展开（空文件夹会挂 DROP_HINT 占位子节点）
   *   - 笔记不接受「放进里面」，退化成「排在它后面」
   *   - 拖文件夹：笔记、「未分类」都不是合法目标
   *   - 拖笔记：根级文件夹之间的缝隙不是合法目标（根级不能放笔记，原先会被归到「未分类」）
   *   - 「未分类」对笔记任何落点都表示归入未分类（与 handleDrop 语义一致）
   */
  function allowTreeDrop({
    dragNode,
    dropNode,
    dropPosition,
  }: {
    dragNode: DataNode;
    dropNode: DataNode;
    dropPosition: number;
  }): boolean {
    const dragKey = String(dragNode.key);
    const dropKey = String(dropNode.key);
    if (dropKey.startsWith(NEW_NODE_PREFIX) || isMoreKey(dropKey)) return false;
    const draggingNote = isNoteKey(dragKey);
    // 占位子节点：只当「排在它后面」用（= 放进它所在的文件夹），由 handleDrop 改写
    if (isDropHintKey(dropKey)) return dropPosition !== 0;
    if (dropKey === UNCATEGORIZED_KEY) return draggingNote;
    if (isNoteKey(dropKey)) return draggingNote && dropPosition !== 0;
    // 下面 dropNode 是真实文件夹
    if (dropPosition === 0) {
      const expanded = expandedKeys.some((k) => String(k) === dropKey);
      return expanded && (dropNode.children?.length ?? 0) > 0;
    }
    if (draggingNote) {
      const folderId = Number(dropKey);
      if (!Number.isFinite(folderId)) return false;
      return findFolderParentId(folders, folderId) !== null;
    }
    return true;
  }

  /** 树内拖拽结束（松手 / 取消）：清计时、清占位、清拖拽标记 */
  function endTreeDrag() {
    treeDraggingRef.current = false;
    cancelHoverExpand();
    setDropHintFolderKey(null);
  }

  /**
   * 拖拽悬停展开（spring-loaded）：悬停文件夹 HOVER_EXPAND_DELAY 才展开，路过不展开
   * （与 Finder / VS Code 一致；一进入就展开会让一路经过的文件夹全炸开、目标位置乱跳）。
   * 由容器 onDragOverCapture 每次 dragover 调用，同一行重复调用直接返回。
   */
  function springLoadHover(k: string) {
    // 离开了挂占位的文件夹（及其占位行）→ 撤掉占位
    if (
      dropHintFolderKey &&
      k !== dropHintFolderKey &&
      k !== `${DROP_HINT_PREFIX}${dropHintFolderKey}`
    ) {
      setDropHintFolderKey(null);
    }
    // 已经在为同一行计时（或计时已触发），无需重置
    if (hoverExpandKeyRef.current === k) return;
    cancelHoverExpand();
    hoverExpandKeyRef.current = k;
    // 叶子 / 占位节点：只记下「当前在哪一行」以取消上一个计时，不展开
    if (
      k.startsWith(NEW_NODE_PREFIX) ||
      isNoteKey(k) ||
      isMoreKey(k) ||
      isDropHintKey(k)
    ) {
      return;
    }
    hoverExpandTimerRef.current = setTimeout(() => {
      hoverExpandTimerRef.current = null;
      if (k === UNCATEGORIZED_KEY) {
        if (!uncategorizedExpanded) {
          setUncategorizedExpanded(true);
          if (uncategorizedNotes.length === 0) {
            void loadUncategorizedNotes();
          }
        }
        return;
      }
      const id = Number(k);
      if (!Number.isFinite(id)) return;
      const collapsed = collapsedFolderKeys.includes(k);
      if (collapsed) {
        useAppStore.getState().setNotesFolderCollapsed(k, false);
        if (!notesByFolder.has(id)) void loadNotesForFolder(id);
      }
      // 没有子节点的文件夹由 treeData 挂上占位子节点，之后才可「放进里面」
      setDropHintFolderKey(k);
    }, HOVER_EXPAND_DELAY);
  }

  async function handleDrop(info: DropInfo) {
    // 拖拽落下：清掉可能仍在计时的悬停展开，避免松手后目标文件夹又被延迟展开
    endTreeDrag();
    // 防御：OS 文件拖入时 antd Tree 的 onDrop 理论上不会触发（内部无 dragNode），
    // 但不同版本行为有差异，保底校验避免 undefined.key 抛错
    if (!info.dragNode || info.dragNode.key == null) return;
    const dragKey = String(info.dragNode.key);
    let dropKey = String(info.node.key);
    // 下面各分支用的「是否落在缝隙」以这个变量为准（占位节点要改写成「放进文件夹」）
    let dropToGap = info.dropToGap;
    if (dragKey.startsWith(NEW_NODE_PREFIX) || dropKey.startsWith(NEW_NODE_PREFIX)) return;
    if (isMoreKey(dragKey) || isMoreKey(dropKey)) return;
    // 落在空文件夹的占位子节点旁 = 放进该文件夹
    if (isDropHintKey(dropKey)) {
      dropKey = dropKey.slice(DROP_HINT_PREFIX.length);
      dropToGap = false;
    }

    // ── 笔记拖动 → 跨 folder 改 folder_id；同 folder 内调 reorder 改 sort_order ──
    // Why: 跨 folder 时改 sort_order 没意义（用户肯定还要再拖到目标位置），保持原行为；
    //      同 folder 时拖到另一笔记上/旁 → 重排，注意：仅在列表页"自定义排序"模式下可见
    if (isNoteKey(dragKey)) {
      const noteId = noteIdFromKey(dragKey);
      const note = findNoteById(noteId);
      if (!note) return;

      // 计算目标 folderId：
      //   - 落在文件夹节点上（!dropToGap，allowDrop 只对已展开的文件夹放行） → 目标 = 该文件夹
      //   - 落在文件夹之间的 gap（allowDrop 已拦掉根级缝隙） → 目标 = 该文件夹的父
      //   - 落在另一篇笔记旁（allowDrop 不允许放进笔记里面，只会是其后） → 目标 = 那篇笔记所在的文件夹
      let targetFolderId: number | null;
      let dropNoteId: number | null = null;
      if (isNoteKey(dropKey)) {
        dropNoteId = noteIdFromKey(dropKey);
        const dropNote = findNoteById(dropNoteId);
        targetFolderId = dropNote ? dropNote.folder_id : note.folder_id;
      } else if (dropKey === UNCATEGORIZED_KEY) {
        // 拖到「未分类」虚拟根 → 目标 = null（folder_id IS NULL）
        targetFolderId = null;
      } else {
        const dropFolderId = Number(dropKey);
        if (!Number.isFinite(dropFolderId)) return;
        targetFolderId = dropToGap
          ? findFolderParentId(folders, dropFolderId)
          : dropFolderId;
      }

      // ── 多选批量拖动：拖的是已多选集合里的笔记，且选了不止一项 →
      //    把整批一次性 moveBatch 到目标文件夹（忽略 gap 重排语义，批量只做归类）。
      if (selectedNoteKeys.has(dragKey) && selectedNoteKeys.size > 1) {
        const ids = Array.from(selectedNoteKeys)
          .filter((k) => isNoteKey(k))
          .map((k) => noteIdFromKey(k))
          .filter((id) => Number.isFinite(id));
        try {
          const moved = await noteApi.moveBatch(ids, targetFolderId);
          clearMultiSelect();
          useAppStore.getState().bumpNotesRefresh();
          message.success(`已移动 ${moved} 篇笔记`);
        } catch (e) {
          message.error(String(e));
        }
        return;
      }

      // 跨 folder：保持原"只换 folder_id"行为
      if (targetFolderId !== note.folder_id) {
        try {
          await noteApi.moveToFolder(noteId, targetFolderId);
          useAppStore.getState().bumpNotesRefresh();
        } catch (e) {
          message.error(String(e));
        }
        return;
      }

      // 同 folder + dropNode 是文件夹（不是笔记叶子）：放进自己所在的已展开文件夹顶部，
      // 或落在它的子文件夹之间 / 最后一个子文件夹之后（子文件夹在前、笔记在后）
      // → 视觉上都是"笔记列表头部上方"，把 dragNote 插到笔记列表最前
      if (dropNoteId == null) {
        const siblings: Note[] =
          targetFolderId == null
            ? uncategorizedNotes
            : (notesByFolder.get(targetFolderId) ?? []);
        const withoutDrag = siblings.filter((n) => n.id !== noteId);
        const newOrder = [note, ...withoutDrag];
        // 乐观更新：startTransition 让 antd Tree 先完成 onDrop 内部清理 paint，
        // 下一帧再 commit 新 treeData，消除"拖完瞬间"的闪烁
        startTransition(() => {
          if (targetFolderId == null) {
            setUncategorizedNotes(newOrder);
          } else {
            setNotesByFolder((prev) => {
              const next = new Map(prev);
              next.set(targetFolderId!, newOrder);
              return next;
            });
          }
        });
        try {
          await noteApi.reorder(newOrder.map((n) => n.id));
          if (targetFolderId == null) {
            loadingUncategorizedRef.current = false;
            void loadUncategorizedNotes();
          } else {
            loadingNotesRef.current.delete(targetFolderId);
            void loadNotesForFolder(targetFolderId);
          }
          useAppStore.getState().bumpNotesRefresh();
        } catch (e) {
          message.error(String(e));
        }
        return;
      }
      // 同 folder + 落在另一笔记叶子之后 → 计算精确插入位置
      if (dropNoteId === noteId) return;
      const dropNote = findNoteById(dropNoteId);
      if (!dropNote) return;
      const siblings: Note[] =
        targetFolderId == null
          ? uncategorizedNotes
          : (notesByFolder.get(targetFolderId) ?? []);
      const withoutDrag = siblings.filter((n) => n.id !== noteId);
      // 列表恒按 is_pinned DESC 分档（置顶档在上、普通档在下），自定义排序的
      // sort_order 只在各档内部生效（list_notes: "is_pinned DESC, sort_order ASC"）。
      // 跨档拖动（拖普通笔记落在置顶笔记上/旁，或反之）不再拒绝，而是"吸附到本档边界"：
      //   - 普通笔记跨档 → 落到普通档顶部（= 置顶档正下方），
      //     正好满足"已置顶一篇，想把另一篇排到第二位"
      //   - 置顶笔记跨档 → 落到置顶档底部
      // 边界点 = 最后一个置顶笔记之后；插到这里后 reorder 写入的 sort_order 再经
      // is_pinned 分档稳定排序，dragNote 恰好落在该处，乐观更新不会闪。
      let insertIdx: number;
      if (note.is_pinned !== dropNote.is_pinned) {
        let lastPinnedIdx = -1;
        withoutDrag.forEach((n, i) => {
          if (n.is_pinned) lastPinnedIdx = i;
        });
        insertIdx = lastPinnedIdx + 1;
      } else {
        const dropIdx = withoutDrag.findIndex((n) => n.id === dropNoteId);
        if (dropIdx < 0) return;
        // allowDrop 不让笔记放进另一篇笔记「里面」，rc-tree 会退化成「排在它后面」；
        // 排到某篇之前的视觉位置，rc-tree 报的是「排在上一篇之后」或「放进所在文件夹顶部」，
        // 所以这里只会是"插到 dropNote 之后"。
        // （之前 dropToGap=false 被当成"插到它前面"，与指示线差一位）
        insertIdx = dropIdx + 1;
      }
      const newOrder = [...withoutDrag];
      newOrder.splice(insertIdx, 0, note);
      // 乐观更新：startTransition 让 antd Tree 先完成 onDrop 内部清理 paint，
      // 下一帧再 commit 新 treeData，消除"拖完瞬间"的闪烁
      startTransition(() => {
        if (targetFolderId == null) {
          setUncategorizedNotes(newOrder);
        } else {
          setNotesByFolder((prev) => {
            const next = new Map(prev);
            next.set(targetFolderId!, newOrder);
            return next;
          });
        }
      });
      try {
        await noteApi.reorder(newOrder.map((n) => n.id));
        useAppStore.getState().bumpNotesRefresh();
      } catch (e) {
        message.error(String(e));
        // 失败回滚：重拉
        if (targetFolderId == null) {
          loadingUncategorizedRef.current = false;
          void loadUncategorizedNotes();
        } else {
          loadingNotesRef.current.delete(targetFolderId);
          void loadNotesForFolder(targetFolderId);
        }
      }
      return;
    }

    // 拖动文件夹时：目标是笔记 / 「未分类」都已被 allowDrop 拦下（不显示指示线），这里仅兜底。
    // 「未分类」不是真实文件夹，Number() 出来是 NaN，放过去会拿 NaN 调 move / reorder。
    if (isNoteKey(dropKey) || dropKey === UNCATEGORIZED_KEY) return;

    const dragId = Number(dragKey);
    const dropId = Number(dropKey);
    if (!Number.isFinite(dragId) || !Number.isFinite(dropId)) return;
    const currentParentId = findFolderParentId(folders, dragId);

    const posArr = info.node.pos.split("-");
    const dropOffset = info.dropPosition - Number(posArr[posArr.length - 1]);

    try {
      if (!dropToGap) {
        if (currentParentId === dropId) {
          const siblings = getChildIds(folders, dropId);
          const withoutDrag = siblings.filter((id) => id !== dragId);
          await folderApi.reorder([dragId, ...withoutDrag]);
        } else {
          await folderApi.move(dragId, dropId);
          const siblings = getChildIds(folders, dropId);
          await folderApi.reorder([dragId, ...siblings]);
        }
        loadFolders();
        useAppStore.getState().bumpFoldersRefresh();
        return;
      }

      const newParentId = findFolderParentId(folders, dropId);
      const rawSiblings = getChildIds(folders, newParentId);
      const withoutDrag = rawSiblings.filter((id) => id !== dragId);
      const targetIdx = withoutDrag.indexOf(dropId);
      const insertIdx = dropOffset <= 0 ? targetIdx : targetIdx + 1;
      const newOrder = [...withoutDrag];
      newOrder.splice(insertIdx, 0, dragId);

      if (currentParentId !== newParentId) {
        await folderApi.move(dragId, newParentId);
      }
      await folderApi.reorder(newOrder);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  // ─── 单击/双击 ─────────────────────────────

  /** 在 notesByFolder 缓存 + 未分类列表 里按 id 查找笔记 */
  function findNoteById(id: number): Note | null {
    for (const list of notesByFolder.values()) {
      const found = list.find((n) => n.id === id);
      if (found) return found;
    }
    return uncategorizedNotes.find((n) => n.id === id) ?? null;
  }

  function handleTitleClick(key: string) {
    if (key.startsWith(NEW_NODE_PREFIX) || isMoreKey(key)) return;
    if (editingKey === key) return;

    // 点文件夹 / 未分类 → 退出笔记多选（多选只在笔记之间维持）
    if (!isNoteKey(key)) clearMultiSelect();

    // 「未分类」虚拟根节点：单击 = 仅切换选中 + 跳转；展开/折叠改由双击触发
    if (key === UNCATEGORIZED_KEY) {
      if (selectedKey === UNCATEGORIZED_KEY) {
        setSelectedKey(null);
        navigate("/notes");
      } else {
        setSelectedKey(UNCATEGORIZED_KEY);
        navigate("/notes?folder=uncategorized");
      }
      return;
    }

    // 笔记叶节点：单击打开编辑器；300ms 内同节点二次点击 → 进入重命名
    if (isNoteKey(key)) {
      const now = Date.now();
      const last = lastClickRef.current;
      if (last && last.key === key && now - last.time < 300) {
        lastClickRef.current = null;
        const note = findNoteById(noteIdFromKey(key));
        if (note) startRename(key, note.title || "");
        return;
      }
      lastClickRef.current = { key, time: now };
      const id = noteIdFromKey(key);
      if (Number.isFinite(id)) {
        setSelectedKey(key);
        navigate(`/notes/${id}`);
      }
      return;
    }

    // 文件夹单击 = 仅切换选中 + 跳转；展开/折叠改由双击触发，重命名走 F2/右键菜单
    if (selectedKey === key) {
      setSelectedKey(null);
      navigate("/notes");
    } else {
      setSelectedKey(key);
      navigate(`/notes?folder=${key}`);
    }
  }

  /** 文件夹/未分类的双击 = 切换展开/折叠。笔记叶子不参与（无展开态）。 */
  function handleTitleDoubleClick(key: string) {
    if (key.startsWith(NEW_NODE_PREFIX) || isNoteKey(key) || isMoreKey(key)) return;
    if (key === UNCATEGORIZED_KEY) {
      const cur = uncategorizedExpanded;
      setUncategorizedExpanded(!cur);
      if (!cur && uncategorizedNotes.length === 0) {
        void loadUncategorizedNotes();
      }
      return;
    }
    const wasExpanded = expandedKeys.some((k) => String(k) === key);
    useAppStore.getState().setNotesFolderCollapsed(key, wasExpanded);
    if (!wasExpanded) {
      const id = Number(key);
      if (Number.isFinite(id) && !notesByFolder.has(id)) {
        void loadNotesForFolder(id);
      }
    }
  }

  // ─── 多选（仅笔记）─────────────────────────
  // 笔记节点点击的统一入口：带修饰键 → 多选；否则走原 handleTitleClick（打开/重命名）。
  // 返回 true 表示"已作为多选处理，调用方不要再走普通打开逻辑"。
  function handleNoteClickWithModifiers(
    key: string,
    e: React.MouseEvent,
  ): boolean {
    // Ctrl/Cmd：切换该笔记的多选态，不打开、不导航
    if (e.ctrlKey || e.metaKey) {
      setSelectedNoteKeys((prev) => {
        const next = new Set(prev);
        if (next.has(key)) next.delete(key);
        else next.add(key);
        return next;
      });
      multiSelectAnchorRef.current = key;
      return true;
    }
    // Shift：从锚点到当前，按展示顺序连选；无锚点则退化为单选该项
    if (e.shiftKey) {
      const anchor = multiSelectAnchorRef.current;
      if (!anchor) {
        setSelectedNoteKeys(new Set([key]));
        multiSelectAnchorRef.current = key;
        return true;
      }
      const ai = flatNoteKeys.indexOf(anchor);
      const bi = flatNoteKeys.indexOf(key);
      if (ai === -1 || bi === -1) {
        setSelectedNoteKeys(new Set([key]));
        multiSelectAnchorRef.current = key;
        return true;
      }
      const [lo, hi] = ai <= bi ? [ai, bi] : [bi, ai];
      setSelectedNoteKeys(new Set(flatNoteKeys.slice(lo, hi + 1)));
      return true;
    }
    // 普通点击：清空多选，把锚点设到当前，交回普通打开逻辑
    if (selectedNoteKeys.size > 0) setSelectedNoteKeys(new Set());
    multiSelectAnchorRef.current = key;
    return false;
  }

  /** 清空多选（点文件夹/空白/Esc 时调用） */
  function clearMultiSelect() {
    if (selectedNoteKeys.size > 0) setSelectedNoteKeys(new Set());
    multiSelectAnchorRef.current = null;
  }

  // ─── F2 快捷键 ─────────────────────────────

  function handleTreeKeyDown(e: React.KeyboardEvent) {
    // Esc：退出笔记多选
    if (e.key === "Escape" && selectedNoteKeys.size > 0 && !editingKey) {
      e.preventDefault();
      clearMultiSelect();
      return;
    }
    if (e.key === "F2" && selectedKey && !editingKey) {
      const name = findFolderName(selectedKey ? folders : [], Number(selectedKey));
      if (name !== null) {
        e.preventDefault();
        startRename(selectedKey, name);
      }
    }
  }

  // ─── 同级排序（右键「上移 / 下移 / 移到最前 / 移到最后」）────────
  // 拖拽之外的精确排序入口：拖拽判定再收紧，也总有手抖的时候，菜单一步到位。

  type SiblingMove = "up" | "down" | "top" | "bottom";

  /** from 在 [lo, hi) 区间内按方向挪动后的下标 */
  function siblingMoveTarget(from: number, lo: number, hi: number, dir: SiblingMove): number {
    switch (dir) {
      case "up":
        return Math.max(lo, from - 1);
      case "down":
        return Math.min(hi - 1, from + 1);
      case "top":
        return lo;
      case "bottom":
        return hi - 1;
    }
  }

  function loadedSiblingNotes(note: Note): Note[] {
    return note.folder_id == null
      ? uncategorizedNotes
      : (notesByFolder.get(note.folder_id) ?? []);
  }

  /** 笔记在本档（置顶档 / 普通档）里能否上移 / 下移，用于菜单置灰 */
  function noteMoveBounds(note: Note): { canUp: boolean; canDown: boolean } {
    const siblings = loadedSiblingNotes(note);
    const tier = siblings.filter((n) => n.is_pinned === note.is_pinned);
    const idx = tier.findIndex((n) => n.id === note.id);
    // 普通档排在最后：文件夹还有没加载出来的笔记时，它们都在已加载的普通笔记之后
    const folderKey = note.folder_id == null ? UNCATEGORIZED_KEY : String(note.folder_id);
    const total = folderTotals.get(folderKey) ?? siblings.length;
    const hasUnloadedAfter = !note.is_pinned && siblings.length < total;
    return {
      canUp: idx > 0,
      canDown: idx >= 0 && (idx < tier.length - 1 || hasUnloadedAfter),
    };
  }

  /**
   * 笔记同级移动。列表恒按 is_pinned DESC 分档，sort_order 只在档内生效
   * （与 handleDrop 的吸附逻辑同口径），所以只在本档内挪。
   * 用后端全量 id（不分页）重排：只拿已加载的前 100 篇 reorder 会和未加载的 sort_order 撞车。
   */
  async function moveNoteAmongSiblings(note: Note, dir: SiblingMove) {
    try {
      const fullIds = await noteApi.listIdsForReorder(
        note.folder_id == null
          ? { uncategorized: true, sort_by: "custom" }
          : { folder_id: note.folder_id, include_descendants: false, sort_by: "custom" },
      );
      // 置顶笔记是全量序列的前缀；置顶的都在第一页里，用已加载的数据认出前缀长度
      const pinnedIds = new Set(
        loadedSiblingNotes(note).filter((n) => n.is_pinned).map((n) => n.id),
      );
      let pinnedCount = 0;
      while (pinnedCount < fullIds.length && pinnedIds.has(fullIds[pinnedCount])) {
        pinnedCount++;
      }
      const [lo, hi] = note.is_pinned ? [0, pinnedCount] : [pinnedCount, fullIds.length];
      const from = fullIds.indexOf(note.id);
      if (from < lo || from >= hi) return;
      const to = siblingMoveTarget(from, lo, hi, dir);
      if (to === from) return;
      const next = [...fullIds];
      next.splice(from, 1);
      next.splice(to, 0, note.id);
      await noteApi.reorder(next);
      if (note.folder_id == null) {
        loadingUncategorizedRef.current = false;
        void loadUncategorizedNotes();
      } else {
        loadingNotesRef.current.delete(note.folder_id);
        void loadNotesForFolder(note.folder_id);
      }
      useAppStore.getState().bumpNotesRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  function folderMoveBounds(folderId: number): { canUp: boolean; canDown: boolean } {
    const siblings = getChildIds(folders, findFolderParentId(folders, folderId));
    const idx = siblings.indexOf(folderId);
    return { canUp: idx > 0, canDown: idx >= 0 && idx < siblings.length - 1 };
  }

  async function moveFolderAmongSiblings(folderId: number, dir: SiblingMove) {
    const siblings = getChildIds(folders, findFolderParentId(folders, folderId));
    const from = siblings.indexOf(folderId);
    if (from < 0) return;
    const to = siblingMoveTarget(from, 0, siblings.length, dir);
    if (to === from) return;
    const next = [...siblings];
    next.splice(from, 1);
    next.splice(to, 0, folderId);
    try {
      await folderApi.reorder(next);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  /**
   * 把某层文件夹按规则排一次序（parentId=null 为根层），结果写回 sort_order，之后仍可手动拖。
   * 名称在前端用 localeCompare("zh") 排（拼音序，SQLite 按码点排中文是乱的）；时间交给后端算子树最新笔记。
   */
  async function sortFolderChildren(parentId: number | null, mode: FolderSortMode) {
    try {
      const list = parentId === null ? folders : findFolderNode(folders, parentId)?.children ?? [];
      await sortFolderLevel(parentId, list, mode);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
      message.success("已排序，之后仍可拖动调整");
    } catch (e) {
      message.error(String(e));
    }
  }

  /** 提交「移动到…」（文件夹）：后端会拦住移到自身 / 子孙；移过去后排在目标层最后 */
  async function submitFolderMove() {
    if (!folderMoveTarget || moveTargetValue === null) return;
    const target = moveTargetValue === ROOT_FOLDER_VALUE ? null : moveTargetValue;
    try {
      await folderApi.move(folderMoveTarget.id, target);
      const siblings = getChildIds(folders, target).filter((id) => id !== folderMoveTarget.id);
      await folderApi.reorder([...siblings, folderMoveTarget.id]);
      setFolderMoveTarget(null);
      loadFolders();
      useAppStore.getState().bumpFoldersRefresh();
      message.success(`已移动「${folderMoveTarget.name}」`);
    } catch (e) {
      message.error(String(e));
    }
  }

  /** 四个同级排序菜单项；已在顶 / 底的方向置灰 */
  function siblingMoveEntries(
    bounds: { canUp: boolean; canDown: boolean },
    onMove: (dir: SiblingMove) => Promise<void>,
  ): ContextMenuEntry[] {
    const item = (
      key: string,
      dir: SiblingMove,
      label: string,
      icon: React.ReactNode,
      enabled: boolean,
    ): ContextMenuEntry => ({
      key,
      icon,
      label,
      disabled: !enabled,
      onClick: () => {
        setContextMenu(null);
        void onMove(dir);
      },
    });
    return [
      item("move-up", "up", "上移", <ArrowUp size={14} />, bounds.canUp),
      item("move-down", "down", "下移", <ArrowDown size={14} />, bounds.canDown),
      item("move-first", "top", "移到最前", <ArrowUpToLine size={14} />, bounds.canUp),
      item("move-last", "bottom", "移到最后", <ArrowDownToLine size={14} />, bounds.canDown),
    ];
  }

  // ─── 右键菜单 ─────────────────────────────

  function buildMenuItems(key: string, name: string): ContextMenuEntry[] {
    const close = () => setContextMenu(null);

    // ─── 笔记叶子菜单 ───
    if (isNoteKey(key)) {
      const noteId = noteIdFromKey(key);
      const note = findNoteById(noteId);
      const isPinned = note?.is_pinned ?? false;

      // 右键的笔记在多选集合且选了不止一项 → 顶部给一组批量操作。
      // （只对"已多选"展示；单篇右键仍走下方原菜单）
      const inMultiSelect = selectedNoteKeys.has(key) && selectedNoteKeys.size > 1;
      const batchEntries: ContextMenuEntry[] = inMultiSelect
        ? [
            {
              key: "batch-move",
              icon: <FolderOpen size={14} />,
              label: `移动选中的 ${selectedNoteKeys.size} 篇到…`,
              onClick: () => {
                close();
                openMoveModal();
              },
            },
            {
              key: "batch-export",
              icon: <FileDown size={14} />,
              label: `导出选中的 ${selectedNoteKeys.size} 篇…`,
              onClick: () => {
                close();
                void exportNotesBatchAsMarkdown(
                  [...selectedNoteKeys].map(noteIdFromKey),
                );
              },
            },
            {
              key: "batch-trash",
              icon: <Trash2 size={14} />,
              label: `移到回收站（${selectedNoteKeys.size} 篇）`,
              danger: true,
              onClick: () => {
                close();
                trashSelectedNotes();
              },
            },
            { type: "divider" },
          ]
        : [];

      return [
        ...batchEntries,
        {
          key: "open",
          icon: <ExternalLink size={14} />,
          label: "打开",
          onClick: () => {
            navigate(`/notes/${noteId}`);
            close();
          },
        },
        {
          // 弹独立 OS 窗口：多篇笔记可同时弹出，用 Win+方向键 Snap 到左右半屏对照看。
          // 能力早就有（services/popout_window.rs），但之前只有编辑器工具栏一个入口，
          // 用户根本发现不了，这里补一个更顺手的。
          key: "open-in-new-window",
          icon: <AppWindow size={14} />,
          label: "在新窗口打开",
          onClick: () => {
            void noteApi
              .openInNewWindow(noteId)
              .catch((err) => message.error(`打开新窗口失败：${err}`));
            close();
          },
        },
        {
          key: "rename",
          icon: <Edit3 size={14} />,
          label: "重命名",
          onClick: () => {
            startRename(key, name);
            close();
          },
        },
        // 单篇「移动到…」：复用批量移动的 TreeSelect 弹窗。多选(>1)时顶部已有批量
        // 「移动选中的 N 篇到…」入口，故这里仅在非多选时展示，避免两个移动项并存造成歧义。
        ...(!inMultiSelect
          ? [
              {
                key: "move-to",
                icon: <FolderOpen size={14} />,
                label: "移动到…",
                onClick: () => {
                  close();
                  openMoveModalForNote(noteId);
                },
              } as ContextMenuEntry,
            ]
          : []),
        {
          key: "copy-wiki",
          icon: <Copy size={14} />,
          label: "复制 wiki 链接",
          onClick: () => {
            navigator.clipboard
              .writeText(`[[${name}]]`)
              .then(() => message.success("已复制"))
              .catch((err) => message.error(String(err)));
            close();
          },
        },
        {
          // 复制笔记数字 ID：给外部 agent / MCP 用，拿到 ID 后直接 get_note(id)，
          // 省去"搜标题/搜内容"的耗 token 步骤。ID 即 notes 表自增主键。
          key: "copy-note-id",
          icon: <Hash size={14} />,
          label: "复制笔记 ID",
          onClick: () => {
            navigator.clipboard
              .writeText(String(noteId))
              .then(() => message.success(`已复制 ID：${noteId}`))
              .catch((err) => message.error(String(err)));
            close();
          },
        },
        { type: "divider" },
        // 导出：与笔记列表页 / 编辑器同口径的三种格式，实现统一走 lib/exportActions
        {
          key: "export-md",
          icon: <FileTypeIcon type="md" size={14} />,
          label: "导出为 Markdown",
          onClick: () => {
            close();
            void exportNoteAsMarkdown(noteId);
          },
        },
        {
          key: "export-word",
          icon: <FileTypeIcon type="docx" size={14} />,
          label: "导出为 Word (.docx)",
          onClick: () => {
            close();
            void exportNoteAsWord(noteId, name);
          },
        },
        {
          key: "export-html",
          icon: <FileDown size={14} />,
          label: "导出为 HTML (单文件)",
          onClick: () => {
            close();
            void exportNoteAsHtml(noteId, name);
          },
        },
        {
          // 写好的笔记想反复套用：以前只能去设置页新建空白模板再粘贴，这里一步存成模板
          key: "save-as-template",
          icon: <LayoutTemplate size={14} />,
          label: "另存为模板…",
          onClick: () => {
            close();
            setSaveTplTarget({ id: noteId, name });
          },
        },
        { type: "divider" },
        {
          key: "compare-with-note",
          icon: <GitCompare size={14} />,
          label: "与另一篇笔记对比…",
          onClick: () => {
            setCompareFirstNoteId(noteId);
            close();
          },
        },
        {
          key: "toggle-pin",
          icon: isPinned ? <PinOff size={14} /> : <Pin size={14} />,
          label: isPinned ? "取消置顶" : "置顶",
          onClick: async () => {
            close();
            try {
              const next = await noteApi.togglePin(noteId);
              message.success(next ? "已置顶" : "已取消置顶");
              useAppStore.getState().bumpNotesRefresh();
            } catch (e) {
              message.error(String(e));
            }
          },
        },
        // 同级排序只针对右键的这一篇；多选时语义不明（整批挪？逐个挪？），不展示
        ...(!inMultiSelect && note
          ? siblingMoveEntries(noteMoveBounds(note), (dir) =>
              moveNoteAmongSiblings(note, dir),
            )
          : []),
        { type: "divider" },
        {
          key: "soft-delete",
          icon: <Trash2 size={14} />,
          label: "移到回收站",
          danger: true,
          onClick: async () => {
            close();
            try {
              await trashApi.softDelete(noteId);
              useTabsStore.getState().closeTab(noteId);
              notifyNotesTrashed(message, [noteId]);
              useAppStore.getState().bumpNotesRefresh();
            } catch (e) {
              message.error(String(e));
            }
          },
        },
      ];
    }

    // ─── 文件夹菜单（原有逻辑） ───
    const folderId = Number(key);
    return [
      // ─── 创建：高频操作放第一位 ───
      {
        key: "new-note",
        icon: <NotebookText size={14} />,
        label: "在此新建笔记",
        onClick: () => {
          createBlankAndOpen(folderId, navigate);
          close();
        },
      },
      {
        key: "new-child",
        icon: <Plus size={14} />,
        label: "新建子文件夹",
        onClick: () => {
          startCreateChild(key);
          close();
        },
      },
      { type: "divider" },
      // ─── 对此文件夹问 AI：新建一个 RAG 范围限定到本文件夹（含子孙）的会话并跳转 ───
      {
        key: "ask-ai-folder",
        icon: <Sparkles size={14} />,
        label: "对此文件夹问 AI",
        onClick: async () => {
          close();
          try {
            const conv = await aiChatApi.createConversation(
              `📁 ${name}`,
              undefined,
              folderId,
            );
            navigate("/ai", { state: { activeConvId: conv.id } });
          } catch (e) {
            message.error(`发起文件夹问答失败: ${e}`);
          }
        },
      },
      { type: "divider" },
      {
        key: "new-from-template",
        icon: <LayoutTemplate size={14} />,
        label: "从模板新建…",
        onClick: () => {
          setTemplatePickerFolder(folderId);
          close();
        },
      },
      { type: "divider" },
      // ─── 导入：与"+ 新建笔记"按钮口径一致（MD/TXT/PDF/Word），文件夹递归是侧边栏独占 ───
      {
        key: "import-text",
        icon: <FileTypeIcon type="md" size={14} />,
        label: "导入 Markdown / TXT 文件…",
        onClick: () => {
          void importTextFlow(folderId);
          close();
        },
      },
      {
        key: "import-md-folder",
        icon: <FolderOpen size={14} />,
        label: "导入 Markdown 文件夹…",
        onClick: () => {
          void handleImportMdFolder(folderId);
          close();
        },
      },
      {
        key: "import-pdf",
        icon: <FileTypeIcon type="pdf" size={14} />,
        label: "导入 PDF…",
        onClick: () => {
          void importPdfsFlow(folderId);
          close();
        },
      },
      {
        key: "import-word",
        icon: <FileTypeIcon type="docx" size={14} />,
        label: "导入 Word…",
        onClick: () => {
          void importWordFlow(folderId);
          close();
        },
      },
      {
        key: "import-excel",
        icon: <FileTypeIcon type="xlsx" size={14} />,
        label: "导入 Excel / CSV…",
        onClick: () => {
          void importExcelFlow(folderId);
          close();
        },
      },
      // 导出与上面的导入成对：侧边栏原先只有导入没有导出，这里补齐
      {
        key: "export-folder",
        icon: <FolderOutput size={14} />,
        label: "导出此文件夹…",
        onClick: () => {
          setExportTarget({ id: folderId, name });
          close();
        },
      },
      { type: "divider" },
      {
        key: "color-label",
        label: (
          <span
            className="flex items-center gap-2"
            style={{ color: token.colorTextSecondary, fontSize: 12 }}
          >
            <Palette size={12} />
            图标颜色
          </span>
        ),
        disabled: true,
      },
      {
        type: "custom",
        key: "color-picker",
        render: () => (
          <div className="px-2 pb-2 pt-1">
            <TagColorPicker
              value={findFolderColor(folders, folderId)}
              allowClear
              onChange={async (c) => {
                close();
                try {
                  await folderApi.setColor(folderId, c);
                  useAppStore.getState().bumpFoldersRefresh();
                } catch (e) {
                  message.error(String(e));
                }
              }}
            />
          </div>
        ),
      },
      { type: "divider" },
      ...siblingMoveEntries(folderMoveBounds(folderId), (dir) =>
        moveFolderAmongSiblings(folderId, dir),
      ),
      {
        key: "sort-children",
        icon: <ArrowDownAZ size={14} />,
        label: "排序子文件夹…",
        disabled: (findFolderNode(folders, folderId)?.children.length ?? 0) < 2,
        onClick: () => {
          setFolderSortTarget({ id: folderId, name });
          close();
        },
      },
      {
        key: "move-folder",
        icon: <FolderInput size={14} />,
        label: "移动到…",
        onClick: () => {
          setMoveTargetValue(null);
          setFolderMoveTarget({ id: folderId, name });
          close();
        },
      },
      // v74 加密文件夹：里面（含子文件夹）的笔记全部加密，新建 / 移入的自动加密
      (() => {
        const node = findFolderNode(folders, folderId);
        const inherited = !node?.is_encrypted && isFolderEncrypted(folders, node?.parent_id);
        return {
          key: "encrypt-folder",
          icon: node?.is_encrypted ? <Unlock size={14} /> : <Lock size={14} />,
          label: node?.is_encrypted ? "取消文件夹加密…" : inherited ? "加密文件夹（上级已加密）" : "加密文件夹…",
          onClick: () => {
            close();
            if (node) void folderEnc.toggle(node, inherited);
          },
        };
      })(),
      { type: "divider" },
      {
        key: "rename",
        icon: <Edit3 size={14} />,
        label: "重命名",
        onClick: () => {
          startRename(key, name);
          close();
        },
      },
      { type: "divider" },
      {
        key: "delete",
        icon: <Trash size={14} />,
        label: "删除",
        danger: true,
        onClick: () => {
          confirmDelete(key, name);
          close();
        },
      },
    ];
  }

  // ─── 导入到当前文件夹 ─────────────────────
  // 单文件导入（MD/TXT/PDF/Word）已统一走 noteCreator 里的 importTextFlow / importPdfsFlow / importWordFlow，
  // 这里只保留侧边栏独有的"扫描文件夹递归导入"流程（带 ImportPreviewModal 选副本策略 + 保留层级）。

  /**
   * - `folderId`：导入到哪个文件夹，null = 根
   * - `presetPath`：已知源目录（拖入文件夹时拿到了系统路径）就跳过选择框
   */
  async function handleImportMdFolder(folderId: number | null, presetPath?: string) {
    try {
      const picked =
        presetPath ??
        (await openDialog({
          directory: true,
          title: "选择要导入的 Markdown 文件夹",
        }));
      if (!picked || Array.isArray(picked)) return;
      const rootPath = picked;
      const hide = message.loading("扫描中…", 0);
      let files: ScannedFile[];
      try {
        files = await importApi.scan(rootPath);
      } catch (e) {
        hide();
        message.error(`扫描失败: ${e}`);
        return;
      }
      hide();
      if (files.length === 0) {
        message.info("该文件夹下没有 .md 文件");
        return;
      }
      setImportPreview({ files, rootPath, folderId });
    } catch (e) {
      message.error(`选择目录失败: ${e}`);
    }
  }

  // ─── OS 文件拖入新建笔记 ───────────────────

  /** 识别 .md/.markdown/.txt 文本文件（按扩展名；MIME 在 Windows 上常为空） */
  function isDroppedTextFile(f: File): boolean {
    const dot = f.name.lastIndexOf(".");
    if (dot < 0) return false;
    const ext = f.name.slice(dot + 1).toLowerCase();
    return ext === "md" || ext === "markdown" || ext === "txt";
  }

  /** 只有 OS 文件拖入（dataTransfer.types 含 "Files"）才视为新建笔记场景，避免干扰 Tree 内部节点拖动 */
  function hasOsFiles(dt: DataTransfer): boolean {
    // dataTransfer.types 在 DOMStringList / ReadonlyArray 两种实现间兼容，统一转数组再判断
    for (let i = 0; i < dt.types.length; i++) {
      if (dt.types[i] === "Files") return true;
    }
    return false;
  }

  /**
   * 尝试从 File 对象上读非标准的 `path` 属性（Tauri 2 + WebView2 在 dragDropEnabled=false
   * 时会把 OS 绝对路径挂上来）。返回值为 null 表示至少一个文件没拿到路径。
   *
   * Why: 能拿到路径就能走 `importApi.importSelected` 全流程（去重 / source_file_path /
   *      副本策略等），比"读内容 + noteApi.create"信息量大一个维度。
   */
  function collectOsPaths(files: File[]): string[] | null {
    const paths: string[] = [];
    for (const f of files) {
      const p = (f as File & { path?: string }).path;
      if (!p) return null;
      paths.push(p);
    }
    return paths;
  }

  /**
   * 把拖入的文件各自建成笔记。优先走 importApi.importSelected（能拿到 OS 路径时，
   * 享受去重/副本/source_file 追踪）；否则回退到前端 File.text() + noteApi.create。
   */
  async function handleOsFilesDropped(files: File[]) {
    const texts = files.filter(isDroppedTextFile);
    const skipped = files.length - texts.length;
    if (texts.length === 0) {
      message.warning("仅支持 .md / .txt 拖入新建笔记（附件拖放请拖到编辑器内）");
      return;
    }

    // ── 快路径：能拿到 OS 路径则走 importApi（仅对 .md/.markdown，.txt 走慢路径） ──
    const mdOnly = texts.filter((f) => {
      const ext = f.name.slice(f.name.lastIndexOf(".") + 1).toLowerCase();
      return ext === "md" || ext === "markdown";
    });
    const paths = mdOnly.length === texts.length ? collectOsPaths(texts) : null;
    // T-016: 当前侧栏选中了文件夹时，落到该文件夹下（OB 用户期望）；未选中则落根。
    // 复用与「+ 新建笔记」同一份判定 —— 原来这里是裸 Number(selectedKey)，
    // 选中的是「未分类」或某篇笔记时会算出 NaN 当文件夹 id 传下去。
    const targetFolderId = newNoteTarget.folderId;
    if (paths && paths.length > 0) {
      const job = await beginTrackedImportJob(
        "Markdown / 文本",
        paths.length,
        "import:progress",
      );
      try {
        const result = await importApi.importSelected(paths, targetFolderId);
        job.finish(result.imported, result.errors.length);
        const parts: string[] = [];
        if (result.imported > 0) parts.push(`新建 ${result.imported}`);
        if (result.duplicated > 0) parts.push(`副本 ${result.duplicated}`);
        if (result.skipped > 0) parts.push(`跳过 ${result.skipped}`);
        message.success(parts.length ? `导入完成：${parts.join("，")}` : "无新增");
        if (result.errors.length > 0) {
          console.warn("[notes-panel drop] 导入失败:", result.errors);
          message.warning(`${result.errors.length} 个文件失败`);
        }
        useAppStore.getState().bumpNotesRefresh();
        useAppStore.getState().bumpFoldersRefresh();
      } catch (e) {
        job.cancel();
        message.error(`导入失败: ${e}`);
      }
      return;
    }

    // ── 慢路径：File.text() + noteApi.create（含 .txt / 路径不可用场景） ──
    let lastId: number | null = null;
    let ok = 0;
    const errors: string[] = [];
    for (const f of texts) {
      try {
        const content = await f.text();
        const title = f.name.replace(/\.(md|markdown|txt)$/i, "").trim() || "未命名";
        // T-016: 与快路径保持一致，选中文件夹时落到该文件夹
        const note = await noteApi.create({
          title,
          content,
          folder_id: targetFolderId,
        });
        lastId = note.id;
        ok++;
      } catch (e) {
        errors.push(`${f.name}: ${e}`);
      }
    }
    if (ok > 0) {
      message.success(
        `已新建 ${ok} 篇笔记${skipped > 0 ? `（忽略 ${skipped} 个非文本文件）` : ""}`,
      );
      useAppStore.getState().bumpNotesRefresh();
      useAppStore.getState().bumpFoldersRefresh();
      if (lastId) navigate(`/notes/${lastId}`);
    }
    if (errors.length > 0) {
      console.warn("[notes-panel drop] 导入失败:", errors);
      message.warning(`${errors.length} 个文件失败`);
    }
  }

  // ─── 自定义节点渲染 ─────────────────────────

  function renderTitle(node: DataNode): React.ReactNode {
    const key = String(node.key);

    if (key.startsWith(NEW_NODE_PREFIX)) {
      return (
        <Input
          size="small"
          placeholder="子文件夹名称"
          value={newChildName}
          onChange={(e) => setNewChildName(e.target.value)}
          onPressEnter={submitCreateChild}
          onKeyDown={(e) => {
            // 输入框在 antd Tree 里：按键冒泡到 Tree 的键盘导航，空格会被当成「选中节点」并 preventDefault，
            // 打不出空格（用户反馈）；方向键 / Home / End 同理会被吃掉
            e.stopPropagation();
            if (e.key === "Escape") {
              cancelEditRef.current = true;
              setCreatingUnderKey(null);
              setNewChildName("");
            }
          }}
          onBlur={submitCreateChild}
          autoFocus
          allowClear
          style={{ width: "100%", minWidth: 0 }}
          onClick={(e) => e.stopPropagation()}
          // 阻止 mousedown 冒泡到 Tree node：在输入框拖选文本时不让 HTML5 drag 启动
          onMouseDown={(e) => e.stopPropagation()}
          draggable={false}
          suffix={
            <MicButton
              size="small"
              stripTrailingPunctuation
              onTranscribed={(text) =>
                setNewChildName((prev) => (prev ? `${prev} ${text}` : text))
              }
            />
          }
        />
      );
    }

    if (editingKey === key) {
      return (
        <Input
          size="small"
          value={editingName}
          onChange={(e) => setEditingName(e.target.value)}
          onPressEnter={submitRename}
          onKeyDown={(e) => {
            e.stopPropagation(); // 同上：别让 Tree 的键盘导航吃掉空格 / 方向键
            if (e.key === "Escape") {
              cancelEditRef.current = true;
              setEditingKey(null);
              setEditingName("");
            }
          }}
          onBlur={submitRename}
          autoFocus
          onFocus={(e) => e.target.select()}
          style={{ width: "100%", minWidth: 0 }}
          onClick={(e) => e.stopPropagation()}
          onMouseDown={(e) => e.stopPropagation()}
          draggable={false}
        />
      );
    }

    if (isDropHintKey(key)) {
      return (
        <span
          className="truncate"
          style={{ fontSize: 12, color: token.colorTextTertiary, fontStyle: "italic" }}
        >
          {String(node.title ?? "")}
        </span>
      );
    }

    if (isMoreKey(key)) {
      const folderKey = key.slice(MORE_NODE_PREFIX.length);
      const listUrl =
        folderKey === UNCATEGORIZED_KEY
          ? "/notes?folder=uncategorized"
          : `/notes?folder=${folderKey}`;
      return (
        <span
          className="flex items-center gap-2 w-full min-w-0"
          style={{ fontSize: 12, color: token.colorTextTertiary }}
          onClick={(e) => e.stopPropagation()}
        >
          <span className="truncate">{String(node.title ?? "")}</span>
          <a onClick={() => loadMoreNotes(folderKey)}>加载更多</a>
          <a onClick={() => navigate(listUrl)}>在列表中查看全部</a>
        </span>
      );
    }

    const name = String(node.title ?? "");
    const { emoji, rest } = parseEmojiPrefix(name);
    const display = rest || name;
    // 右键菜单当前指向本节点 → 灰底 + 1px 主色描边。
    // 原来只有描边，细字号下几乎看不出来，未打开的笔记被右键时看着像"没反应"；
    // 底色用中性灰而不是主色淡底 —— 主色淡底已经被"多选"和 antd 的"当前打开行"占着，
    // 同色会分不清这行到底是被选中还是正被右键。
    const contextActive = contextMenu?.key === key;
    // 描边单独拆出来：多选中的节点右键时要保留多选的底色，只让描边覆盖上去
    const ctxOutline: React.CSSProperties = contextActive
      ? {
          outline: `1px solid ${token.colorPrimary}`,
          outlineOffset: 2,
          borderRadius: 4,
        }
      : {};
    const ctxStyle: React.CSSProperties = contextActive
      ? { background: token.colorFillTertiary, ...ctxOutline }
      : {};

    if (isNoteKey(key)) {
      const isMultiSelected = selectedNoteKeys.has(key);
      // 白板换个图标：它点开进的是画布而不是编辑器，列表里长得跟普通笔记
      // 一模一样的话，用户只能靠点进去才知道是哪种。
      const nodeData = (node as EnrichedNode).data;
      const isWhiteboard =
        nodeData?.isNote === true && nodeData.note.note_type === "whiteboard";
      // 多选高亮：用主色淡底，区别于 antd 的"当前打开"行高亮，又彼此和谐
      const multiStyle: React.CSSProperties = isMultiSelected
        ? {
            background: token.colorPrimaryBg,
            borderRadius: 4,
            outline: `1px solid ${token.colorPrimaryBorder}`,
          }
        : {};
      return (
        <span
          className="flex items-center gap-1.5 w-full min-w-0"
          onClick={(e) => {
            e.stopPropagation();
            // 带 Ctrl/Cmd/Shift → 多选处理，吞掉点击不打开
            if (handleNoteClickWithModifiers(key, e)) return;
            handleTitleClick(key);
          }}
          title={name}
          // multiStyle 后置：多选高亮压过右键灰底（选中状态不能因为右键就没了）；
          // ctxOutline 再压最后，保证被右键的那个节点始终有一圈主色描边
          style={{ ...ctxStyle, ...multiStyle, ...ctxOutline }}
        >
          {emoji ? (
            <span style={{ fontSize: 14, flexShrink: 0, lineHeight: 1 }}>
              {emoji}
            </span>
          ) : isWhiteboard ? (
            <PenTool
              size={13}
              style={{ flexShrink: 0, color: token.colorPrimary }}
            />
          ) : (
            <FileText
              size={13}
              style={{ flexShrink: 0, color: token.colorTextTertiary }}
            />
          )}
          <span className="truncate">{display}</span>
        </span>
      );
    }

    // 「未分类」虚拟根：用 Inbox 图标 + 次要色，与普通文件夹的实心 Folder 主色区分
    if (key === UNCATEGORIZED_KEY) {
      return (
        <span
          className="flex items-center gap-1.5 w-full"
          onClick={(e) => {
            e.stopPropagation();
            // 双击的第二次 click（detail===2）让 onDoubleClick 处理，跳过单击逻辑
            if (e.detail > 1) return;
            handleTitleClick(key);
          }}
          onDoubleClick={(e) => {
            e.stopPropagation();
            handleTitleDoubleClick(key);
          }}
          title={name}
          style={ctxStyle}
        >
          <Inbox
            size={14}
            strokeWidth={2}
            style={{ flexShrink: 0, color: token.colorTextSecondary }}
          />
          <span className="truncate flex-1 min-w-0" style={{ color: token.colorTextSecondary }}>
            {display}
          </span>
          <FolderCount node={node} />
        </span>
      );
    }

    // 文件夹：emoji 优先；否则用 hash 配色的填充文件夹图标
    // 子文件夹（非根级）在图标中央叠一个小白点，让用户一眼区分层级
    const folderData = (node as EnrichedNode).data;
    const isChildFolder =
      folderData && folderData.isNote === false && folderData.isChild;
    // v4：默认用主题的「文件夹淡紫」（--kb-folder-icon，原型 .row .ic.fd），用户给文件夹设过颜色则用它
    const folderColor =
      folderData && folderData.isNote === false && folderData.color
        ? folderData.color
        : "var(--kb-folder-icon, var(--kb-primary))";
    return (
      <span
        className="flex items-center gap-1.5 w-full"
        onClick={(e) => {
          e.stopPropagation();
          // 双击的第二次 click（detail===2）让 onDoubleClick 处理，跳过单击逻辑
          if (e.detail > 1) return;
          handleTitleClick(key);
        }}
        onDoubleClick={(e) => {
          e.stopPropagation();
          handleTitleDoubleClick(key);
        }}
        title={name}
        style={ctxStyle}
      >
        {emoji ? (
          <span style={{ fontSize: 14, flexShrink: 0, lineHeight: 1 }}>
            {emoji}
          </span>
        ) : isChildFolder ? (
          <span
            style={{
              position: "relative",
              flexShrink: 0,
              display: "inline-flex",
              alignItems: "center",
            }}
          >
            <FolderIcon size={15} strokeWidth={1.8} style={{ color: folderColor }} />
            {/* 子文件夹标记：描边图标中央一颗同色小点（原来是实心图标上的白点） */}
            <span
              aria-hidden
              style={{
                position: "absolute",
                left: "50%",
                top: "calc(50% + 1px)",
                width: 4,
                height: 4,
                borderRadius: "50%",
                background: folderColor,
                transform: "translate(-50%, -50%)",
                pointerEvents: "none",
              }}
            />
          </span>
        ) : (
          <FolderIcon size={15} strokeWidth={1.8} style={{ flexShrink: 0, color: folderColor }} />
        )}
        <span className="truncate flex-1 min-w-0">{display}</span>
        {folderData && folderData.isNote === false && folderData.encrypted && (
          <Lock size={12} style={{ flexShrink: 0, color: "var(--ant-color-warning, #faad14)" }} aria-label="加密文件夹" />
        )}
        <FolderCount node={node} />
      </span>
    );
  }

  // useMemo：避免无关 state（如 contextMenu / fileDragOver）变化时重算整棵树
  const treeData = useMemo(() => {
    const folderTree = foldersToTreeData(
      folders,
      creatingUnderKey,
      notesByFolder,
      tabTitleByNoteId,
      showOnlyFolders,
      folderTotals,
    );
    // 拖拽悬停过的空文件夹挂一个占位子节点（见 DROP_HINT_PREFIX）；
    // folderTree 是本次新建的对象，可以就地改
    if (dropHintFolderKey) {
      const target = findTreeNode(folderTree, dropHintFolderKey);
      if (target && !target.children?.length) {
        target.children = [
          { key: `${DROP_HINT_PREFIX}${dropHintFolderKey}`, title: "松手放入此文件夹", isLeaf: true },
        ];
      }
    }
    // showOnlyFolders 开启时不挂"未分类"——它本质只装笔记，留着是空壳，会让纯文件夹视图变脏。
    // 另外：已加载完且确实为空 → 也隐藏，让侧栏更清爽；只有"未加载"或"非空"才挂上去。
    const hideEmptyUncat = uncategorizedLoaded && uncategorizedNotes.length === 0;
    if (!showOnlyFolders && !hideEmptyUncat) {
      // 末尾追加"未分类"虚拟根节点：folder_id IS NULL 的笔记直接挂在这里。
      // 这样未分类笔记也能参与 antd Tree 的拖拽（拖到任意文件夹会触发 handleDrop
      // 跨 folder 移动逻辑），不需要单独写一套 HTML5 drag 系统。
      const uncatTotal = folderTotals.get(UNCATEGORIZED_KEY) ?? uncategorizedNotes.length;
      // 数量和其它文件夹一样放行尾（原来拼在名字里「未分类 9」）
      const uncatTitle = "未分类";
      const uncatChildren: EnrichedNode[] = uncategorizedNotes
        .map((n) => ({
          key: noteKey(n.id),
          title: tabTitleByNoteId.get(n.id) || n.title || "未命名",
          isLeaf: true,
          data: { isNote: true, note: n },
        }) as EnrichedNode)
        .concat(moreNode(UNCATEGORIZED_KEY, uncategorizedNotes.length, folderTotals.get(UNCATEGORIZED_KEY)));
      folderTree.push({
        key: UNCATEGORIZED_KEY,
        title: uncatTitle,
        isLeaf: false,
        children: uncatChildren.length ? uncatChildren : undefined,
        data: { isNote: false, isChild: false, color: null, count: uncatTotal },
      });
    }
    return folderTree;
  }, [folders, creatingUnderKey, notesByFolder, tabTitleByNoteId, uncategorizedNotes, uncategorizedLoaded, showOnlyFolders, folderTotals, dropHintFolderKey]);

  // 当前 treeData 里所有笔记 key 的「展示顺序」扁平列表，供 Shift 连选按顺序取区间。
  // 含折叠文件夹下未渲染的笔记也无妨：Shift 连选基于逻辑顺序，与是否展开无关。
  const flatNoteKeys = useMemo<string[]>(() => {
    const acc: string[] = [];
    const walk = (nodes: EnrichedNode[]) => {
      for (const node of nodes) {
        const k = String(node.key);
        if (isNoteKey(k)) acc.push(k);
        if (node.children && node.children.length > 0) {
          walk(node.children as EnrichedNode[]);
        }
      }
    };
    walk(treeData as EnrichedNode[]);
    return acc;
  }, [treeData]);

  // 「移动到…」弹窗的 TreeSelect 数据：直接用 folders 的嵌套结构转成 {value,title,children}，
  // 顶部插入"根目录（未分类）"项（哨兵 value）。
  const moveTreeSelectData = useMemo(() => {
    type MoveNode = { value: number; title: string; children?: MoveNode[] };
    const toNode = (f: Folder): MoveNode => ({
      value: f.id,
      title: f.name,
      children: f.children.length ? f.children.map(toNode) : undefined,
    });
    const data: MoveNode[] = [
      { value: ROOT_FOLDER_VALUE, title: "根目录（未分类）" },
      ...folders.map(toNode),
    ];
    return data;
  }, [folders]);

  // 文件夹「移动到…」的目标树：自己和自己的子孙置灰（后端也会拦，这里先不让选）
  const folderMoveTreeData = useMemo(() => {
    if (!folderMoveTarget) return [];
    type MoveNode = { value: number; title: string; disabled?: boolean; children?: MoveNode[] };
    const toNode = (f: Folder, banned: boolean): MoveNode => {
      const off = banned || f.id === folderMoveTarget.id;
      return {
        value: f.id,
        title: f.name,
        disabled: off,
        children: f.children.length ? f.children.map((c) => toNode(c, off)) : undefined,
      };
    };
    return [
      { value: ROOT_FOLDER_VALUE, title: "根目录" },
      ...folders.map((f) => toNode(f, false)),
    ] as MoveNode[];
  }, [folders, folderMoveTarget]);

  /** 打开「移动到…」弹窗，快照当前多选的笔记 id */
  function openMoveModal() {
    const ids = Array.from(selectedNoteKeys)
      .filter((k) => isNoteKey(k))
      .map((k) => noteIdFromKey(k))
      .filter((id) => Number.isFinite(id));
    if (ids.length === 0) return;
    setMoveModalIds(ids);
    setMoveTargetValue(null);
    setMoveModalOpen(true);
  }

  /** 打开「移动到…」弹窗，仅针对单篇笔记（单篇右键菜单用，复用同一弹窗 + submitMove） */
  function openMoveModalForNote(noteId: number) {
    if (!Number.isFinite(noteId)) return;
    setMoveModalIds([noteId]);
    setMoveTargetValue(null);
    setMoveModalOpen(true);
  }

  /** 提交「移动到…」：把快照的笔记批量移到所选文件夹 */
  async function submitMove() {
    if (moveTargetValue === null) {
      message.warning("请选择目标文件夹");
      return;
    }
    const target = moveTargetValue === ROOT_FOLDER_VALUE ? null : moveTargetValue;
    try {
      const moved = await noteApi.moveBatch(moveModalIds, target);
      setMoveModalOpen(false);
      clearMultiSelect();
      useAppStore.getState().bumpNotesRefresh();
      message.success(`已移动 ${moved} 篇笔记`);
    } catch (e) {
      message.error(String(e));
    }
  }

  /** 批量移到回收站（带二次确认） */
  function trashSelectedNotes() {
    const ids = Array.from(selectedNoteKeys)
      .filter((k) => isNoteKey(k))
      .map((k) => noteIdFromKey(k))
      .filter((id) => Number.isFinite(id));
    if (ids.length === 0) return;
    Modal.confirm({
      title: `移到回收站`,
      content: `确定把选中的 ${ids.length} 篇笔记移到回收站吗？`,
      okText: "移到回收站",
      okButtonProps: { danger: true },
      cancelText: "取消",
      onOk: async () => {
        try {
          const n = await noteApi.trashBatch(ids);
          ids.forEach((id) => useTabsStore.getState().closeTab(id));
          clearMultiSelect();
          useAppStore.getState().bumpNotesRefresh();
          notifyNotesTrashed(message, ids, `已移到回收站 ${n} 篇`);
        } catch (e) {
          message.error(String(e));
        }
      },
    });
  }

  // Q-004：节点超阈值时启用 antd Tree 的 virtual scroll，避免几千条笔记全量挂载导致拖拽 / 展开卡顿。
  // 只数"当前展开后会渲染"的节点：折叠的 children 不算（antd 内部也只渲染展开的）。
  const VIRTUAL_THRESHOLD = 200;
  const visibleNodeCount = useMemo(() => {
    function count(nodes: EnrichedNode[]): number {
      let n = 0;
      for (const node of nodes) {
        n += 1;
        const key = String(node.key);
        const isExpanded = expandedKeys.includes(key);
        if (isExpanded && node.children && node.children.length > 0) {
          n += count(node.children as EnrichedNode[]);
        }
      }
      return n;
    }
    return count(treeData as EnrichedNode[]);
  }, [treeData, expandedKeys]);
  const treeContainerRef = useRef<HTMLDivElement>(null);
  const [treeHeight, setTreeHeight] = useState(0);
  // 只在节点超阈值时才启用 virtual：少量节点下 virtual 模式自带的微滚动抖动反而是负优化。
  //
  // 🔴 带迟滞（>200 开、<120 才关），而且**开了就先粘住**。
  // 原来是裸阈值 `count > 200`：几百个文件夹的库里，展开/折叠任意一个都会让可见节点数
  // 在 200 上下横跳 → virtual 反复开关。而开关会换掉滚动容器（virtual 由 Tree 内部的
  // 虚拟列表滚，非 virtual 由外层 div 滚），换一次 scrollTop 就归零 —— 这就是用户报的
  // "点展开箭头随机跳回列表顶部"。中间那一帧还会全量渲染 200+ 节点，卡顿感也来自这里。
  const [virtualLatched, setVirtualLatched] = useState(false);
  useEffect(() => {
    if (!virtualLatched && visibleNodeCount > VIRTUAL_THRESHOLD) {
      setVirtualLatched(true);
    } else if (virtualLatched && visibleNodeCount < VIRTUAL_THRESHOLD * 0.6) {
      // 掉到阈值 60% 以下才关（比如用户真的删掉了大批文件夹），避免贴着阈值来回抖
      setVirtualLatched(false);
    }
  }, [visibleNodeCount, virtualLatched]);
  const enableVirtual = virtualLatched;
  // 测高度**不依赖 enableVirtual**：原来只在 virtual 开启后才注册 ResizeObserver，
  // 于是切到 virtual 的那一帧 treeHeight 还是 0 → Tree 拿不到 height（不虚拟、不内部滚动），
  // 而外层容器已经按 enableVirtual 变成 overflow-hidden → 内容被截断且没有滚动条，
  // 表现就是用户说的"卡住、滑块消失"。始终测量后，切换时高度已经就绪。
  useEffect(() => {
    const el = treeContainerRef.current;
    if (!el) return;
    // 初次测一下（ResizeObserver 首次回调一定在 layout 后，先用 clientHeight 兜底避免首帧白）
    setTreeHeight(el.clientHeight);
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        // contentRect.height 排除了 padding；与 Tree 实际可用区域一致
        setTreeHeight(entry.contentRect.height);
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [searchActive, folderExpanded]);
  // 容器样式必须和"Tree 到底有没有接管滚动"完全同步：只要还没测到高度，
  // 就保持外层可滚，绝不出现"外层不滚 + 内层也不滚"的死状态。
  const treeVirtualActive = enableVirtual && treeHeight > 0;

  return (
    <div
      className="flex flex-col h-full"
      style={{ overflow: "hidden" }}
      onContextMenu={(e) => e.preventDefault()}
    >
      {/* 视图标题栏（v4 原型 .ph：无底边线、标题 14/700，样式见 global.css .kb-ph） */}
      <div className="kb-ph">
        <span className="kb-ph-title" title="把 .md / .txt 文件拖到下方文件夹区域，可直接新建为笔记">
          笔记
        </span>
        <div style={{ flex: 1 }} />
        <Button
          type="text"
          size="small"
          icon={<FolderIcon size={14} />}
          onClick={() => setShowOnlyFolders(!showOnlyFolders)}
          style={{
            width: 24,
            height: 24,
            padding: 0,
            // 激活态用主题色高亮：图标 + 浅底色，与折叠按钮形成视觉区分
            color: showOnlyFolders ? token.colorPrimary : undefined,
            background: showOnlyFolders ? token.colorPrimaryBg : undefined,
          }}
          title={showOnlyFolders ? "显示全部（含笔记）" : "只显示文件夹"}
        />
        <Button
          type="text"
          size="small"
          icon={<ChevronsDownUp size={14} />}
          onClick={() => {
            // 折叠/展开全部文件夹（state 走 store，自动 persist）。
            // 注意：判定基于"文件夹本身"是否全部折叠——expandedKeys 里
            // 包含 UNCATEGORIZED_KEY（虚拟节点），如果一并算进去，用户
            // 展开过未分类后这个按钮就永远走折叠分支，无法展开。
            const store = useAppStore.getState();
            const collapsedSet = new Set(collapsedFolderKeys);
            const allFolded =
              allFolderKeys.length > 0 &&
              allFolderKeys.every((k) => collapsedSet.has(k));
            if (allFolded) {
              store.clearNotesCollapsedFolders();
            } else {
              store.setNotesAllFoldersCollapsed(allFolderKeys);
            }
          }}
          style={{ width: 24, height: 24, padding: 0 }}
          title="折叠/展开全部"
        />
        {/* 按层级展开：点主按钮是一键折叠/展开全部（习惯不变），这里补「只露出前 N 级目录」。
            层数按实际树深度生成，最多列到 8 级，免得菜单拉得过长。 */}
        <Dropdown
          trigger={["click"]}
          menu={{
            items: [
              {
                key: "expand-all",
                label: "全部展开",
                onClick: () => useAppStore.getState().clearNotesCollapsedFolders(),
              },
              {
                key: "collapse-all",
                label: "全部折叠",
                onClick: () =>
                  useAppStore.getState().setNotesAllFoldersCollapsed(allFolderKeys),
              },
              ...(folderMaxDepth >= 2
                ? [
                    { type: "divider" as const },
                    ...Array.from(
                      { length: Math.min(folderMaxDepth, 8) - 1 },
                      (_, i) => i + 2,
                    ).map((n) => ({
                      key: `level-${n}`,
                      label: `显示 ${n} 级目录`,
                      onClick: () =>
                        useAppStore
                          .getState()
                          .setNotesAllFoldersCollapsed(folderKeysFromDepth(folders, n)),
                    })),
                  ]
                : []),
            ],
          }}
        >
          <Button
            type="text"
            size="small"
            icon={<ChevronDown size={10} />}
            style={{ width: 14, height: 24, padding: 0 }}
            title="按层级展开 / 折叠"
          />
        </Dropdown>
      </div>

      {/* 新建笔记 + 打开 md */}
      <div
        style={{
          padding: "4px 10px 8px",
          display: "flex",
          gap: 6,
          flexShrink: 0,
        }}
      >
        <div style={{ flex: 1, display: "flex" }}>
          {/* 跟随树上的选中态：选中文件夹就建到它下面，与 OS 文件拖入（handleDropFiles
              里的 targetFolderId）同一口径。以前这里永远传 null，用户明明选着文件夹
              新建出来的笔记却掉到默认文件夹或未分类。 */}
          <NewNoteButton
            block
            folderId={newNoteTarget.folderId}
            useDefaults={newNoteTarget.useDefaults}
          />
        </div>
        {/* 打开 md + 临时文件：两者是同一件事的两端（打开外部 .md / 回头找它），
            合成一个组合按钮，不额外占用顶栏横向空间 */}
        <Space.Compact>
          <Button
            icon={<FolderOpen size={14} />}
            onClick={handleOpenMarkdown}
            title="打开本机 .md 文件"
          />
          <Dropdown
            trigger={["click"]}
            menu={{
              items: [
                {
                  key: "open",
                  label: "打开本机 .md 文件…",
                  icon: <FolderOpen size={14} />,
                  onClick: () => void handleOpenMarkdown(),
                },
                { type: "divider" },
                {
                  key: "scratch",
                  label: "临时文件…",
                  icon: <FileText size={14} />,
                  onClick: () => setScratchModalOpen(true),
                },
                // 全库级的导入导出：文件夹右键里只能针对单个文件夹，全库导出原来只藏在设置页
                { type: "divider" },
                {
                  key: "import-md-folder-root",
                  label: "导入 Markdown 文件夹…",
                  icon: <FolderOpen size={14} />,
                  onClick: () => void handleImportMdFolder(null),
                },
                {
                  key: "export-all",
                  label: "导出全部笔记…",
                  icon: <FolderOutput size={14} />,
                  onClick: () => setExportTarget({ id: null, name: "全部笔记" }),
                },
              ],
            }}
          >
            <Button icon={<ChevronDown size={12} />} title="更多" />
          </Dropdown>
        </Space.Compact>
      </div>

      {/* 面板内搜索框：输入走后端全文搜索，结果替换下方文件夹树 */}
      <div style={{ padding: "0 10px 6px", flexShrink: 0 }}>
        <Input
          className="kb-panel-search"
          allowClear
          prefix={<Search size={13} style={{ color: token.colorTextTertiary }} />}
          placeholder="搜索笔记…"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") setSearchQuery("");
          }}
        />
      </div>

      {/* 文件夹小节 —— 兼任 OS 文件拖入区（.md/.txt → 新建笔记）
          本层固定 overflow-hidden + flex-col、自己不滚：文件夹卡片内部滚动，标签卡片钉在下方，
          文件夹多了也不会把标签挤出视野（Q-004 虚拟滚动时 Tree 同样在卡片里自己接管滚动） */}
      <div
        className="flex-1 overflow-hidden flex flex-col"
        style={{
          minHeight: 0,
          paddingTop: 4,
          paddingBottom: 10,
          outline: fileDragOver
            ? `2px dashed ${token.colorPrimary}`
            : "none",
          outlineOffset: -2,
          transition: "outline 0.15s",
        }}
        onDragOverCapture={(e) => {
          // 捕获阶段：rc-tree 的 TreeNode 在冒泡阶段 stopPropagation，且落点被拒时不回调
          if (!treeDraggingRef.current) return;
          const row = (e.target as HTMLElement).closest?.(".ant-tree-treenode");
          const k = row?.querySelector("[data-tree-key]")?.getAttribute("data-tree-key");
          if (k) springLoadHover(k);
        }}
        onDragOver={(e) => {
          if (!hasOsFiles(e.dataTransfer)) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "copy";
          if (!fileDragOver) setFileDragOver(true);
        }}
        onDragLeave={(e) => {
          // 仅当离开到本容器外时清理，避免在子元素间移动时闪烁
          if (e.currentTarget.contains(e.relatedTarget as Node)) return;
          setFileDragOver(false);
        }}
        onDrop={(e) => {
          setFileDragOver(false);
          if (!hasOsFiles(e.dataTransfer)) return;
          e.preventDefault();
          e.stopPropagation();

          // 同步检查 —— DataTransfer 在 await 之后就失效，必须在这里拿到 items
          // 文件夹拖入直接进「导入 Markdown 文件夹」流程（扫描 → 预览 → 按目录层级重建）。
          // items 的 FileSystemDirectoryEntry 只给相对 fullPath；对应 File 上若挂了系统路径
          // 就直接用，拿不到就弹出选择框让用户再点一次，不再只丢一句提示让人自己去找菜单
          const dirName = Array.from(e.dataTransfer.items ?? [])
            .map((it) => (it.kind === "file" ? it.webkitGetAsEntry?.() : null))
            .find((entry) => entry?.isDirectory)?.name;
          if (dirName !== undefined) {
            const dirPath = (
              Array.from(e.dataTransfer.files).find((f) => f.name === dirName) as
                | (File & { path?: string })
                | undefined
            )?.path;
            if (!dirPath) {
              message.info("请在弹出的窗口里选中刚才拖入的文件夹");
            }
            void handleImportMdFolder(newNoteTarget.folderId, dirPath || undefined);
            return;
          }

          const files = Array.from(e.dataTransfer.files);
          if (files.length === 0) return;
          void handleOsFilesDropped(files);
        }}
      >
        {/* 搜索激活：用扁平结果列表替换文件夹树 */}
        {searchActive && (
          <div className="flex-1 min-h-0 overflow-auto" style={{ padding: "8px 8px 12px" }}>
            {searching && searchResults.length === 0 ? (
              <div
                className="text-center py-6"
                style={{ color: token.colorTextQuaternary, fontSize: 12 }}
              >
                搜索中…
              </div>
            ) : searchResults.length === 0 ? (
              <div
                className="text-center py-6"
                style={{ color: token.colorTextQuaternary, fontSize: 12 }}
              >
                未找到匹配的笔记
              </div>
            ) : (
              searchResults.map((r) => {
                // 搜索结果点开后列表保留，标出当前打开的那篇，来回切换时不看串
                const restBg = r.id === noteIdFromUrl ? `${token.colorPrimary}1f` : "transparent";
                return (
                <div
                  key={r.id}
                  onClick={() => openSearchResult(r.id)}
                  className="cursor-pointer"
                  style={{
                    padding: "6px 10px",
                    borderRadius: 6,
                    marginBottom: 2,
                    background: restBg,
                    transition: "background .15s",
                  }}
                  onMouseEnter={(e) => {
                    if (r.id !== noteIdFromUrl) e.currentTarget.style.background = `${token.colorPrimary}10`;
                  }}
                  onMouseLeave={(e) => {
                    e.currentTarget.style.background = restBg;
                  }}
                >
                  <div
                    className="flex items-center gap-1.5 truncate"
                    style={{ fontSize: 13, color: token.colorText }}
                  >
                    {r.note_type === "whiteboard" ? (
                      <PenTool size={13} style={{ color: token.colorPrimary, flexShrink: 0 }} />
                    ) : (
                      <FileText size={13} style={{ color: token.colorTextTertiary, flexShrink: 0 }} />
                    )}
                    <span className="truncate">{highlightText(r.title || "未命名", searchQuery)}</span>
                  </div>
                  {r.snippet && (
                    <div
                      className="truncate"
                      style={{
                        fontSize: 11,
                        color: token.colorTextTertiary,
                        paddingLeft: 19,
                        marginTop: 1,
                      }}
                    >
                      {highlightSnippet(r.snippet, searchQuery)}
                    </div>
                  )}
                </div>
                );
              })
            )}
          </div>
        )}

        {!searchActive && (
          <div
            className="kb-panel-sec cursor-pointer select-none shrink-0"
            onClick={() => setFolderExpanded(!folderExpanded)}
          >
            <span className="flex items-center gap-1">
              {folderExpanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              文件夹
            </span>
            <span className="flex items-center gap-0.5">
              {/* 一级文件夹排序；子文件夹在右键菜单「排序子文件夹…」 */}
              <span onClick={(e) => e.stopPropagation()}>
                <Dropdown
                  trigger={["click"]}
                  disabled={folders.length < 2}
                  menu={{
                    items: FOLDER_SORT_OPTIONS.map((o) => ({ key: o.mode, label: o.label })),
                    onClick: ({ key }) => void sortFolderChildren(null, key as FolderSortMode),
                  }}
                >
                  <Button
                    type="text"
                    size="small"
                    title="排序文件夹"
                    icon={<ArrowDownAZ size={14} />}
                    style={{ width: 24, height: 24, padding: 0 }}
                  />
                </Dropdown>
              </span>
              <Button
                type="text"
                size="small"
                title="清理空文件夹"
                icon={<BrushCleaning size={14} />}
                onClick={(e) => {
                  e.stopPropagation();
                  void handleCleanupEmptyFolders();
                }}
                style={{ width: 24, height: 24, padding: 0 }}
              />
              <Button
                type="text"
                size="small"
                title="新建文件夹"
                icon={<FolderPlus size={14} />}
                onClick={(e) => {
                  e.stopPropagation();
                  setCreatingRoot(true);
                }}
                style={{ width: 24, height: 24, padding: 0 }}
              />
            </span>
          </div>
        )}

        {!searchActive && folderExpanded && (
          <div
            ref={treeContainerRef}
            // Q-004：virtual 模式下让本层 flex-1 + 自己 overflow-hidden，Tree 才能拿到稳定可测的高度（外层不滚 → 内层撑满）
            // 文件夹树包成一张卡片，与下方标签卡片分区（用户反馈：左栏希望有区域分割）
            // 非虚拟：高度随内容（flex 0 1 auto），放不下时收缩并内部滚动，标签卡片紧跟其下；
            // 虚拟：flex-1 撑满剩余空间，Tree 拿测得的高度自己滚
            className={`kb-panel-card min-h-0 ${treeVirtualActive ? "flex-1 overflow-hidden" : "overflow-auto"}`}
            // 预留滚动条空间：展开未分类后出现滚动条时，行宽不会突然收缩
            style={{ scrollbarGutter: "stable" }}
            tabIndex={0}
            onKeyDown={handleTreeKeyDown}
          >
            {creatingRoot && (
              <Input
                size="small"
                placeholder="文件夹名称"
                value={newRootName}
                onChange={(e) => setNewRootName(e.target.value)}
                onPressEnter={submitCreateRoot}
                onKeyDown={(e) => {
                  e.stopPropagation(); // 不让外层树容器的快捷键（F2 / Esc）响应输入框里的按键
                  if (e.key === "Escape") {
                    cancelEditRef.current = true;
                    setCreatingRoot(false);
                    setNewRootName("");
                  }
                }}
                onBlur={submitCreateRoot}
                autoFocus
                allowClear
                style={{ marginBottom: 4 }}
                suffix={
                  <MicButton
                    size="small"
                    stripTrailingPunctuation
                    onTranscribed={(text) =>
                      setNewRootName((prev) => (prev ? `${prev} ${text}` : text))
                    }
                  />
                }
              />
            )}
            {initialLoading && treeData.length === 0 ? (
              <div style={{ padding: "4px 8px" }}>
                <Skeleton
                  active
                  paragraph={{ rows: 4, width: ["80%", "60%", "70%", "50%"] }}
                  title={false}
                />
              </div>
            ) : treeData.length > 0 ? (
              <Tree
                className={`sidebar-folder-tree${treeGuideLines ? " kb-tree-guides" : ""}`}
                treeData={treeData}
                blockNode
                // Q-004：节点 > 阈值 + 容器已测得高度 → 启用 antd Tree 的 virtual scroll（默认 itemHeight=28）
                {...(treeVirtualActive
                  ? { virtual: true, height: treeHeight }
                  : {})}
                draggable={{
                  icon: false,
                  // 编辑态（重命名/新建子文件夹）的节点禁拖：在 input 里拖选文本
                  // 时不应触发 antd Tree 的 HTML5 drag，否则光标改不动反而把节点拖走
                  nodeDraggable: (node) => {
                    const k = String(node.key);
                    if (editingKey === k) return false;
                    if (creatingUnderKey && k.startsWith(NEW_NODE_PREFIX)) return false;
                    if (isMoreKey(k)) return false;
                    return true;
                  },
                }}
                onDragStart={({ event, node }) => {
                  treeDraggingRef.current = true;
                  // 笔记叶子拖出树外（如拖进编辑器正文）时，写入自定义 mime 负载，
                  // 供 TiptapEditor 的 drop 处理识别 → 在落点插入 [[标题|ID]] wiki 链接。
                  // 仅对笔记生效；文件夹拖拽仍是 Tree 内部移动（handleDrop），二者互不干扰。
                  // antd Tree 内部重排靠 React state（dragNode）跟踪，不读 dataTransfer，
                  // 故此处写入不影响树内拖动。
                  const key = String(node.key);
                  if (!isNoteKey(key)) return;
                  const id = noteIdFromKey(key);
                  const note = findNoteById(id);
                  const title = note?.title || "未命名";
                  try {
                    event.dataTransfer.setData(
                      "application/x-kb-note",
                      JSON.stringify({ id, title }),
                    );
                    // 纯文本兜底：拖到外部 input / 其他可编辑区时退化为 [[标题]]
                    event.dataTransfer.setData("text/plain", `[[${title}]]`);
                    event.dataTransfer.effectAllowed = "copyLink";
                  } catch {
                    // 个别环境 dataTransfer 只读，安静失败，不影响树内拖动
                  }
                }}
                allowDrop={allowTreeDrop}
                onDrop={handleDrop}
                onDragEnd={endTreeDrag}
                // 悬停展开不挂 onDragEnter：rc-tree 在落点被 allowDrop 拒绝时不回调 onDragEnter /
                // onDragOver，而「未展开文件夹不接受放进里面」恰恰会让悬停折叠文件夹时被拒，
                // 计时就永远不启动。改由外层容器的 onDragOverCapture 驱动（springLoadHover）。
                titleRender={(node) => (
                  // display:contents 不参与布局，只给容器级 dragover 一个找到节点 key 的锚点
                  <span data-tree-key={String(node.key)} style={{ display: "contents" }}>
                    {renderTitle(node)}
                  </span>
                )}
                selectedKeys={
                  isUncategorizedActive
                    ? [UNCATEGORIZED_KEY]
                    : selectedKey
                      ? [selectedKey]
                      : []
                }
                expandedKeys={expandedKeys}
                onExpand={handleExpand}
                switcherIcon={({ expanded }) =>
                  expanded ? (
                    <ChevronDown size={11} strokeWidth={2.2} />
                  ) : (
                    <ChevronRight size={11} strokeWidth={2.2} />
                  )
                }
                onRightClick={({ event, node }) => {
                  event.preventDefault();
                  event.stopPropagation();
                  const key = String(node.key);
                  if (key.startsWith(NEW_NODE_PREFIX) || isMoreKey(key)) return;
                  // 笔记叶节点：用 note.title 作为 name 传给菜单
                  let name: string | null;
                  if (isNoteKey(key)) {
                    const note = findNoteById(noteIdFromKey(key));
                    if (!note) return;
                    name = note.title;
                  } else {
                    name = findFolderName(folders, Number(key));
                    if (name === null) return;
                  }
                  const me = event as unknown as React.MouseEvent;
                  // 菜单贴着侧栏右缘外侧弹出：侧栏窄、菜单比它宽，从鼠标处弹会盖住文件夹树，
                  // 靠下的行菜单上移后连被点的那行也盖住（2026-11-05 用户指出）。纵向仍跟鼠标，
                  // 超出窗口时由 ContextMenuOverlay 自动上移
                  const treeRight = (me.target as HTMLElement)
                    .closest(".sidebar-folder-tree")
                    ?.getBoundingClientRect().right;
                  setContextMenu({
                    key,
                    name,
                    x: treeRight != null ? Math.max(me.clientX, treeRight + 6) : me.clientX,
                    y: me.clientY,
                    ts: Date.now(),
                  });
                }}
                style={{ background: "transparent" }}
              />
            ) : (
              !creatingRoot && (
                <div
                  className="text-center py-3"
                  style={{ color: token.colorTextQuaternary, fontSize: 12 }}
                >
                  暂无文件夹
                  <br />
                  <span
                    className="cursor-pointer"
                    style={{ color: token.colorPrimary, fontSize: 11 }}
                    onClick={() => setCreatingRoot(true)}
                  >
                    + 新建文件夹
                  </span>
                </div>
              )
            )}
          </div>
        )}

        {!searchActive && (
          // 原来底部常驻一个「拖入 .md / .txt」虚线框；分区后它成了第三块不协调的框，去掉。
          // 拖文件进来时整个区域仍有虚线高亮（fileDragOver），面板标题的悬停提示里也写明了
          <div className="shrink-0">
            <NotesTagPills />
          </div>
        )}
      </div>

      {/* 右键菜单（幻影锚点） */}
      {contextMenu && (
        <ContextMenuOverlay
          // 菜单固定贴侧栏右缘、纵向又常被压到同一处：连续右键两个文件夹时新旧菜单一模一样，
          // 看着像没反应。每次右键按 ts 重新挂载 → 弹出动画重播；顶部再写明菜单针对的对象
          key={contextMenu.ts}
          open
          x={contextMenu.x}
          y={contextMenu.y}
          items={[
            {
              type: "custom",
              key: "ctx-target",
              render: () => (
                <div className="kb-ctx-target" title={contextMenu.name}>
                  {isNoteKey(contextMenu.key) ? <FileText size={13} /> : <FolderIcon size={13} />}
                  <span>{contextMenu.name}</span>
                </div>
              ),
            },
            { type: "divider" },
            ...buildMenuItems(contextMenu.key, contextMenu.name),
          ]}
          onClose={() => setContextMenu(null)}
        />
      )}

      {/* 扫描文件夹 → 预览 → 导入 */}
      {importPreview && (
        <ImportPreviewModal
          open
          files={importPreview.files}
          rootPath={importPreview.rootPath}
          onCancel={() => setImportPreview(null)}
          onConfirm={async ({ policy, preserveRoot, dailyMode }) => {
            const { files, rootPath, folderId } = importPreview;
            setImportPreview(null);
            const paths = files.map((f) => f.path);
            const job = await beginTrackedImportJob(
              "Markdown / 文本",
              paths.length,
              "import:progress",
            );
            try {
              const result = await importApi.importSelected(
                paths,
                folderId,
                rootPath,
                preserveRoot,
                policy,
                dailyMode,
              );
              job.finish(result.imported, result.errors.length);
              const parts: string[] = [];
              if (result.imported > 0) parts.push(`导入 ${result.imported} 篇`);
              if (result.duplicated > 0) parts.push(`副本 ${result.duplicated} 篇`);
              if (result.skipped > 0) parts.push(`跳过 ${result.skipped} 篇`);
              if (result.tags_attached && result.tags_attached > 0) {
                parts.push(`关联标签 ${result.tags_attached} 条`);
              }
              if (result.attachments_copied && result.attachments_copied > 0) {
                parts.push(`复制图片 ${result.attachments_copied} 张`);
              }
              if (result.daily_marked && result.daily_marked > 0) {
                parts.push(`日记 ${result.daily_marked} 天`);
              }
              if (parts.length > 0) message.success(parts.join("，"));
              // 同一天多篇时只认领了第一篇，提示用户可以去合并
              if (result.daily_extra_notes && result.daily_extra_notes > 0) {
                message.info(
                  `有 ${result.daily_extra_notes} 篇与已有日记同一天，仍是普通笔记；` +
                    `可在日记页用「整理历史日记」合并进当天`,
                  6,
                );
              }
              const missCount = result.attachments_missing?.length ?? 0;
              if (missCount > 0) {
                message.warning(
                  `${missCount} 张图片在 vault 里找不到，已保留原引用`,
                );
                console.warn(
                  "[import] 缺失图片清单:",
                  result.attachments_missing,
                );
              }
              if (result.errors.length > 0) {
                message.warning(
                  `${result.errors.length} 个文件失败，详见控制台`,
                );
                console.warn("[import] 失败明细:", result.errors);
              }
              useAppStore.getState().bumpNotesRefresh();
              useAppStore.getState().bumpFoldersRefresh();
            } catch (e) {
              job.cancel();
              message.error(`导入失败: ${e}`);
            }
          }}
        />
      )}

      {/* 右键"导出此文件夹…" */}
      <ExportFolderModal target={exportTarget} onClose={() => setExportTarget(null)} />
      {folderEnc.modal}

      {/* 右键"从模板新建…" */}
      <TemplatePickerModal
        open={templatePickerFolder !== null}
        folderId={templatePickerFolder}
        onClose={() => setTemplatePickerFolder(null)}
      />

      {/* 右键"另存为模板…" */}
      <SaveAsTemplateModal
        noteId={saveTplTarget?.id ?? null}
        defaultName={saveTplTarget?.name}
        onClose={() => setSaveTplTarget(null)}
      />

      {/* 右键"与另一篇笔记对比…" */}
      <NoteComparePicker
        firstNoteId={compareFirstNoteId}
        onClose={() => setCompareFirstNoteId(null)}
      />

      {/* 多选批量"移动到…"：TreeSelect 选目标文件夹 */}
      <Modal
        title={`移动 ${moveModalIds.length} 篇笔记到…`}
        open={moveModalOpen}
        onOk={() => void submitMove()}
        onCancel={() => setMoveModalOpen(false)}
        okText="移动"
        cancelText="取消"
        okButtonProps={{ disabled: moveTargetValue === null }}
        destroyOnClose
      >
        <TreeSelect
          style={{ width: "100%" }}
          value={moveTargetValue ?? undefined}
          onChange={(v) => setMoveTargetValue(v as number)}
          treeData={moveTreeSelectData}
          placeholder="选择目标文件夹"
          treeDefaultExpandAll
          showSearch
          treeNodeFilterProp="title"
          popupMatchSelectWidth={false}
        />
      </Modal>

      {/* 文件夹右键「移动到…」：用户反馈只知道拖，没找到入口 */}
      <Modal
        title={`移动文件夹「${folderMoveTarget?.name ?? ""}」到…`}
        open={folderMoveTarget !== null}
        onOk={() => void submitFolderMove()}
        onCancel={() => setFolderMoveTarget(null)}
        okText="移动"
        cancelText="取消"
        okButtonProps={{ disabled: moveTargetValue === null }}
        destroyOnClose
      >
        <TreeSelect
          style={{ width: "100%" }}
          value={moveTargetValue ?? undefined}
          onChange={(v) => setMoveTargetValue(v as number)}
          treeData={folderMoveTreeData}
          placeholder="选择目标位置"
          treeDefaultExpandAll
          showSearch
          treeNodeFilterProp="title"
          popupMatchSelectWidth={false}
        />
      </Modal>

      {/* 文件夹右键「排序子文件夹…」：一次性按规则排，结果写回顺序，之后仍可拖 */}
      <Modal
        title={`排序「${folderSortTarget?.name ?? ""}」的子文件夹`}
        open={folderSortTarget !== null}
        onCancel={() => setFolderSortTarget(null)}
        footer={null}
        width={320}
        destroyOnClose
      >
        <div className="flex flex-col gap-2">
          {FOLDER_SORT_OPTIONS.map((o) => (
            <Button
              key={o.mode}
              block
              onClick={() => {
                const target = folderSortTarget;
                setFolderSortTarget(null);
                if (target) void sortFolderChildren(target.id, o.mode);
              }}
            >
              {o.label}
            </Button>
          ))}
        </div>
      </Modal>

      {/* 「临时文件」列表：以临时方式打开的外部 .md（不进笔记树） */}
      <ScratchFilesModal
        open={scratchModalOpen}
        onClose={() => setScratchModalOpen(false)}
      />
    </div>
  );
}
