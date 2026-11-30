import { useState, useEffect, useMemo, useCallback, useRef, startTransition, type ReactNode } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import {
  Table,
  Button,
  Input,
  Space,
  Typography,
  message,
  Modal,
  Popconfirm,
  Tooltip,
  Card,
  Row,
  Col,
  Segmented,
  Tag,
  Timeline,
  Popover,
  Tree,
  Divider,
  Pagination,
  Dropdown,
  Checkbox,
  theme as antdTheme,
} from "antd";
import {
  Search,
  Trash2,
  Archive,
  Edit3,
  Share,
  LayoutList,
  LayoutGrid,
  Clock,
  Pin,
  PinOff,
  Calendar,
  Folder as FolderIcon,
  CornerUpLeft,
  Filter as FilterIcon,
  Bot,
  ChevronDown,
  ExternalLink,
  Copy,
  ClipboardCopy,
  GitCompare,
  Hash,
  Columns3,
  Plus,
  PenTool,
  FileText,
  ArrowDownUp,
} from "lucide-react";
import { useVirtualizer } from "@tanstack/react-virtual";
import type { ColumnsType } from "antd/es/table";
import { open as openDialog, save } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { noteApi, exportApi, folderApi, tagApi, trashApi, vaultApi } from "@/lib/api";
import { MicButton } from "@/components/MicButton";
import { useContextMenu } from "@/hooks/useContextMenu";
import {
  ContextMenuOverlay,
  type ContextMenuEntry,
} from "@/components/ui/ContextMenuOverlay";
import {
  DndContext,
  closestCenter,
  PointerSensor,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core";
import {
  SortableContext,
  verticalListSortingStrategy,
  useSortable,
  arrayMove,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { useTabsStore } from "@/store/tabs";
import { useAppStore } from "@/store";
import { LIST_DENSITY_OPTIONS, LIST_PAGE_SIZE_OPTIONS, type ListDensity } from "@/lib/listDensity";
import { contentToPreview, relativeTime, extractFirstImageSrc } from "@/lib/utils";
import { resolveAssetSrc, parseKbAsset, isEncryptedAsset } from "@/lib/assetUrl";
import { EmptyState } from "@/components/ui/EmptyState";
import { NewNoteButton } from "@/components/NewNoteButton";
import { createBlankAndOpen } from "@/lib/noteCreator";
import { targetFromFolderParam } from "@/lib/newNoteTarget";
import { startAiChatWithNotes } from "@/lib/aiAttach";
import { NoteComparePicker } from "@/components/editor/NoteComparePicker";
import { ResizableTitle } from "@/components/notes/ResizableTitle";
import { matchTagByName } from "@/lib/tagQuickCreate";
import {
  DEFAULT_NOTES_COLUMN_WIDTHS,
  NOTES_COLUMN_KEYS,
  NOTES_COLUMN_LABELS,
  type NotesColumnKey,
} from "@/lib/notesListColumns";
// AntD 已有 Tag 组件同名，这里给类型起个别名避免冲突
import type { Note, NoteTagBrief, PageResult, Folder, Tag as NoteTag } from "@/types";
import { notifyNotesTrashed } from "@/lib/undoDelete";

const { Title, Text, Paragraph } = Typography;

type ViewMode = "list" | "card" | "timeline";

/** localStorage：选中文件夹时列表是否连子文件夹的笔记一起列（"all" 默认 = 老行为 / "direct" 仅本级） */
const FOLDER_SCOPE_KEY = "kb.notes.folderScope";
type FolderScope = "all" | "direct";

function readFolderScope(): FolderScope {
  try {
    return localStorage.getItem(FOLDER_SCOPE_KEY) === "direct" ? "direct" : "all";
  } catch {
    return "all";
  }
}

/** 在文件夹树里按 id 找节点 */
function findFolderById(list: Folder[], id: number): Folder | null {
  for (const f of list) {
    if (f.id === id) return f;
    if (f.children?.length) {
      const found = findFolderById(f.children, id);
      if (found) return found;
    }
  }
  return null;
}

/**
 * 从笔记正文取第一张图片并解析成可直接喂 `<img>` 的 URL（卡片缩略图用）。
 * - `kb-asset://` 明文图 → resolveAssetSrc 拼 asset 协议 URL
 * - `.enc` 加密图 → 返回 null（需异步解密取 Blob，卡片缩略图不值得，跳过只显文字）
 * - 外链 http/https/data/blob（含旧式 convertFileSrc 绝对 URL）→ 原样返回
 * 其他（相对路径等）→ null
 */
function resolveThumbUrl(content: string, dataDir: string | null): string | null {
  const src = extractFirstImageSrc(content);
  if (!src) return null;
  const rel = parseKbAsset(src);
  if (rel) {
    if (isEncryptedAsset(rel)) return null;
    return resolveAssetSrc(src, dataDir);
  }
  return /^(https?:|data:|blob:)/i.test(src) ? src : null;
}

/**
 * 卡片右侧缩略图。加载失败（图片被删 / data_dir 迁移导致旧绝对 URL 失效）时自行隐藏，
 * 让文字列撑满，绝不在卡片里露出裂图占位符。点击事件不拦截，冒泡到 Card 打开笔记。
 */
function NoteCardThumb({ src }: { src: string }) {
  const [ok, setOk] = useState(true);
  if (!ok) return null;
  return (
    <img
      src={src}
      alt=""
      loading="lazy"
      onError={() => setOk(false)}
      style={{
        width: 72,
        height: 72,
        flexShrink: 0,
        objectFit: "cover",
        borderRadius: 8,
        alignSelf: "flex-start",
      }}
    />
  );
}

/**
 * 自定义排序模式下用的 antd Table 行：把每个 <tr> 包成 @dnd-kit/sortable 节点。
 * 通过 antd Table `components.body.row` 注入。activationConstraint 由父级 PointerSensor
 * 控制，避免 click 误触发拖拽（保证 checkbox / 行 click 仍能正常用）。
 */
function SortableTableRow(
  props: React.HTMLAttributes<HTMLTableRowElement> & {
    "data-row-key"?: string | number;
  },
) {
  const id = String(props["data-row-key"] ?? "");
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } =
    useSortable({ id });
  const style: React.CSSProperties = {
    ...props.style,
    transform: CSS.Transform.toString(transform),
    transition,
    cursor: "grab",
    // 行内禁止鼠标拖选文本：列表是可拖排的，文本选择会和拖拽手势冲突，观感也乱
    userSelect: "none",
    WebkitUserSelect: "none",
    ...(isDragging
      ? { position: "relative" as const, zIndex: 999, opacity: 0.7 }
      : {}),
  };
  return (
    <tr {...props} ref={setNodeRef} style={style} {...attributes} {...listeners} />
  );
}

/** 将笔记按日期分组 */
function groupByDate(notes: Note[]): Map<string, Note[]> {
  const map = new Map<string, Note[]>();
  for (const note of notes) {
    const date = note.updated_at.slice(0, 10);
    if (!map.has(date)) map.set(date, []);
    map.get(date)!.push(note);
  }
  return map;
}

/** 格式化日期标签 */
function formatDateLabel(dateStr: string): string {
  const today = new Date().toISOString().slice(0, 10);
  const yesterday = new Date(Date.now() - 86400000).toISOString().slice(0, 10);
  if (dateStr === today) return "今天";
  if (dateStr === yesterday) return "昨天";
  return dateStr;
}

/** 笔记标签装饰（React.memo 避免重渲染） */
const NoteDecorators = ({ note, warningColor }: { note: Note; warningColor: string }) => (
  <span className="inline-flex items-center gap-1 ml-1">
    {note.is_pinned && <Pin size={11} style={{ color: warningColor }} />}
    {note.is_daily && (
      <Tag color="blue" style={{ fontSize: 10, lineHeight: "14px", padding: "0 3px", margin: 0 }}>
        日记
      </Tag>
    )}
    {/* 白板点开进的是画布而非编辑器，列表里必须能一眼分辨。
        放在 NoteDecorators 里而不是逐个列表改：表格视图、两种卡片视图共用它。 */}
    {note.note_type === "whiteboard" && (
      <Tag
        color="purple"
        style={{ fontSize: 10, lineHeight: "14px", padding: "0 3px", margin: 0 }}
      >
        白板
      </Tag>
    )}
  </span>
);

/** 把 Folder[] 映射为 antd Tree 的节点结构（key = folder id） */
type FolderTreeNode = {
  key: number;
  title: ReactNode;
  children?: FolderTreeNode[];
};
function foldersToAntTree(folders: Folder[]): FolderTreeNode[] {
  return folders.map((f) => ({
    key: f.id,
    title: (
      // 长名单行省略、悬停看全名；图标 flex:none，否则折行时会被挤成一个小点
      <span className="kb-pick-title" title={f.name}>
        <FolderIcon size={13} />
        <span>{f.name}</span>
      </span>
    ),
    children: f.children?.length ? foldersToAntTree(f.children) : undefined,
  }));
}
function collectAllFolderKeys(nodes: FolderTreeNode[]): number[] {
  const out: number[] = [];
  for (const n of nodes) {
    out.push(n.key);
    if (n.children?.length) out.push(...collectAllFolderKeys(n.children));
  }
  return out;
}

/** 批量移动按钮：Popover 里用 Tree 选目标文件夹（含"移到根目录"快捷项）
 *  onMove 由父组件提供：负责调后端 + 清 selection + 刷新列表 */
function BatchMoveButton({
  folders,
  open,
  onOpenChange,
  onMove,
}: {
  folders: Folder[];
  open: boolean;
  onOpenChange: (v: boolean) => void;
  onMove: (folderId: number | null) => void | Promise<void>;
}) {
  const treeData = useMemo(() => foldersToAntTree(folders), [folders]);
  const [expandedKeys, setExpandedKeys] = useState<React.Key[]>([]);
  useEffect(() => {
    if (open) setExpandedKeys(collectAllFolderKeys(treeData));
  }, [open, treeData]);

  return (
    <Popover
      trigger="click"
      open={open}
      onOpenChange={onOpenChange}
      placement="bottomLeft"
      destroyOnHidden
      content={
        <div style={{ width: 260 }}>
          <div
            style={{
              maxHeight: 280,
              overflowY: "auto",
              margin: "0 -4px",
              padding: "0 4px",
            }}
          >
            {treeData.length === 0 ? (
              <div
                style={{
                  textAlign: "center",
                  padding: "16px 8px",
                  fontSize: 12,
                  opacity: 0.6,
                }}
              >
                还没有文件夹
              </div>
            ) : (
              <Tree
                blockNode
                className="kb-pick-tree"
                treeData={treeData}
                expandedKeys={expandedKeys}
                onExpand={(keys) => setExpandedKeys(keys)}
                onSelect={(keys) => {
                  if (keys.length > 0) {
                    void onMove(keys[0] as number);
                  }
                }}
              />
            )}
          </div>
          <Divider style={{ margin: "8px 0" }} />
          <Button
            size="small"
            type="text"
            block
            icon={<CornerUpLeft size={13} />}
            onClick={() => void onMove(null)}
            style={{ textAlign: "left", justifyContent: "flex-start" }}
          >
            移到根目录
          </Button>
        </div>
      }
    >
      <Button size="small" type="primary">
        移动到…
      </Button>
    </Popover>
  );
}

/** 批量打标签按钮：Popover 里多选标签，确认后追加到所有选中笔记（不清除原有）
 *  onDone 由父组件注入：调 API + 清 selection + 刷新 */
function BatchTagButton({
  noteIds,
  onDone,
}: {
  noteIds: number[];
  onDone: (tagIds: number[]) => void | Promise<void>;
}) {
  const [open, setOpen] = useState(false);
  const [allTags, setAllTags] = useState<NoteTag[]>([]);
  const [picked, setPicked] = useState<number[]>([]);
  const [filter, setFilter] = useState("");

  // 每次打开时拉一次最新标签，并重置选择
  useEffect(() => {
    if (!open) return;
    setPicked([]);
    setFilter("");
    tagApi
      .list()
      .then(setAllTags)
      .catch((e) => message.error(`加载标签失败: ${e}`));
  }, [open]);

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return allTags;
    return allTags.filter((t) => t.name.toLowerCase().includes(q));
  }, [allTags, filter]);

  function toggle(id: number) {
    setPicked((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );
  }

  // 输入框里的名字：库里已有同名 → 选中它；没有 → 可直接新建（免得跳去标签页）
  const match = useMemo(() => matchTagByName(allTags, filter), [allTags, filter]);

  async function createAndPick() {
    if (!match.canCreate) return;
    try {
      const tag = await tagApi.create(match.name);
      setAllTags((prev) => [...prev, tag]);
      setPicked((prev) => [...prev, tag.id]);
      setFilter("");
      // 通知标签页 / 编辑器等其他消费者刷新标签列表
      useAppStore.getState().bumpTagsRefresh();
    } catch (e) {
      message.error(String(e));
    }
  }

  function handleEnter() {
    if (match.canCreate) {
      void createAndPick();
    } else if (match.exact) {
      const id = match.exact.id;
      setPicked((prev) => (prev.includes(id) ? prev : [...prev, id]));
      setFilter("");
    }
  }

  async function confirm() {
    if (picked.length === 0) {
      message.info("请选择要添加的标签");
      return;
    }
    await onDone(picked);
    setOpen(false);
  }

  return (
    <Popover
      trigger="click"
      open={open}
      onOpenChange={setOpen}
      placement="bottomLeft"
      destroyOnHidden
      content={
        <div style={{ width: 260 }}>
          <Input
            size="small"
            placeholder="筛选标签，没有就输入新名字回车新建"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            onPressEnter={handleEnter}
            allowClear
            style={{ marginBottom: 6 }}
          />
          <div
            style={{
              maxHeight: 220,
              overflowY: "auto",
              display: "flex",
              flexWrap: "wrap",
              gap: 6,
              padding: "2px 0",
            }}
          >
            {match.canCreate && (
              <Tag
                onClick={() => void createAndPick()}
                style={{
                  cursor: "pointer",
                  padding: "2px 10px",
                  fontSize: 13,
                  borderStyle: "dashed",
                }}
              >
                <Plus
                  size={12}
                  style={{ display: "inline-block", verticalAlign: "-2px", marginRight: 2 }}
                />
                新建标签「{match.name}」
              </Tag>
            )}
            {filtered.length === 0 ? (
              match.canCreate ? null : (
                <div
                  style={{
                    textAlign: "center",
                    padding: "12px 8px",
                    fontSize: 12,
                    opacity: 0.6,
                    width: "100%",
                  }}
                >
                  {allTags.length === 0 ? "还没有标签，输入名称后回车即可新建" : "无匹配"}
                </div>
              )
            ) : (
              filtered.map((tag) => {
                const active = picked.includes(tag.id);
                return (
                  <Tag
                    key={tag.id}
                    color={active ? tag.color || "blue" : undefined}
                    onClick={() => toggle(tag.id)}
                    style={{
                      cursor: "pointer",
                      padding: "2px 10px",
                      fontSize: 13,
                      fontWeight: active ? 600 : undefined,
                      opacity: active ? 1 : 0.75,
                    }}
                  >
                    {tag.name}
                  </Tag>
                );
              })
            )}
          </div>
          <Divider style={{ margin: "8px 0" }} />
          <div className="flex justify-between items-center">
            <span style={{ fontSize: 11, opacity: 0.6 }}>
              已选 {picked.length} 个 · 将应用到 {noteIds.length} 篇
            </span>
            <Space size={4}>
              <Button size="small" onClick={() => setOpen(false)}>
                取消
              </Button>
              <Button
                size="small"
                type="primary"
                disabled={picked.length === 0}
                onClick={confirm}
              >
                添加
              </Button>
            </Space>
          </div>
        </div>
      }
    >
      <Button size="small">打标签…</Button>
    </Popover>
  );
}

/** 笔记列表"目录"列的单元格：
 *  - 展示当前文件夹名或"—"（无目录）
 *  - 点击 → Popover 里 Tree 选择新文件夹 → 调 moveToFolder → 刷新列表
 *  - 保留"筛选此文件夹"快捷入口（原表格里的跳转语义） */
function FolderChangeCell({
  noteId,
  currentFolderId,
  folders,
  folderMap,
  onChanged,
  onFilterClick,
}: {
  noteId: number;
  currentFolderId: number | null;
  folders: Folder[];
  folderMap: Map<number, string>;
  onChanged: () => void;
  onFilterClick: (folderId: number) => void;
}) {
  const { token } = antdTheme.useToken();
  const [open, setOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const treeData = useMemo(() => foldersToAntTree(folders), [folders]);
  const [expandedKeys, setExpandedKeys] = useState<React.Key[]>([]);
  useEffect(() => {
    if (open) setExpandedKeys(collectAllFolderKeys(treeData));
  }, [open, treeData]);

  async function applyMove(folderId: number | null) {
    if (folderId === currentFolderId) {
      setOpen(false);
      return;
    }
    setSaving(true);
    try {
      await noteApi.moveToFolder(noteId, folderId);
      useAppStore.getState().bumpFoldersRefresh();
      // 同时刷新侧边栏 NotesPanel 的「未分类」/ 目标文件夹笔记列表
      useAppStore.getState().bumpNotesRefresh();
      onChanged();
      setOpen(false);
    } catch (e) {
      message.error(String(e));
    } finally {
      setSaving(false);
    }
  }

  const currentName =
    currentFolderId != null ? folderMap.get(currentFolderId) ?? null : null;

  const popoverContent = (
    <div style={{ width: 240 }}>
      <div
        style={{
          fontSize: 11,
          color: token.colorTextTertiary,
          padding: "2px 4px 6px",
          letterSpacing: 0.3,
        }}
      >
        移动到
      </div>
      <div style={{ maxHeight: 260, overflowY: "auto", margin: "0 -4px", padding: "0 4px" }}>
        {treeData.length === 0 ? (
          <div
            style={{
              textAlign: "center",
              padding: "12px 8px",
              color: token.colorTextTertiary,
              fontSize: 12,
            }}
          >
            还没有文件夹
          </div>
        ) : (
          <Tree
            blockNode
            className="kb-pick-tree"
            treeData={treeData}
            selectedKeys={currentFolderId != null ? [currentFolderId] : []}
            expandedKeys={expandedKeys}
            onExpand={(keys) => setExpandedKeys(keys)}
            onSelect={(keys) => {
              if (keys.length > 0) applyMove(keys[0] as number);
            }}
            disabled={saving}
          />
        )}
      </div>
      <Divider style={{ margin: "8px 0" }} />
      <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
        <Button
          size="small"
          type="text"
          block
          disabled={currentFolderId == null || saving}
          icon={<CornerUpLeft size={13} />}
          onClick={() => applyMove(null)}
          style={{ textAlign: "left", justifyContent: "flex-start" }}
        >
          移到根目录
        </Button>
        {currentFolderId != null && (
          <Button
            size="small"
            type="text"
            block
            icon={<FilterIcon size={13} />}
            onClick={() => {
              onFilterClick(currentFolderId);
              setOpen(false);
            }}
            style={{ textAlign: "left", justifyContent: "flex-start" }}
          >
            筛选此文件夹下的笔记
          </Button>
        )}
      </div>
    </div>
  );

  return (
    <Popover
      trigger="click"
      open={open}
      onOpenChange={setOpen}
      placement="bottomLeft"
      destroyOnHidden
      content={popoverContent}
    >
      {/* v4 原型 .fchip：文件夹小标签；没有目录时显示「未分类」而不是一个「—」，点击同样能改目录 */}
      {currentName ? (
        <a className="kb-folder-chip" onClick={(e) => e.preventDefault()}>
          <FolderIcon size={12} />
          <span>{currentName}</span>
        </a>
      ) : (
        <span className="kb-folder-chip is-empty">
          <FolderIcon size={12} />
          <span>未分类</span>
        </span>
      )}
    </Popover>
  );
}

/** 桌面版原 NoteListPage（保留全部 1300+ 行实现） */
function DesktopNoteListPage() {
  const navigate = useNavigate();
  const [searchParams] = useSearchParams();
  const { token } = antdTheme.useToken();

  /** 列表视图每页条数：和回收站、隐藏笔记共用一个持久化设置（见 lib/listDensity） */
  const listPageSize = useAppStore((s) => s.listPageSize);
  const setListPageSize = useAppStore((s) => s.setListPageSize);
  const listDensity = useAppStore((s) => s.listDensity);
  const [data, setData] = useState<PageResult<Note>>({
    items: [],
    total: 0,
    page: 1,
    page_size: listPageSize,
  });
  const [loading, setLoading] = useState(false);
  const [keyword, setKeyword] = useState(searchParams.get("keyword") || "");
  const [viewMode, setViewMode] = useState<ViewMode>("list");
  /** 列表排序模式（仅 list 视图生效）。"custom" 才启用拖拽排序 */
  const [sortBy, setSortBy] = useState<"default" | "custom" | "created" | "title">(
    "default",
  );
  /** 列表视图下选中的笔记 id，切换到其他视图/翻页自动清空 */
  const [selectedIds, setSelectedIds] = useState<number[]>([]);
  /** 批量移动 Popover 的开关 */
  const [batchMoveOpen, setBatchMoveOpen] = useState(false);
  /** 「对比」入口：选 1 篇 → second=null（弹选择器选第二篇）；选 2 篇 → second 已填（直接对比）；null = 未打开 */
  const [compareNotes, setCompareNotes] = useState<{ first: number; second: number | null } | null>(null);

  // ─── 列表视图的列偏好（显隐 / 列宽）与「标签」列数据 ───────────
  const colPrefs = useAppStore((s) => s.notesListColumnPrefs);
  const tagsRefreshTick = useAppStore((s) => s.tagsRefreshTick);
  /** 拖动过程中的临时列宽：只在本组件内实时更新，松手才写进 store 落盘 */
  const [liveWidths, setLiveWidths] = useState<Partial<Record<NotesColumnKey, number>>>({});
  const [noteTags, setNoteTags] = useState<Record<number, NoteTagBrief[]>>({});
  const showTagsColumn = !colPrefs.hidden.includes("tags");

  // 当前页的标签：一次 IPC 取完整页。标签列被隐藏时不取，省一次查询
  useEffect(() => {
    if (viewMode !== "list" || !showTagsColumn || data.items.length === 0) return;
    let cancelled = false;
    tagApi
      .getForNotes(data.items.map((n) => n.id))
      .then((m) => {
        if (!cancelled) setNoteTags(m);
      })
      .catch(() => {
        // 标签列只是辅助信息，取失败不打断列表
      });
    return () => {
      cancelled = true;
    };
  }, [data.items, viewMode, showTagsColumn, tagsRefreshTick]);

  const folderId = searchParams.get("folder");
  /** 当前页面上下文 → 新建笔记落点（与侧边栏、Ctrl+N 共用同一判定） */
  const newNoteTarget = useMemo(
    () => targetFromFolderParam(folderId),
    [folderId],
  );

  // 文件夹 id → name 映射（用于显示目录列）
  const [folderMap, setFolderMap] = useState<Map<number, string>>(new Map());
  // 原始文件夹树，供"目录"列的 Popover 选择器用
  const [folders, setFolders] = useState<Folder[]>([]);

  // 选中某个真实文件夹时才有「含子文件夹 / 仅本级」之分（未分类、全部笔记不递归）
  const [folderScope, setFolderScope] = useState<FolderScope>(readFolderScope);
  const realFolderId =
    folderId && folderId !== "uncategorized" ? Number(folderId) : null;
  const hasSubfolders = useMemo(() => {
    if (realFolderId == null) return false;
    return (findFolderById(folders, realFolderId)?.children?.length ?? 0) > 0;
  }, [folders, realFolderId]);
  /** 顶栏左侧的标题与路径：选中文件夹时标题 = 文件夹名、路径 = 从根到它；未分类 / 全部各有固定文案 */
  const pageHeading = useMemo(() => {
    if (folderId === "uncategorized") return { title: "未分类", path: "" };
    if (realFolderId == null) return { title: "笔记", path: "全部笔记" };
    const chain: string[] = [];
    let cur = findFolderById(folders, realFolderId);
    while (cur) {
      chain.unshift(cur.name);
      cur = cur.parent_id != null ? findFolderById(folders, cur.parent_id) : null;
    }
    return { title: chain[chain.length - 1] ?? "笔记", path: chain.join(" / ") };
  }, [folders, folderId, realFolderId]);
  /** 传给后端的 include_descendants。没有子文件夹时两种口径结果一样，只是不显示切换；
   *  这里不依赖异步加载的 folders，免得 folders 到达前后各查一次、两次结果乱序覆盖 */
  const includeDescendants = folderScope === "all";

  function changeFolderScope(next: FolderScope) {
    setFolderScope(next);
    try {
      localStorage.setItem(FOLDER_SCOPE_KEY, next);
    } catch {
      // localStorage 不可用只是记不住偏好，不影响本次切换
    }
  }

  // 卡片缩略图把 kb-asset:// 相对路径拼成 asset URL 需要 data_dir
  const dataDir = useAppStore((s) => s.instanceInfo?.dataDir ?? null);

  // 依赖全局 foldersRefreshTick：Sidebar 新建/改名/删文件夹后自动重建 id→name 映射
  const foldersRefreshTick = useAppStore((s) => s.foldersRefreshTick);
  useEffect(() => {
    folderApi.list().then((list) => {
      setFolders(list);
      const map = new Map<number, string>();
      function flatten(flist: Folder[]) {
        for (const f of flist) {
          map.set(f.id, f.name);
          if (f.children?.length) flatten(f.children);
        }
      }
      flatten(list);
      setFolderMap(map);
    });
  }, [foldersRefreshTick]);

  // 切「含子文件夹 / 仅本级」与切文件夹同样从第 1 页重拉
  useEffect(() => {
    loadNotes(1);
  }, [folderId, includeDescendants]);

  // 勾选只保留当前可见的笔记：切到「仅本级」后，子文件夹里的已选笔记看不见了，
  // 留着会被批量移动 / 删除一起带走
  useEffect(() => {
    setSelectedIds((prev) => {
      if (prev.length === 0) return prev;
      const visible = new Set(data.items.map((n) => n.id));
      const next = prev.filter((id) => visible.has(id));
      return next.length === prev.length ? prev : next;
    });
  }, [data.items]);

  // sortBy 切换时重新拉取（排序由后端决定）
  useEffect(() => {
    loadNotes(1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sortBy]);

  // 监听全局"刷新"触发器：任何创建/导入流程完成后都会 bump，触发列表重拉
  const notesRefreshTick = useAppStore((s) => s.notesRefreshTick);
  useEffect(() => {
    if (notesRefreshTick > 0) loadNotes(1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [notesRefreshTick]);

  useEffect(() => {
    const kw = searchParams.get("keyword");
    if (kw) {
      setKeyword(kw);
      loadNotes(1, kw);
    }
  }, [searchParams]);

  const loadNotes = useCallback(
    async (page: number, kw?: string, pageSizeOverride?: number) => {
      setLoading(true);
      try {
        const isUncategorized = folderId === "uncategorized";
        const query = (p: number) => noteApi.list({
          page: p,
          page_size:
            viewMode === "timeline"
              ? 50
              : (pageSizeOverride ?? listPageSize),
          keyword: (kw ?? keyword) || undefined,
          // folder=uncategorized 是常驻"未分类"虚拟文件夹（folder_id IS NULL）
          folder_id: isUncategorized
            ? undefined
            : folderId
              ? Number(folderId)
              : undefined,
          uncategorized: isUncategorized || undefined,
          // 仅对 folder_id 生效（后端未分类不递归）；拖拽排序的 listIdsForReorder 必须同口径
          include_descendants: includeDescendants,
          // 只 list 视图才让用户切换 sort_by；卡片/时间线沿用默认
          sort_by: viewMode === "list" ? sortBy : undefined,
        });
        let result = await query(page);
        // 页码越界（删掉了最后一页仅剩的笔记 / 切视图时每页条数变了，旧页码在新口径下不存在）：
        // 退回最后一页，而不是停在一张「暂无笔记」的空页上——空页连分页条都不渲染，翻不回去
        if (result.items.length === 0 && result.total > 0 && page > 1) {
          const lastPage = Math.max(1, Math.ceil(result.total / result.page_size));
          if (lastPage < page) result = await query(lastPage);
        }
        setData(result);
      } catch (e) {
        message.error(String(e));
      } finally {
        setLoading(false);
      }
    },
    [viewMode, keyword, folderId, listPageSize, sortBy, includeDescendants],
  );

  const handleDelete = useCallback(
    async (id: number) => {
      try {
        await noteApi.delete(id);
        useTabsStore.getState().closeTab(id);
        message.success("删除成功");
        useAppStore.getState().bumpNotesRefresh();
        loadNotes(data.page);
      } catch (e) {
        message.error(String(e));
      }
    },
    [data.page, loadNotes],
  );

  const handleExport = useCallback(async (record: Note) => {
    const parentDir = await openDialog({
      directory: true,
      title: "选择导出目录",
    });
    if (!parentDir) return;
    try {
      // 单文件模式：不生成文件夹，图片/附件 base64 内嵌进 .md，直接产出一个 {标题}.md
      const result = await exportApi.exportSingle(record.id, parentDir as string, true);
      Modal.success({
        title: "导出成功",
        content: (
          <div>
            <p style={{ marginBottom: 4 }}>
              {result.assets_copied > 0
                ? `已导出单文件 .md（含 ${result.assets_copied} 个内嵌图片/附件），文件：`
                : "已导出单文件 .md，文件："}
            </p>
            <p style={{ fontFamily: "monospace", fontSize: 12, wordBreak: "break-all" }}>
              {result.file_path}
            </p>
          </div>
        ),
        okText: "打开所在文件夹",
        onOk: () => revealItemInDir(result.file_path).catch(() => {}),
        closable: true,
      });
    } catch (e) {
      message.error(`导出失败: ${e}`);
    }
  }, []);

  /** 批量导出：循环调单条 export，每篇笔记会在父目录下生成 `{标题}/` 子目录 */
  const handleExportBatch = useCallback(async (ids: number[]) => {
    if (ids.length === 0) return;
    const parentDir = await openDialog({
      directory: true,
      title: `选择导出目录（共 ${ids.length} 篇）`,
    });
    if (!parentDir) return;
    const hide = message.loading(`正在导出 ${ids.length} 篇…`, 0);
    let success = 0;
    let totalAssets = 0;
    const failed: number[] = [];
    for (const id of ids) {
      try {
        const result = await exportApi.exportSingle(id, parentDir as string);
        success += 1;
        totalAssets += result.assets_copied;
      } catch (e) {
        failed.push(id);
        console.warn(`[export] 笔记 ${id} 导出失败:`, e);
      }
    }
    hide();
    Modal.success({
      title: failed.length === 0 ? "导出完成" : "导出完成（部分失败）",
      content: (
        <div>
          <p style={{ marginBottom: 4 }}>
            成功 {success} 篇{failed.length > 0 ? `，失败 ${failed.length} 篇` : ""}；
            共复制资产 {totalAssets} 个。父目录：
          </p>
          <p style={{ fontFamily: "monospace", fontSize: 12, wordBreak: "break-all" }}>
            {parentDir}
          </p>
        </div>
      ),
      okText: "打开所在文件夹",
      onOk: () => revealItemInDir(parentDir as string).catch(() => {}),
      closable: true,
    });
  }, []);

  /** 单条 Word 导出（save dialog 选最终 .docx 路径） */
  const handleExportWordSingle = useCallback(async (record: Note) => {
    const safeName = record.title.replace(/[/\\:*?"<>|]/g, "_").trim() || "未命名";
    const filePath = await save({
      defaultPath: `${safeName}.docx`,
      filters: [{ name: "Word", extensions: ["docx"] }],
    });
    if (!filePath) return;
    try {
      const result = await exportApi.exportSingleToWord(record.id, filePath);
      Modal.success({
        title: "导出 Word 成功",
        content: (
          <div>
            <p style={{ marginBottom: 4 }}>
              {`嵌入图片 ${result.imagesEmbedded} 张` +
                (result.imagesMissing > 0
                  ? `（${result.imagesMissing} 张缺失，已用占位符替代）`
                  : "") +
                (result.attachmentsCopied > 0
                  ? `，附件 ${result.attachmentsCopied} 个（已放到同名 .attachments 文件夹）`
                  : "")}
              ，文件：
            </p>
            <p style={{ fontFamily: "monospace", fontSize: 12, wordBreak: "break-all" }}>
              {result.filePath}
            </p>
          </div>
        ),
        okText: "打开所在文件夹",
        onOk: () => revealItemInDir(result.filePath).catch(() => {}),
        closable: true,
      });
    } catch (e) {
      message.error(`导出 Word 失败: ${e}`);
    }
  }, []);

  /** 单条 HTML 导出（save dialog 选最终 .html 路径） */
  const handleExportHtmlSingle = useCallback(async (record: Note) => {
    const safeName = record.title.replace(/[/\\:*?"<>|]/g, "_").trim() || "未命名";
    const filePath = await save({
      defaultPath: `${safeName}.html`,
      filters: [{ name: "HTML", extensions: ["html", "htm"] }],
    });
    if (!filePath) return;
    try {
      const result = await exportApi.exportSingleToHtml(record.id, filePath);
      Modal.success({
        title: "导出 HTML 成功",
        content: (
          <div>
            <p style={{ marginBottom: 4 }}>
              {`内嵌图片 ${result.imagesInlined} 张` +
                (result.imagesMissing > 0
                  ? `（${result.imagesMissing} 张缺失）`
                  : "") +
                (result.attachmentsInlined > 0
                  ? `，内嵌附件 ${result.attachmentsInlined} 个` +
                    (result.attachmentsMissing > 0
                      ? `（${result.attachmentsMissing} 个缺失）`
                      : "")
                  : "")}
              ，文件：
            </p>
            <p style={{ fontFamily: "monospace", fontSize: 12, wordBreak: "break-all" }}>
              {result.filePath}
            </p>
          </div>
        ),
        okText: "打开所在文件夹",
        onOk: () => revealItemInDir(result.filePath).catch(() => {}),
        closable: true,
      });
    } catch (e) {
      message.error(`导出 HTML 失败: ${e}`);
    }
  }, []);

  /** 批量 Word/HTML 导出：选一次目录，循环按 `{title}.{ext}` 命名；同名自动加序号 _2、_3 */
  const handleExportBatchSingleFile = useCallback(
    async (ids: number[], ext: "docx" | "html") => {
      if (ids.length === 0) return;
      const parentDir = await openDialog({
        directory: true,
        title: `选择导出目录（共 ${ids.length} 篇 → .${ext}）`,
      });
      if (!parentDir) return;

      const sep = (parentDir as string).includes("\\") ? "\\" : "/";
      // 同次批量内的命名去重：记录已用名（去 ext 后小写比较，模拟 Windows 不分大小写文件名冲突）
      const usedKeys = new Set<string>();
      const allocatePath = (rawTitle: string): string => {
        const base = rawTitle.replace(/[/\\:*?"<>|]/g, "_").trim() || "未命名";
        let candidate = base;
        let n = 2;
        while (usedKeys.has(candidate.toLowerCase())) {
          candidate = `${base}_${n}`;
          n += 1;
        }
        usedKeys.add(candidate.toLowerCase());
        return `${parentDir}${sep}${candidate}.${ext}`;
      };

      const hide = message.loading(`正在导出 ${ids.length} 篇 .${ext}…`, 0);
      let success = 0;
      let images = 0;
      let attachments = 0;
      const failed: number[] = [];
      for (const id of ids) {
        const note = data.items.find((n) => n.id === id);
        const targetPath = allocatePath(note?.title ?? `note-${id}`);
        try {
          if (ext === "docx") {
            const r = await exportApi.exportSingleToWord(id, targetPath);
            images += r.imagesEmbedded;
            attachments += r.attachmentsCopied;
          } else {
            const r = await exportApi.exportSingleToHtml(id, targetPath);
            images += r.imagesInlined;
            attachments += r.attachmentsInlined;
          }
          success += 1;
        } catch (e) {
          failed.push(id);
          console.warn(`[export] 笔记 ${id} 导出 ${ext} 失败:`, e);
        }
      }
      hide();
      Modal.success({
        title: failed.length === 0 ? `导出 .${ext} 完成` : `导出 .${ext} 完成（部分失败）`,
        content: (
          <div>
            <p style={{ marginBottom: 4 }}>
              成功 {success} 篇{failed.length > 0 ? `，失败 ${failed.length} 篇` : ""}；
              {ext === "docx" ? "嵌入" : "内嵌"} {images} 张图片
              {attachments > 0
                ? `，${ext === "docx" ? "旁挂" : "内嵌"}附件 ${attachments} 个`
                : ""}
              。目录：
            </p>
            <p style={{ fontFamily: "monospace", fontSize: 12, wordBreak: "break-all" }}>
              {parentDir}
            </p>
          </div>
        ),
        okText: "打开所在文件夹",
        onOk: () => revealItemInDir(parentDir as string).catch(() => {}),
        closable: true,
      });
    },
    [data.items],
  );

  const handleTrashAll = useCallback(() => {
    Modal.confirm({
      title: "全部移到回收站",
      content: `将全部 ${data.total} 篇笔记移到回收站，可在回收站中恢复或彻底删除。`,
      okText: "确认移入回收站",
      cancelText: "取消",
      onOk: async () => {
        try {
          const count = await noteApi.trashAll();
          useTabsStore.getState().closeAllTabs();
          message.success(`已将 ${count} 篇笔记移到回收站`);
          useAppStore.getState().bumpNotesRefresh();
          loadNotes(1);
        } catch (e) {
          message.error(String(e));
        }
      },
    });
  }, [data.total, loadNotes]);


  const handleSearch = useCallback(() => {
    loadNotes(1, keyword);
  }, [loadNotes, keyword]);

  const handleViewChange = useCallback(
    (v: string) => {
      // startTransition 标记为非紧急，让 Segmented 滑块动画先跑完
      startTransition(() => {
        setViewMode(v as ViewMode);
        // 切到非列表视图时清空批量选择（只有 list 有 checkbox）
        if (v !== "list") setSelectedIds([]);
        if (v === "timeline") {
          loadNotes(1);
        }
      });
    },
    [loadNotes],
  );

  // ─── DnD 拖拽排序（list 视图始终启用） ──────
  // 任何排序模式下都可拖；首次在非 custom 模式拖动会自动切到 custom 并提示用户。
  // PointerSensor 设 5px 激活距离，防止 click 误触发拖拽（checkbox / 行 click 仍正常）
  const dndSensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
  );

  const handleDragEnd = useCallback(
    async (event: DragEndEvent) => {
      const { active, over } = event;
      if (!over || active.id === over.id) return;
      const oldIdx = data.items.findIndex((n) => String(n.id) === String(active.id));
      const newIdx = data.items.findIndex((n) => String(n.id) === String(over.id));
      if (oldIdx < 0 || newIdx < 0) return;
      // 列表恒按 is_pinned DESC 分档（置顶档在上、普通档在下），自定义排序的
      // sort_order 只在各档内部生效。跨档拖动（如把普通笔记拖到置顶笔记上 →
      // 想排到置顶项正下方）不再拒绝：arrayMove 后再做一次稳定分档排序，让乐观
      // 结果与后端 ORDER BY 重新分档后的顺序一致（普通笔记吸附到普通档顶部），
      // 既不闪烁也能达成"已置顶一篇、把另一篇排到第二位"。
      // 乐观更新当前页（用户立即看到拖动效果）
      const reordered = arrayMove(data.items, oldIdx, newIdx);
      const stable = reordered
        .map((n, i) => ({ n, i }))
        .sort((a, b) =>
          a.n.is_pinned !== b.n.is_pinned ? (a.n.is_pinned ? -1 : 1) : a.i - b.i,
        )
        .map((x) => x.n);
      setData((prev) => ({ ...prev, items: stable }));
      try {
        // 关键：必须用当前筛选条件下的「全量」id 列表 reorder，
        // 仅传当前页 12 条会让其它页 sort_order 撞车（0/1000/...重复），
        // 切到 custom 排序后顺序就乱了。
        const isUncategorized = folderId === "uncategorized";
        const fullIds = await noteApi.listIdsForReorder({
          keyword: keyword || undefined,
          folder_id: isUncategorized
            ? undefined
            : folderId
              ? Number(folderId)
              : undefined,
          uncategorized: isUncategorized || undefined,
          // 必须与 loadNotes 同口径：可见集合与全量集合不一致时 indexOf 会串位
          include_descendants: includeDescendants,
          sort_by: sortBy,
        });
        const fullOldIdx = fullIds.indexOf(Number(active.id));
        const fullNewIdx = fullIds.indexOf(Number(over.id));
        if (fullOldIdx < 0 || fullNewIdx < 0) {
          throw new Error("拖动的笔记不在当前可见集合中");
        }
        const fullReordered = arrayMove(fullIds, fullOldIdx, fullNewIdx);
        await noteApi.reorder(fullReordered);
        // 非自定义排序下首次拖动 → 自动切到 custom
        if (sortBy !== "custom") {
          setSortBy("custom");
          message.info("已切换为自定义排序");
        }
      } catch (e) {
        message.error(`排序保存失败：${e}`);
        loadNotes(data.page);
      }
    },
    [data.items, data.page, loadNotes, sortBy, keyword, folderId, includeDescendants],
  );

  // ─── 列表行右键菜单 ──────────────────────────
  const noteCtx = useContextMenu<Note>();
  const [renameTarget, setRenameTarget] = useState<Note | null>(null);
  const [renameValue, setRenameValue] = useState("");

  const handleSoftDelete = useCallback(
    async (id: number) => {
      try {
        await trashApi.softDelete(id);
        useTabsStore.getState().closeTab(id);
        notifyNotesTrashed(message, [id], "已移到回收站", () => loadNotes(data.page));
        useAppStore.getState().bumpNotesRefresh();
        loadNotes(data.page);
      } catch (e) {
        message.error(String(e));
      }
    },
    [data.page, loadNotes],
  );

  const handleTogglePin = useCallback(
    async (id: number) => {
      try {
        const next = await noteApi.togglePin(id);
        message.success(next ? "已置顶" : "已取消置顶");
        useAppStore.getState().bumpNotesRefresh();
        loadNotes(data.page);
      } catch (e) {
        message.error(String(e));
      }
    },
    [data.page, loadNotes],
  );

  // 复制笔记正文（Markdown）到剪贴板。加密笔记的 content 字段是占位符，
  // 需走 decryptNote 读出明文（不落盘）；vault 锁定时该调用会报错，统一兜底提示。
  const handleCopyContent = useCallback(async (note: Note) => {
    try {
      const text = note.is_encrypted
        ? await vaultApi.decryptNote(note.id)
        : note.content;
      if (!text || !text.trim()) {
        message.warning("笔记内容为空");
        return;
      }
      await navigator.clipboard.writeText(text);
      message.success("已复制内容");
    } catch (e) {
      message.error(`复制失败：${e}`);
    }
  }, []);

  const handleRenameSubmit = useCallback(async () => {
    if (!renameTarget) return;
    const newTitle = renameValue.trim();
    if (!newTitle) {
      message.warning("标题不能为空");
      return;
    }
    if (newTitle === renameTarget.title) {
      setRenameTarget(null);
      return;
    }
    try {
      await noteApi.update(renameTarget.id, {
        title: newTitle,
        content: renameTarget.content,
        folder_id: renameTarget.folder_id,
      });
      message.success("已重命名");
      setRenameTarget(null);
      useAppStore.getState().bumpNotesRefresh();
      loadNotes(data.page);
    } catch (e) {
      message.error(String(e));
    }
  }, [renameTarget, renameValue, data.page, loadNotes]);

  const noteCtxMenuItems = useMemo<ContextMenuEntry[]>(() => {
    const note = noteCtx.state.payload;
    if (!note) return [];
    return [
      {
        key: "open",
        label: "打开",
        icon: <ExternalLink size={13} />,
        onClick: () => {
          noteCtx.close();
          navigate(`/notes/${note.id}`);
        },
      },
      {
        key: "rename",
        label: "重命名",
        icon: <Edit3 size={13} />,
        onClick: () => {
          noteCtx.close();
          setRenameTarget(note);
          setRenameValue(note.title);
        },
      },
      {
        key: "copy-wiki",
        label: "复制 wiki 链接",
        icon: <Copy size={13} />,
        onClick: () => {
          noteCtx.close();
          navigator.clipboard
            .writeText(`[[${note.title}]]`)
            .then(() => message.success("已复制"))
            .catch((err) => message.error(String(err)));
        },
      },
      {
        // 复制笔记数字 ID：给外部 agent / MCP 用，拿到 ID 后直接 get_note(id)，
        // 省去"搜标题/搜内容"的耗 token 步骤。与左侧 NotesPanel 的同名菜单一致。
        key: "copy-note-id",
        label: "复制笔记 ID",
        icon: <Hash size={13} />,
        onClick: () => {
          noteCtx.close();
          navigator.clipboard
            .writeText(String(note.id))
            .then(() => message.success(`已复制 ID：${note.id}`))
            .catch((err) => message.error(String(err)));
        },
      },
      {
        key: "copy-content",
        label: "复制内容",
        icon: <ClipboardCopy size={13} />,
        onClick: () => {
          noteCtx.close();
          handleCopyContent(note);
        },
      },
      {
        key: "toggle-pin",
        label: note.is_pinned ? "取消置顶" : "置顶",
        icon: note.is_pinned ? <PinOff size={13} /> : <Pin size={13} />,
        onClick: () => {
          noteCtx.close();
          handleTogglePin(note.id);
        },
      },
      { type: "divider" },
      {
        key: "soft-delete",
        label: "移到回收站",
        icon: <Trash2 size={13} />,
        danger: true,
        onClick: () => {
          noteCtx.close();
          handleSoftDelete(note.id);
        },
      },
    ];
  }, [noteCtx, navigate, handleTogglePin, handleSoftDelete, handleCopyContent]);

  // 笔记纯文本预览（列表标题下的一行预览 + 卡片视图共用；缓存：仅当 data.items 变化才重算，避免每次 render 都跑）
  // 用 contentToPreview 而非 stripHtml：笔记是 Markdown，需剥掉图片/链接等语法噪声，
  // 否则 `![](kb-asset://…)` 的图片地址会原样堆进预览。
  const notePreviews = useMemo(() => {
    const map = new Map<number, string>();
    for (const n of data.items) {
      map.set(n.id, n.content ? contentToPreview(n.content) : "");
    }
    return map;
  }, [data.items]);

  const allColumns: ColumnsType<Note> = useMemo(
    () => {
      /** 某列当前生效的宽度：拖动中的临时值 > 用户保存的 > 默认 */
      const colWidth = (k: NotesColumnKey) =>
        liveWidths[k] ?? colPrefs.widths[k] ?? DEFAULT_NOTES_COLUMN_WIDTHS[k];
      /** 给可拖宽的列接上表头把手（交给 ResizableTitle 处理鼠标） */
      const resizeProps = (k: NotesColumnKey) => ({
        onHeaderCell: () =>
          ({
            width: colWidth(k),
            onResize: (w: number) => setLiveWidths((p) => ({ ...p, [k]: w })),
            onResizeEnd: (w: number) => {
              useAppStore.getState().setNotesListColumnWidth(k, w);
              setLiveWidths((p) => {
                const { [k]: _done, ...rest } = p;
                return rest;
              });
            },
          }) as unknown as React.HTMLAttributes<HTMLElement>,
      });
      return [
      {
        // 绝对序号：跨页连续（(page-1)*pageSize + 行内索引 + 1），翻页不重置
        title: "#",
        key: "index",
        width: 36,
        align: "right" as const,
        onCell: () => ({ style: { paddingLeft: 4, paddingRight: 4 } }),
        render: (_: unknown, __: Note, index: number) => (
          <span style={{ color: token.colorTextTertiary, fontSize: 12 }}>
            {(data.page - 1) * data.page_size + index + 1}
          </span>
        ),
      },
      {
        title: "标题",
        dataIndex: "title",
        key: "title",
        ellipsis: true,
        // 标题文字（尤其是被 ellipsis 截断时）会贴到下一列，给单元格右侧留点呼吸空间
        onCell: () => ({ style: { paddingRight: 24 } }),
        render: (title: string, record: Note) => {
          // 子文件夹笔记标记：当前选中是某文件夹，且这条笔记 folder_id 不等于该选中
          // → 笔记其实在子孙文件夹下；前面加 ↳ 小箭头作为轻量视觉提示
          const numericFolderId =
            folderId && folderId !== "uncategorized" ? Number(folderId) : null;
          const isFromDescendant =
            numericFolderId !== null && record.folder_id !== numericFolderId;
          // 白板的 content 是画布 JSON，抽出来的「预览」是一串配置，对用户没意义，不显示
          const preview =
            record.note_type === "whiteboard" ? "" : notePreviews.get(record.id);
          return (
            <div className="kb-note-row">
            {/* 类型图标块：日记橙、白板蓝、普通笔记主色（原型 .li .ic） */}
            <span
              className={
                record.is_daily
                  ? "kb-cico sm is-warn"
                  : record.note_type === "whiteboard"
                    ? "kb-cico sm is-info"
                    : "kb-cico sm"
              }
            >
              {record.is_daily ? (
                <Calendar size={14} />
              ) : record.note_type === "whiteboard" ? (
                <PenTool size={14} />
              ) : (
                <FileText size={14} />
              )}
            </span>
            <div className="kb-note-cell">
            <span className="flex items-center">
              {isFromDescendant && (
                <Tooltip
                  title={`来自子文件夹：${record.folder_id ? folderMap.get(record.folder_id) ?? "?" : "未分类"}`}
                >
                  <span
                    style={{
                      color: token.colorTextTertiary,
                      marginRight: 4,
                      fontSize: 12,
                    }}
                  >
                    ↳
                  </span>
                </Tooltip>
              )}
              <a onClick={() => navigate(`/notes/${record.id}`)}>{title}</a>
              <NoteDecorators note={record} warningColor={token.colorWarning} />
            </span>
            {preview && <div className="kb-note-preview">{preview}</div>}
            </div>
            </div>
          );
        },
      },
      {
        title: "标签",
        key: "tags",
        width: colWidth("tags"),
        ...resizeProps("tags"),
        render: (_: unknown, record: Note) => {
          const tags = noteTags[record.id];
          if (!tags || tags.length === 0) {
            return <Text type="secondary" style={{ fontSize: 12 }}>—</Text>;
          }
          // 列放不下时多出的标签被切掉，鼠标悬停（title）看全部
          return (
            <div
              title={tags.map((t) => t.name).join("、")}
              style={{ display: "flex", flexWrap: "nowrap", gap: 4, overflow: "hidden" }}
            >
              {tags.map((t) => (
                <span key={t.id} className="kb-tagchip">
                  <i style={{ background: t.color || "var(--kb-primary)" }} />
                  {t.name}
                </span>
              ))}
            </div>
          );
        },
      },
      {
        title: "目录",
        dataIndex: "folder_id",
        key: "folder",
        width: colWidth("folder"),
        ...resizeProps("folder"),
        ellipsis: true,
        className: "kb-col-folder",
        render: (fid: number | null, record: Note) => (
          <FolderChangeCell
            noteId={record.id}
            currentFolderId={fid}
            folders={folders}
            folderMap={folderMap}
            onChanged={() => loadNotes(data.page)}
            onFilterClick={(id) => navigate(`/notes?folder=${id}`)}
          />
        ),
      },
      {
        title: "字数",
        dataIndex: "word_count",
        key: "word_count",
        width: colWidth("word_count"),
        ...resizeProps("word_count"),
        render: (val: number) => (
          <Text type="secondary" style={{ fontSize: 12 }}>
            {val}
          </Text>
        ),
      },
      {
        title: "更新时间",
        dataIndex: "updated_at",
        key: "updated_at",
        width: colWidth("updated_at"),
        ...resizeProps("updated_at"),
        render: (val: string) => (
          <Text type="secondary" style={{ fontSize: 12 }}>
            {relativeTime(val)}
          </Text>
        ),
      },
      {
        className: "kb-col-actions",
        title: "操作",
        key: "action",
        width: 120,
        render: (_: unknown, record: Note) => (
          <Space size="small">
            <Tooltip title="编辑">
              <Button
                type="link"
                size="small"
                icon={<Edit3 size={14} />}
                onClick={() => navigate(`/notes/${record.id}`)}
              />
            </Tooltip>
            <Dropdown
              trigger={["click"]}
              menu={{
                items: [
                  {
                    key: "md",
                    label: "导出为 Markdown",
                    onClick: () => void handleExport(record),
                  },
                  {
                    key: "docx",
                    label: "导出为 Word (.docx)",
                    onClick: () => void handleExportWordSingle(record),
                  },
                  {
                    key: "html",
                    label: "导出为 HTML (单文件)",
                    onClick: () => void handleExportHtmlSingle(record),
                  },
                ],
              }}
            >
              <Tooltip title="导出">
                <Button type="link" size="small" icon={<Share size={14} />} />
              </Tooltip>
            </Dropdown>
            <Popconfirm title="确认删除此笔记？" onConfirm={() => handleDelete(record.id)}>
              <Tooltip title="删除">
                <Button type="link" danger size="small" icon={<Trash2 size={14} />} />
              </Tooltip>
            </Popconfirm>
          </Space>
        ),
      },
      ];
    },
    [navigate, notePreviews, token.colorWarning, token.colorTextTertiary, handleDelete, handleExport, handleExportWordSingle, handleExportHtmlSingle, folderMap, folders, loadNotes, data.page, data.page_size, noteTags, liveWidths, colPrefs.widths],
  );

  // 按用户的显隐偏好过滤。标题 / 操作列的 key 不在可隐藏列表里，永远保留
  const columns = useMemo(
    () => allColumns.filter((c) => !colPrefs.hidden.includes(String(c.key) as NotesColumnKey)),
    [allColumns, colPrefs.hidden],
  );

  // 时间线分组（缓存）
  const dateGroups = useMemo(() => groupByDate(data.items), [data.items]);

  // 卡片模式缩略图（缓存：data.items 或 data_dir 变化才重算）：取每篇笔记正文第一张图，
  // 解析成可显示 URL。无图 / 加密图 / 解析失败的笔记不入表，卡片退回纯文字。
  const noteThumbs = useMemo(() => {
    const map = new Map<number, string>();
    for (const n of data.items) {
      if (!n.content) continue;
      const url = resolveThumbUrl(n.content, dataDir);
      if (url) map.set(n.id, url);
    }
    return map;
  }, [data.items, dataDir]);

  // ─── 虚拟滚动（卡片视图） ────────────────────
  // 将笔记按 3 列分行
  const cardRows = useMemo(() => {
    const rows: Note[][] = [];
    for (let i = 0; i < data.items.length; i += 3) {
      rows.push(data.items.slice(i, i + 3));
    }
    return rows;
  }, [data.items]);

  const cardContainerRef = useRef<HTMLDivElement>(null);

  const rowVirtualizer = useVirtualizer({
    count: cardRows.length,
    getScrollElement: () => cardContainerRef.current,
    estimateSize: () => 182, // 170 card + 12 gap
    overscan: 3,
  });

  /** 分页条：三种视图共用，固定在页面底部右侧（列表滚动、它不动）。
   *  卡片视图原来是居中的「上一页 / 下一页」、时间线原来没有分页（只看得到第一页），统一成这一套 */
  const pagerBar = (
    <div className="kb-pager">
      <span className="kb-pager-total">
        共 <b>{data.total}</b> 篇 · 第 {data.page} / {Math.max(1, Math.ceil(data.total / data.page_size))} 页
      </span>
      <Pagination
        current={data.page}
        pageSize={data.page_size}
        total={data.total}
        // 时间线固定每页 50 条（按日期分组需要一屏多看几天），不提供条数切换
        showSizeChanger={viewMode !== "timeline"}
        pageSizeOptions={LIST_PAGE_SIZE_OPTIONS.map(String)}
        onChange={(page, size) => {
          setSelectedIds([]);
          if (size !== listPageSize) {
            // 改了每页条数 → 同步 state；loadNotes 用 override 立即生效，
            // 不依赖 useCallback 重建后才生效（否则会闪一次旧 size）
            setListPageSize(size);
            loadNotes(page, undefined, size);
          } else {
            loadNotes(page);
          }
        }}
        size="small"
      />
    </div>
  );

  return (
    // 列表/卡片/时间线视图直接撑满 Content 区，避免最大化窗口时两侧大片留白；
    // 表格列宽固定 → 越宽标题列越能完整展示。px-4 保证贴边时有呼吸空间。
    <div className="h-full flex flex-col min-h-0">
      {/* 顶栏（v4 原型 .bar）：左「标题 路径 · N 篇 [含子文件夹|仅本级]」｜ 右「搜索 · 列 · 排序 · 视图 · 全部移到回收站 · 新建」 */}
      <div className="kb-page-bar">
        <h1>{pageHeading.title}</h1>
        <span className="kb-page-sub">
          {pageHeading.path}
          {pageHeading.path ? " · " : ""}
          {data.total} 篇
        </span>
        {/* 一键全选（用户反馈找不到）：表头里的全选框默认随表头隐藏，这里常驻一个。
            勾选只作用于当前页可见笔记（见上方「勾选只保留当前可见」），所以分页时明确写「本页」 */}
        {viewMode === "list" && data.items.length > 0 && (() => {
          const allOnPage = data.items.every((n) => selectedIds.includes(n.id));
          return (
            <Checkbox
              checked={allOnPage}
              indeterminate={selectedIds.length > 0 && !allOnPage}
              onChange={(e) =>
                setSelectedIds(e.target.checked ? data.items.map((n) => n.id) : [])
              }
              style={{ fontSize: 13, whiteSpace: "nowrap" }}
            >
              {data.total > data.items.length ? "全选本页" : "全选"}
            </Checkbox>
          );
        })()}
        {/* 选中有子文件夹的文件夹时：切换是否连子文件夹的笔记一起列（方便挑出直属笔记批量移走） */}
        {realFolderId != null && hasSubfolders && (
          <Segmented
            size="small"
            value={folderScope}
            onChange={(v) => changeFolderScope(v as FolderScope)}
            options={[
              { value: "all", label: "含子文件夹" },
              { value: "direct", label: "仅本级" },
            ]}
          />
        )}
        <span className="flex-1" />
        {/* 搜索：回车或点左侧放大镜搜索（原来的「搜索」按钮合进了放大镜），mic 在 suffix */}
        <Input
          className="kb-bar-search"
          placeholder="搜索笔记标题…"
          prefix={
            <Search
              size={14}
              style={{ cursor: "pointer" }}
              onClick={handleSearch}
              aria-label="搜索"
            />
          }
          suffix={
            <MicButton
              size="small"
              stripTrailingPunctuation
              onTranscribed={(text) =>
                setKeyword((prev) => (prev ? `${prev} ${text}` : text))
              }
            />
          }
          value={keyword}
          onChange={(e) => setKeyword(e.target.value)}
          onPressEnter={handleSearch}
          allowClear
        />
        {viewMode === "list" && (
          <>
        <Popover
          trigger="click"
          placement="bottomRight"
          content={
            <div className="flex flex-col gap-1.5" style={{ minWidth: 120 }}>
              {NOTES_COLUMN_KEYS.map((k) => (
                <Checkbox
                  key={k}
                  checked={!colPrefs.hidden.includes(k)}
                  onChange={(e) =>
                    useAppStore
                      .getState()
                      .setNotesListColumnHidden(k, !e.target.checked)
                  }
                >
                  {NOTES_COLUMN_LABELS[k]}
                </Checkbox>
              ))}
              <Divider style={{ margin: "4px 0" }} />
              <div className="kb-density-pick">
                <span>行距</span>
                <Segmented
                  size="small"
                  value={listDensity}
                  onChange={(v) => useAppStore.getState().setListDensity(v as ListDensity)}
                  options={LIST_DENSITY_OPTIONS.map((o) => ({
                    value: o.value,
                    label: o.label,
                    title: o.hint,
                  }))}
                />
              </div>
              <Divider style={{ margin: "4px 0" }} />
              <Checkbox
                checked={colPrefs.showHeader}
                onChange={(e) => useAppStore.getState().setNotesListShowHeader(e.target.checked)}
              >
                显示表头（可拖动列宽）
              </Checkbox>
              <Button
                size="small"
                type="link"
                style={{ padding: 0, alignSelf: "flex-start" }}
                onClick={() => useAppStore.getState().resetNotesListColumns()}
              >
                恢复默认
              </Button>
            </div>
          }
        >
          <Button type="text" className="kb-bar-btn" icon={<Columns3 size={14} />}>
            列
          </Button>
        </Popover>
            {/* 排序：custom 才启用拖拽，其他模式按对应字段后端排序（原分段控件改为下拉，与原型一致） */}
            <Dropdown
              trigger={["click"]}
              menu={{
                selectable: true,
                selectedKeys: [sortBy],
                items: [
                  { key: "default", label: "修改时间" },
                  { key: "created", label: "创建时间" },
                  { key: "title", label: "标题" },
                  { key: "custom", label: "自定义（可拖动排序）" },
                ],
                onClick: ({ key }) => setSortBy(key as "default" | "custom" | "created" | "title"),
              }}
            >
              <Button type="text" className="kb-bar-btn" icon={<ArrowDownUp size={14} />}>
                {{ default: "修改时间", created: "创建时间", title: "标题", custom: "自定义" }[sortBy]}
                <ChevronDown size={12} />
              </Button>
            </Dropdown>
          </>
        )}
        <Segmented
          value={viewMode}
          onChange={handleViewChange}
          options={[
            { value: "list", icon: <LayoutList size={14} />, title: "列表" },
            { value: "card", icon: <LayoutGrid size={14} />, title: "卡片" },
            { value: "timeline", icon: <Clock size={14} />, title: "时间线" },
          ]}
          size="small"
        />
        {data.total > 0 && (
          <Tooltip title="全部移到回收站">
            <Button type="text" className="kb-bar-btn" icon={<Archive size={14} />} onClick={handleTrashAll} />
          </Tooltip>
        )}
        {/* ?folder=uncategorized 时 folderId 也是 null，但不该套全局默认
            （用户明确在看未分类）—— 这个区分由 targetFromFolderParam 给出 */}
        <NewNoteButton
          folderId={newNoteTarget.folderId}
          useDefaults={newNoteTarget.useDefaults}
        />
      </div>

      {/* 批量工具条：仅列表视图 + 有选中时显示 */}
      {viewMode === "list" && selectedIds.length > 0 && (
        <div
          className="mb-2 flex items-center gap-2 flex-shrink-0"
          style={{
            padding: "8px 12px",
            borderRadius: 8,
            background: token.colorPrimaryBg,
            color: token.colorPrimary,
            border: `1px solid ${token.colorPrimaryBorder}`,
          }}
        >
          <span style={{ fontSize: 13 }}>已选 {selectedIds.length} 条</span>
          <Divider orientation="vertical" />
          <BatchMoveButton
            folders={folders}
            open={batchMoveOpen}
            onOpenChange={setBatchMoveOpen}
            onMove={async (folderId) => {
              try {
                const n = await noteApi.moveBatch(selectedIds, folderId);
                message.success(`已移动 ${n} 条到目标文件夹`);
                setSelectedIds([]);
                setBatchMoveOpen(false);
                await loadNotes(data.page);
                useAppStore.getState().bumpFoldersRefresh();
                // 同步刷新左侧 NotesPanel 的「未分类」/ 目标文件夹笔记列表，
                // 否则移走的笔记仍残留在左侧「未分类」下（仅右侧列表更新了）
                useAppStore.getState().bumpNotesRefresh();
              } catch (e) {
                message.error(`移动失败: ${e}`);
              }
            }}
          />
          <BatchTagButton
            noteIds={selectedIds}
            onDone={async (tagIds) => {
              try {
                const n = await noteApi.addTagsBatch(selectedIds, tagIds);
                message.success(`已添加 ${n} 条关联`);
                setSelectedIds([]);
                await loadNotes(data.page);
                useAppStore.getState().bumpTagsRefresh();
              } catch (e) {
                message.error(`打标签失败: ${e}`);
              }
            }}
          />
          <Popconfirm
            title={`确认将 ${selectedIds.length} 篇笔记移到回收站？`}
            okText="移到回收站"
            okButtonProps={{ danger: true }}
            onConfirm={async () => {
              try {
                const n = await noteApi.trashBatch(selectedIds);
                const trashedIds = selectedIds;
                notifyNotesTrashed(message, trashedIds, `已移到回收站 ${n} 篇`, () =>
                  loadNotes(data.page),
                );
                setSelectedIds([]);
                useAppStore.getState().bumpNotesRefresh();
                await loadNotes(data.page);
              } catch (e) {
                message.error(`删除失败: ${e}`);
              }
            }}
          >
            <Button size="small" danger icon={<Trash2 size={14} />}>
              删除
            </Button>
          </Popconfirm>
          <Space.Compact size="small">
            <Tooltip title="批量导出为 Markdown">
              <Button
                size="small"
                icon={<Share size={14} />}
                onClick={() => handleExportBatch(selectedIds)}
              >
                批量导出
              </Button>
            </Tooltip>
            <Dropdown
              trigger={["click"]}
              menu={{
                items: [
                  {
                    key: "md",
                    label: "批量导出为 Markdown",
                    onClick: () => void handleExportBatch(selectedIds),
                  },
                  {
                    key: "docx",
                    label: "批量导出为 Word (.docx)",
                    onClick: () => void handleExportBatchSingleFile(selectedIds, "docx"),
                  },
                  {
                    key: "html",
                    label: "批量导出为 HTML (单文件)",
                    onClick: () => void handleExportBatchSingleFile(selectedIds, "html"),
                  },
                ],
              }}
            >
              <Button size="small" icon={<ChevronDown size={12} />} title="更多导出格式" />
            </Dropdown>
          </Space.Compact>
          {(selectedIds.length === 1 || selectedIds.length === 2) && (
            <Tooltip
              title={
                selectedIds.length === 2
                  ? "并排对比所选的这两篇笔记，可逐块合并、各自保存"
                  : "对比这篇与另一篇笔记（打开后选第二篇），可逐块合并、各自保存"
              }
            >
              <Button
                size="small"
                icon={<GitCompare size={14} />}
                onClick={() =>
                  setCompareNotes({
                    first: selectedIds[0],
                    second: selectedIds.length === 2 ? selectedIds[1] : null,
                  })
                }
              >
                对比
              </Button>
            </Tooltip>
          )}
          <Button
            size="small"
            icon={<Bot size={14} />}
            onClick={async () => {
              // 找第一篇笔记的标题给新对话用作默认名
              const firstId = selectedIds[0];
              const firstTitle = data.items.find((n) => n.id === firstId)?.title;
              try {
                await startAiChatWithNotes(selectedIds, firstTitle, navigate);
              } catch (e) {
                message.error(`发起 AI 会话失败: ${e}`);
              }
            }}
          >
            发到 AI
          </Button>
          <Button size="small" onClick={() => setSelectedIds([])}>
            取消选择
          </Button>
        </div>
      )}

      {/* 列表视图：表格 + 分页条共享同一个白色卡片，短列表底下不再露出页面背景 */}
      {viewMode === "list" && (
        <>
        <div
          className="flex-1 flex flex-col min-h-0 notes-list-flat kb-surface"
          style={{
            // 卡片色而不是 colorBgContainer：暖炭下后者比页面底色还暗，卡片像陷进去
            background: "var(--kb-bg-card)",
            // v4 原型 .card：圆角 14 白卡 + 卡片投影，内边距 6 让行的悬停圆角不贴边
            borderRadius: 14,
            boxShadow: "var(--kb-shadow-card)",
            padding: 6,
            marginBottom: 16,
            overflow: "hidden",
          }}
        >
          <div className="flex-1 min-h-0 overflow-auto">
            <DndContext
              sensors={dndSensors}
              collisionDetection={closestCenter}
              onDragEnd={handleDragEnd}
            >
              <SortableContext
                items={data.items.map((n) => String(n.id))}
                strategy={verticalListSortingStrategy}
              >
                <Table
                  columns={columns}
                  dataSource={data.items}
                  rowKey="id"
                  loading={loading}
                  size="small"
                  pagination={false}
                  showHeader={colPrefs.showHeader}
                  // 表头隐藏时不能开 sticky：antd 仍会渲染一条空的吸顶占位，列表顶上多出一截空白
                  sticky={colPrefs.showHeader}
                  rowSelection={{
                    selectedRowKeys: selectedIds,
                    onChange: (keys) =>
                      setSelectedIds(keys.map((k) => Number(k))),
                    columnWidth: 40,
                  }}
                  components={{
                    header: { cell: ResizableTitle },
                    body: { row: SortableTableRow },
                  }}
                  onRow={(record) => {
                    // 右键菜单指向哪一行必须看得见：菜单弹在行外时，用户无从判断
                    // 即将操作的是哪篇笔记。与侧栏笔记树 / 任务列表同款 contextActive 观感。
                    const ctxActive = noteCtx.state.payload?.id === record.id;
                    const rowSelected = selectedIds.includes(record.id);
                    return {
                      // is-ctx-active 会清掉 td 底色好让 tr 的灰底透出来 —— 已勾选的行不能加，
                      // 否则右键会把 antd 的勾选主色底一起抹掉，等于右键时"选中状态丢了"
                      className: ctxActive && !rowSelected ? "is-ctx-active" : undefined,
                      // 已勾选行：底色照旧（主色淡底），只补一圈描边表示菜单指向它；
                      // 未勾选行：补中性灰底 + 描边。底色不用主色淡底是为了跟勾选态区分开。
                      style: ctxActive
                        ? {
                            ...(rowSelected
                              ? {}
                              : { background: token.colorFillTertiary }),
                            outline: `1px solid ${token.colorPrimary}`,
                            outlineOffset: -1,
                          }
                        : undefined,
                      onContextMenu: (e: React.MouseEvent) => {
                        e.preventDefault();
                        noteCtx.open(
                          { clientX: e.clientX, clientY: e.clientY },
                          record,
                        );
                      },
                    };
                  }}
                />
              </SortableContext>
            </DndContext>
          </div>
        </div>
        {pagerBar}
        </>
      )}

      {/* 卡片视图（虚拟滚动） */}
      {viewMode === "card" && (
        <>
          {loading ? (
            <Row gutter={[12, 12]}>
              {[1, 2, 3].map((i) => (
                <Col key={i} span={8}>
                  <Card loading style={{ height: 170 }} />
                </Col>
              ))}
            </Row>
          ) : data.items.length > 0 ? (
            <>
              <div
                ref={cardContainerRef}
                style={{
                  flex: 1,
                  minHeight: 0,
                  overflow: "auto",
                }}
              >
                <div
                  style={{
                    height: `${rowVirtualizer.getTotalSize()}px`,
                    width: "100%",
                    position: "relative",
                  }}
                >
                  {rowVirtualizer.getVirtualItems().map((virtualRow) => {
                    const row = cardRows[virtualRow.index];
                    return (
                      <div
                        key={virtualRow.key}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: "100%",
                          height: `${virtualRow.size}px`,
                          transform: `translateY(${virtualRow.start}px)`,
                        }}
                      >
                        <Row gutter={[12, 12]}>
                          {row.map((note) => (
                            <Col key={note.id} xs={24} sm={12} md={8}>
                              <Card
                                hoverable
                                size="small"
                                onClick={() => navigate(`/notes/${note.id}`)}
                                style={{
                                  height: 170,
                                  display: "flex",
                                  flexDirection: "column",
                                  borderLeft: note.is_pinned
                                    ? `3px solid ${token.colorWarning}`
                                    : undefined,
                                }}
                                styles={{
                                  body: {
                                    flex: 1,
                                    overflow: "hidden",
                                    display: "flex",
                                    flexDirection: "column",
                                    padding: "10px 12px",
                                  },
                                }}
                              >
                                {/* 上半区：左侧标题+预览文字，右侧缩略图（有图才显示） */}
                                <div
                                  style={{
                                    flex: 1,
                                    display: "flex",
                                    gap: 8,
                                    overflow: "hidden",
                                  }}
                                >
                                  <div
                                    style={{
                                      flex: 1,
                                      minWidth: 0,
                                      display: "flex",
                                      flexDirection: "column",
                                      overflow: "hidden",
                                    }}
                                  >
                                    <div className="flex items-center gap-1 mb-1">
                                      <Title
                                        level={5}
                                        ellipsis
                                        style={{ marginBottom: 0, fontSize: 13, flex: 1 }}
                                      >
                                        {note.title}
                                      </Title>
                                      <NoteDecorators note={note} warningColor={token.colorWarning} />
                                    </div>
                                    <Paragraph
                                      type="secondary"
                                      ellipsis={{ rows: 3 }}
                                      style={{ fontSize: 11, flex: 1, marginBottom: 0 }}
                                    >
                                      {notePreviews.get(note.id) || "暂无内容"}
                                    </Paragraph>
                                  </div>
                                  {noteThumbs.get(note.id) && (
                                    <NoteCardThumb src={noteThumbs.get(note.id)!} />
                                  )}
                                </div>
                                <div className="flex items-center justify-between mt-1.5">
                                  <Text type="secondary" style={{ fontSize: 10 }}>
                                    {relativeTime(note.updated_at)}
                                    {note.word_count > 0 && ` · ${note.word_count} 字`}
                                  </Text>
                                  <Space size={0}>
                                    <Dropdown
                                      trigger={["click"]}
                                      menu={{
                                        items: [
                                          {
                                            key: "md",
                                            label: "导出为 Markdown",
                                            onClick: () => void handleExport(note),
                                          },
                                          {
                                            key: "docx",
                                            label: "导出为 Word (.docx)",
                                            onClick: () => void handleExportWordSingle(note),
                                          },
                                          {
                                            key: "html",
                                            label: "导出为 HTML (单文件)",
                                            onClick: () => void handleExportHtmlSingle(note),
                                          },
                                        ],
                                      }}
                                    >
                                      <Tooltip title="导出">
                                        <Button
                                          type="text"
                                          size="small"
                                          icon={<Share size={11} />}
                                          onClick={(e) => e.stopPropagation()}
                                          style={{ height: 20, width: 20, padding: 0 }}
                                        />
                                      </Tooltip>
                                    </Dropdown>
                                    <Popconfirm
                                      title="确认删除？"
                                      onConfirm={(e) => {
                                        e?.stopPropagation();
                                        handleDelete(note.id);
                                      }}
                                    >
                                      <Tooltip title="删除">
                                        <Button
                                          type="text"
                                          danger
                                          size="small"
                                          icon={<Trash2 size={11} />}
                                          onClick={(e) => e.stopPropagation()}
                                          style={{ height: 20, width: 20, padding: 0 }}
                                        />
                                      </Tooltip>
                                    </Popconfirm>
                                  </Space>
                                </div>
                              </Card>
                            </Col>
                          ))}
                        </Row>
                      </div>
                    );
                  })}
                </div>
              </div>

              {pagerBar}
            </>
          ) : (
            <EmptyState
              description="暂无笔记"
              actionText="创建第一篇笔记"
              onAction={() =>
                createBlankAndOpen(newNoteTarget.folderId, navigate, {
                  useDefaults: newNoteTarget.useDefaults,
                })
              }
            />
          )}
        </>
      )}

      {/* 时间线视图 */}
      {viewMode === "timeline" && (
        <>
          {loading ? (
            <Card loading style={{ height: 200 }} />
          ) : data.items.length > 0 ? (
            <>
            <div className="pl-2 flex-1 min-h-0 overflow-auto">
              {Array.from(dateGroups.entries()).map(([date, notes]) => (
                <div key={date} className="mb-5">
                  <div
                    className="flex items-center gap-2 mb-2 pb-1"
                    style={{
                      borderBottom: `1px solid ${token.colorBorderSecondary}`,
                    }}
                  >
                    <Calendar size={13} style={{ color: token.colorPrimary }} />
                    <Text strong style={{ fontSize: 13, color: token.colorPrimary }}>
                      {formatDateLabel(date)}
                    </Text>
                    <Text type="secondary" style={{ fontSize: 11 }}>
                      {notes.length} 篇
                    </Text>
                  </div>
                  <Timeline
                    items={notes.map((note) => ({
                      color: note.is_pinned ? "gold" : note.is_daily ? "blue" : "gray",
                      children: (
                        <div
                          className="cursor-pointer group -mt-0.5"
                          onClick={() => navigate(`/notes/${note.id}`)}
                        >
                          <div className="flex items-center gap-1.5">
                            <Text
                              style={{ fontSize: 13 }}
                              className="group-hover:text-[var(--kb-primary)] transition-colors"
                            >
                              {note.title}
                            </Text>
                            <NoteDecorators note={note} warningColor={token.colorWarning} />
                            <Text
                              type="secondary"
                              style={{ fontSize: 10, marginLeft: "auto" }}
                            >
                              {note.updated_at.slice(11, 16)}
                            </Text>
                          </div>
                          {note.content && (
                            <Paragraph
                              type="secondary"
                              ellipsis={{ rows: 1 }}
                              style={{
                                fontSize: 11,
                                marginBottom: 0,
                                marginTop: 2,
                              }}
                            >
                              {(notePreviews.get(note.id) ?? "").slice(0, 100)}
                            </Paragraph>
                          )}
                        </div>
                      ),
                    }))}
                  />
                </div>
              ))}
            </div>
            {pagerBar}
            </>
          ) : (
            <EmptyState
              description="暂无笔记"
              actionText="创建第一篇笔记"
              onAction={() =>
                createBlankAndOpen(newNoteTarget.folderId, navigate, {
                  useDefaults: newNoteTarget.useDefaults,
                })
              }
            />
          )}
        </>
      )}

      {/* "新建笔记"入口已统一到 NewNoteButton 分段按钮 */}

      {/* 列表行右键菜单（list 视图） */}
      <ContextMenuOverlay
        open={!!noteCtx.state.payload}
        x={noteCtx.state.x}
        y={noteCtx.state.y}
        items={noteCtxMenuItems}
        onClose={noteCtx.close}
      />

      {/* 重命名弹窗 */}
      <Modal
        title="重命名笔记"
        open={!!renameTarget}
        onOk={handleRenameSubmit}
        onCancel={() => setRenameTarget(null)}
        okText="确定"
        cancelText="取消"
        destroyOnClose
      >
        <Input
          value={renameValue}
          onChange={(e) => setRenameValue(e.target.value)}
          onPressEnter={handleRenameSubmit}
          placeholder="新标题"
          autoFocus
        />
      </Modal>

      {/* 「对比」合并视图：选 1 篇→弹选择器选第二篇；选 2 篇→直接对比 */}
      <NoteComparePicker
        firstNoteId={compareNotes?.first ?? null}
        secondNoteId={compareNotes?.second ?? null}
        onClose={() => setCompareNotes(null)}
      />
    </div>
  );
}

// ─── 移动端 Wrapper（T-M008 二期）───────────────────
import { useIsMobile } from "@/hooks/useIsMobile";
import { MobileNotes } from "./MobileNotes";

export default function NoteListPage() {
  const isMobile = useIsMobile();
  return isMobile ? <MobileNotes /> : <DesktopNoteListPage />;
}
