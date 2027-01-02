import { lazy, Suspense, useEffect, useState, useCallback, useRef } from "react";
import { useLocation, useNavigate, useParams, useSearchParams } from "react-router-dom";
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  Baseline,
  Bold,
  ChevronLeft,
  CirclePlus,
  CodeXml,
  Copy,
  Ellipsis,
  EyeOff,
  FileText,
  Folder as FolderIcon,
  FolderInput,
  Heading,
  Highlighter,
  History,
  ListTree,
  Network,
  Presentation,
  Image as ImageIcon,
  Italic,
  KeyboardOff,
  Link,
  List,
  ListChecks,
  Lock,
  Pin,
  Redo2,
  Search,
  Share2,
  Sparkles,
  Trash2,
  Undo2,
} from "lucide-react";
import { Modal, message } from "antd";
import { writeText as writeClipboardText } from "@tauri-apps/plugin-clipboard-manager";
import { aiChatApi, attachmentApi, folderApi, imageApi, linkApi, noteApi, tagApi, trashApi, vaultApi, videoApi } from "@/lib/api";
import { useVaultGate } from "@/components/vault/useVaultGate";
import { ENCRYPT_SCOPE_NOTICE } from "@/components/vault/encryptNotice";
import { useAppStore } from "@/store";
import type { Folder, Note, Tag } from "@/types";
import { useKeyboardInset } from "@/hooks/useKeyboardInset";
import { useSwipeNoteNav, type SwipeDir } from "@/hooks/useSwipeNoteNav";
import { getNeighbors, isSwipeNavEnabled, type Neighbors } from "@/lib/noteSequence";
import { resolveNoteTitle } from "@/lib/noteTitle";
import { fileToBase64 } from "@/lib/quickNote";
import { toKbAsset, toKbAssetHref } from "@/lib/assetUrl";
import { SUPPORTED_PROVIDERS } from "@/components/editor/embedVideoProviders";
import { TiptapEditor } from "@/components/editor/TiptapEditor";
import { insertBlockNodes } from "@/components/editor/insertBlockNodes";
import { ActionSheet, type ActionSheetItem } from "@/components/mobile/ActionSheet";
import { EditorInsertSheet } from "@/components/mobile/EditorInsertSheet";
import { FolderPickerSheet } from "@/components/mobile/FolderPickerSheet";
import { MSheet } from "@/components/mobile/MSheet";
import { TextPromptModal } from "@/components/mobile/TextPromptModal";
import { NoteOutlineSheet } from "@/components/mobile/NoteOutlineSheet";
import { NoteHistorySheet } from "@/components/mobile/NoteHistorySheet";
import { NoteTagsSheet } from "@/components/mobile/NoteTagsSheet";
import { LinkBadge, MSwitch } from "@/components/mobile/primitives";
import { SlideshowView } from "@/components/notes/SlideshowView";

// 思维导图依赖 markmap，体积不小：用到才加载（同 PC）
const MobileMindMap = lazy(() => import("@/components/mobile/MobileMindMap").then((m) => ({ default: m.MobileMindMap })));

/**
 * 移动端笔记编辑页（v4 原型第 04 / 06 屏；功能底稿 docs/tasks/mobile-v4-feature-inventory.md）
 *
 * 路由：/notes/:id —— isMobile=true 时由 wrapper 加载；fixed 全屏盖住底部 Tab。
 *
 * 正文改用与 PC 同一套富文本编辑器 TiptapEditor（原来是纯文本框编辑 Markdown 源码）：
 * - 存储格式不变：TiptapEditor 读写的同样是 Markdown，两端互相打开不会变样
 * - PC 的整排工具栏在手机上放不下 → hideToolbar，改用贴在键盘上方的格式条（拿 editor 实例直接下命令）
 * - 「…」里保留「源码模式」开关 = 原来的文本框：富文本在个别输入法下出问题时，用户仍能继续写
 * - 加密笔记手机端解不了密，拿到的是占位内容 → 只读，防止把占位内容存回去
 *
 * 自动保存：停止输入 1.2s 后保存；返回按钮立即落盘；离开页面（手势返回等）兜底保存。
 *
 * 阅读模式下左右滑切换上一篇 / 下一篇（编辑模式不响应，防止打字时误切）：
 * 顺序见 lib/noteSequence，手势判定见 hooks/useSwipeNoteNav。切换用 replace，返回键直接回列表。
 */

const AUTOSAVE_DELAY_MS = 1200;
/** 保存成功后「已保存」提示的可见时长 */
const SAVED_TOAST_MS = 2500;

/**
 * 顶栏状态机：
 * - idle:   「● 已保存」（原型常驻）
 * - dirty:  刚输入、还在 debounce —— 「● 未保存」（灰点），不报假状态
 * - saving: 正在写后端 —— 「保存中…」
 * - saved:  刚刚保存成功 —— 「已保存」，SAVED_TOAST_MS 后自动归 idle
 */
type SaveStatus = "idle" | "dirty" | "saving" | "saved";

const SOURCE_MODE_KEY = "kb-mobile-source-mode";

function findPath(list: Folder[], id: number, trail: Folder[] = []): Folder[] | null {
  for (const f of list) {
    const next = [...trail, f];
    if (f.id === id) return next;
    if (f.children?.length) {
      const hit = findPath(f.children, id, next);
      if (hit) return hit;
    }
  }
  return null;
}

export function MobileNoteEditor() {
  const navigate = useNavigate();
  const location = useLocation();
  const { id: idParam } = useParams<{ id: string }>();
  const noteId = Number(idParam);
  // 从搜索结果进来会带 ?q=：交给编辑器自动展开查找条并定位到第一处命中（同 PC）
  const [searchParams] = useSearchParams();
  const initialSearch = (searchParams.get("q") ?? "").trim() || undefined;
  const keyboardInset = useKeyboardInset(); // 键盘弹出时整列顶到键盘上方

  const [note, setNote] = useState<Note | null>(null);
  const [title, setTitle] = useState("");
  /** 交给编辑器的初始内容：只在加载、切换源码模式时更新；打字时不回灌，免得光标跳动 */
  const [editorSeed, setEditorSeed] = useState("");
  const [seedKey, setSeedKey] = useState(0);
  const [sourceText, setSourceText] = useState("");
  const [status, setStatus] = useState<SaveStatus>("idle");
  const [readingMode, setReadingMode] = useState(false);
  const [sourceMode, setSourceMode] = useState(() => localStorage.getItem(SOURCE_MODE_KEY) === "1");
  const [askingAi, setAskingAi] = useState(false);
  const [words, setWords] = useState(0);
  const [backlinks, setBacklinks] = useState(0);
  /** 链出数（「…」面板头部「链出 N · 链入 N」，同原型 06） */
  const [outlinks, setOutlinks] = useState(0);
  /** 阅读时长（分钟），编辑器统计回调给的 */
  const [readMin, setReadMin] = useState(0);
  const [tags, setTags] = useState<Tag[]>([]);
  const [folders, setFolders] = useState<Folder[]>([]);
  const [moreOpen, setMoreOpen] = useState(false);
  const [moveOpen, setMoveOpen] = useState(false);
  const [insertOpen, setInsertOpen] = useState(false);
  /** 格式条上方的文字颜色条 */
  const [colorBarOpen, setColorBarOpen] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const [outlineOpen, setOutlineOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [tagsOpen, setTagsOpen] = useState(false);
  const [mindMapOpen, setMindMapOpen] = useState(false);
  /** 打开导图时直接进编辑（「新建思维导图」跳过来） */
  const [mindMapEditDefault, setMindMapEditDefault] = useState(false);
  /** 导图里改过正文：关闭时要把新正文重灌进编辑器 / 源码框 */
  const mindMapChangedRef = useRef(false);
  const [slideshowOpen, setSlideshowOpen] = useState(false);
  /** 插入链接的输入框（选中了文字 = 给文字加链接；没选 = 把网址本身插进去） */
  const [linkPromptOpen, setLinkPromptOpen] = useState(false);
  /** 「网络视频」链接输入框：斜杠清单的同名项通过 requestEmbedUrl 等这个框的结果 */
  const [embedPromptOpen, setEmbedPromptOpen] = useState(false);
  const embedResolverRef = useRef<((url: string | null) => void) | null>(null);
  /** 交给编辑器的「打开查找条」信号，seq 自增一次就打开一次 */
  const [searchReq, setSearchReq] = useState<{ seq: number; replace: boolean } | undefined>(undefined);
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const [editor, setEditor] = useState<any | null>(null);
  const [, forceRender] = useState(0);

  // 键盘弹起 / 切回 App 后把光标滚回可视区：键盘高度变化时整列会被 paddingBottom 压矮，
  // ProseMirror 不会自己重新滚，正在编辑的那行（尤其表格尾部）就被压到键盘后面（用户反馈）
  const prevInsetRef = useRef(0);
  useEffect(() => {
    const prev = prevInsetRef.current;
    prevInsetRef.current = keyboardInset;
    if (!editor || editor.isDestroyed || keyboardInset <= prev || !editor.isFocused) return;
    // 等布局按新的 paddingBottom 重排后再滚
    const id = requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (!editor.isDestroyed && editor.isFocused) editor.commands.scrollIntoView();
      }),
    );
    return () => cancelAnimationFrame(id);
  }, [keyboardInset, editor]);
  useEffect(() => {
    if (!editor) return;
    let timer: number | null = null;
    const onVis = () => {
      if (document.visibilityState !== "visible") return;
      // 切回来时键盘可能已经在（inset 没变就不会触发上面那条），稍等系统恢复完视口再滚一次
      if (timer) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        if (!editor.isDestroyed && editor.isFocused) editor.commands.scrollIntoView();
      }, 350);
    };
    document.addEventListener("visibilitychange", onVis);
    return () => {
      document.removeEventListener("visibilitychange", onVis);
      if (timer) window.clearTimeout(timer);
    };
  }, [editor]);

  const dirtyRef = useRef(false);
  const saveTimerRef = useRef<number | null>(null);
  const savedHideTimerRef = useRef<number | null>(null);
  const imageInputRef = useRef<HTMLInputElement | null>(null);
  const cameraInputRef = useRef<HTMLInputElement | null>(null);
  const videoInputRef = useRef<HTMLInputElement | null>(null);
  const attachInputRef = useRef<HTMLInputElement | null>(null);
  /** title / content 的 ref 镜像：doSave 直接读最新值，避开 setState 还没生效的闭包陷阱 */
  const titleRef = useRef("");
  const contentRef = useRef("");
  const noteRef = useRef<Note | null>(null);
  const mainRef = useRef<HTMLElement | null>(null);
  /** 上一篇 / 下一篇（阅读模式左右滑用） */
  const [neighbors, setNeighbors] = useState<Neighbors>({ prev: null, next: null, search: "" });

  // 加密笔记且保险库锁着：只读 + 显示「解锁查看」。解锁后和普通笔记一样编辑，保存时后端自动重新加密
  const [encLocked, setEncLocked] = useState(false);
  const encLockedRef = useRef(false);
  const vaultGate = useVaultGate();
  const readOnly = encLocked;

  const load = useCallback(async () => {
    if (!noteId || Number.isNaN(noteId)) return;
    try {
      let n = await noteApi.get(noteId);
      let locked = false;
      if (n.is_encrypted) {
        try {
          n = { ...n, content: await vaultApi.decryptNote(n.id) };
        } catch {
          locked = true;
        }
      }
      encLockedRef.current = locked;
      setEncLocked(locked);
      // 白板也是一条笔记，但 content 是 Excalidraw JSON：交给富文本编辑器会显示成一坨 JSON，
      // 用户一改就被自动保存覆盖掉整块画布。同 PC 编辑器，在入口统一改道到白板页（列表 / 搜索 / 双链等入口都走这里）
      if (n.note_type === "whiteboard") {
        navigate(`/whiteboard/${noteId}`, { replace: true });
        return;
      }
      setNote(n);
      noteRef.current = n;
      setTitle(n.title);
      setEditorSeed(n.content || "");
      setSeedKey((k) => k + 1);
      setSourceText(n.content || "");
      titleRef.current = n.title;
      contentRef.current = n.content || "";
      dirtyRef.current = false;
      setStatus("idle");
      setWords(n.word_count);
      if (locked) setReadingMode(true);
    } catch (e) {
      message.error(`加载笔记失败: ${e}`);
    }
    // 链入数 / 标签 / 文件夹树：附属信息，失败不影响编辑
    // 出链 + 入链一次取齐（同 PC 编辑器底部链接状态条），口径与入链列表一致
    linkApi
      .getLinkSummary(noteId)
      .then((s) => {
        setBacklinks(s.incoming.length);
        setOutlinks(s.outgoing.length);
      })
      .catch(() => {});
    tagApi.getNoteTags(noteId).then(setTags).catch(() => {});
    folderApi.list().then(setFolders).catch(() => {});
  }, [noteId]);

  useEffect(() => {
    void load();
  }, [load]);

  // 格式条要显示「当前是否加粗 / 列表」等高亮：编辑器每次事务后重绘一次
  useEffect(() => {
    if (!editor) return;
    const onTx = () => forceRender((n) => n + 1);
    editor.on("transaction", onTx);
    return () => editor.off("transaction", onTx);
  }, [editor]);

  const doSave = useCallback(async () => {
    const n = noteRef.current;
    if (!n || !dirtyRef.current || encLockedRef.current) return;
    setStatus("saving");
    try {
      await noteApi.update(n.id, {
        // 标题空时按正文首行 / 时间兜底，与桌面端一致，避免库里存成空标题
        title: resolveNoteTitle(titleRef.current, contentRef.current),
        content: contentRef.current,
        folder_id: n.folder_id,
      });
      dirtyRef.current = false;
      setStatus("saved");
      if (savedHideTimerRef.current) window.clearTimeout(savedHideTimerRef.current);
      savedHideTimerRef.current = window.setTimeout(() => {
        // 期间又改了就保留 dirty / saving
        setStatus((s) => (s === "saved" ? "idle" : s));
      }, SAVED_TOAST_MS);
    } catch (e) {
      message.error(`保存失败: ${e}`);
      setStatus("idle");
    }
  }, []);

  function scheduleSave() {
    dirtyRef.current = true;
    setStatus("dirty");
    if (savedHideTimerRef.current) {
      window.clearTimeout(savedHideTimerRef.current);
      savedHideTimerRef.current = null;
    }
    if (saveTimerRef.current) window.clearTimeout(saveTimerRef.current);
    saveTimerRef.current = window.setTimeout(() => void doSave(), AUTOSAVE_DELAY_MS);
  }

  /** 立即落盘（返回、跳走、问 AI 前都要先调） */
  async function flush() {
    if (saveTimerRef.current) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    if (dirtyRef.current) await doSave();
  }

  /** 返回：用户回到列表前必须落盘，否则列表还是旧数据 */
  async function flushAndExit() {
    if (savedHideTimerRef.current) {
      window.clearTimeout(savedHideTimerRef.current);
      savedHideTimerRef.current = null;
    }
    await flush();
    useAppStore.getState().bumpNotesRefresh();
    navigate(-1);
  }

  // 离开页面（手势返回等非按钮路径）兜底保存
  useEffect(() => {
    return () => {
      if (saveTimerRef.current) window.clearTimeout(saveTimerRef.current);
      if (savedHideTimerRef.current) window.clearTimeout(savedHideTimerRef.current);
      if (dirtyRef.current) {
        void doSave().then(() => useAppStore.getState().bumpNotesRefresh());
      } else {
        useAppStore.getState().bumpNotesRefresh();
      }
    };
  }, [doSave]);

  /** 加密 / 取消加密这篇（同电脑端）：先确保保险库解锁，开关前先落盘未保存的内容 */
  async function toggleEncrypt() {
    const n = noteRef.current;
    if (!n) return;
    setMoreOpen(false);
    if (!(await vaultGate.ensureUnlocked())) return;
    const wasEncrypted = n.is_encrypted;
    Modal.confirm({
      title: wasEncrypted ? "取消加密？" : "加密这篇笔记？",
      content: wasEncrypted
        ? "正文将还原成普通笔记，可被搜索和 AI 读取。"
        : ENCRYPT_SCOPE_NOTICE,
      okText: wasEncrypted ? "取消加密" : "加密",
      cancelText: "取消",
      centered: true,
      onOk: async () => {
        try {
          await flush();
          if (wasEncrypted) await vaultApi.disableEncrypt(n.id);
          else await vaultApi.encryptNote(n.id);
          message.success(wasEncrypted ? "已取消加密" : "已加密");
          await load();
        } catch (e) {
          message.error(String(e));
        }
      },
    });
  }

  async function togglePin() {
    const n = noteRef.current;
    if (!n) return;
    try {
      const next = await noteApi.togglePin(n.id);
      const updated = { ...n, is_pinned: next };
      setNote(updated);
      noteRef.current = updated;
      message.success(next ? "已置顶" : "已取消置顶");
    } catch (e) {
      message.error(`切换置顶失败: ${e}`);
    }
  }

  async function toggleHidden() {
    const n = noteRef.current;
    if (!n) return;
    try {
      await noteApi.setHidden(n.id, !n.is_hidden);
      const updated = { ...n, is_hidden: !n.is_hidden };
      setNote(updated);
      noteRef.current = updated;
      message.success(updated.is_hidden ? "已隐藏，可在「隐藏笔记」里找到" : "已取消隐藏");
    } catch (e) {
      message.error(`操作失败: ${e}`);
    }
  }

  async function moveTo(folderId: number | null) {
    const n = noteRef.current;
    if (!n) return;
    try {
      await flush();
      await noteApi.moveToFolder(n.id, folderId);
      const updated = { ...n, folder_id: folderId };
      setNote(updated);
      noteRef.current = updated;
      message.success("已移动");
    } catch (e) {
      message.error(`移动失败: ${e}`);
    }
  }

  async function deleteNote() {
    const n = noteRef.current;
    if (!n) return;
    try {
      // 删之前先把当前编辑落盘，回收站里还原出来是最新内容
      await flush();
      await trashApi.softDelete(n.id);
      dirtyRef.current = false;
      message.success("已移到回收站");
      useAppStore.getState().bumpNotesRefresh();
      navigate(-1);
    } catch (e) {
      message.error(String(e));
    }
  }

  /** 走 clipboard-manager 插件：整篇正文这类长文本在 WebView 的 navigator.clipboard 上不稳（同关于页） */
  function copyText(text: string, ok: string) {
    writeClipboardText(text)
      .then(() => message.success(ok))
      .catch((e) => message.error(`复制失败: ${e}`));
  }

  /** 切源码模式：两边的内容互相交接，确保切换前后正文一致 */
  function setSource(on: boolean) {
    if (on === sourceMode) return;
    if (on) {
      setSourceText(contentRef.current);
    } else {
      setEditorSeed(contentRef.current);
      setSeedKey((k) => k + 1);
    }
    setSourceMode(on);
    localStorage.setItem(SOURCE_MODE_KEY, on ? "1" : "0");
  }

  /**
   * 「针对本笔记问 AI」：先落盘，再新建 AI 对话并挂上本笔记，跳到聊天页。
   * 后端每次 sendMessage 会按 attached_note_ids 拉笔记拼进上下文。
   */
  async function askAiAboutNote() {
    const n = noteRef.current;
    if (!n || askingAi) return;
    setAskingAi(true);
    try {
      await flush();
      const convTitle = (titleRef.current || "未命名笔记").slice(0, 30);
      const conv = await aiChatApi.createConversation(`关于：${convTitle}`);
      await aiChatApi.setAttachedNotes(conv.id, [n.id]);
      useAppStore.getState().bumpNotesRefresh();
      navigate(`/ai-chat/${conv.id}`);
    } catch (e) {
      message.error(`创建 AI 对话失败: ${e}`);
      setAskingAi(false);
    }
  }

  /** 正文里的双链：有 id 直接跳；没有 id 按标题搜索（与 PC 的兜底同向） */
  async function openWikiLink(linkTitle: string, id?: number) {
    await flush();
    if (id) navigate(`/notes/${id}`);
    else navigate(`/search?q=${encodeURIComponent(linkTitle)}`);
  }

  /**
   * 插图片：安卓的系统文件对话框返回 content:// 地址，按路径保存会失败，
   * 所以用 <input type=file> 读出内容，走 imageApi.save（PC 粘贴图片也是这条路）
   */
  async function insertImages(files: FileList | null) {
    const n = noteRef.current;
    if (!files || !n || !editor) return;
    // 先全部落盘再一次性插入：逐张 insertContent 会让后一张顶掉前一张（见 insertBlockNodes）
    const nodes = [];
    for (const file of Array.from(files)) {
      try {
        const base64 = await fileToBase64(file);
        const rel = await imageApi.save(n.id, file.name, base64);
        nodes.push({ type: "imageResize", attrs: { src: toKbAsset(rel) } });
      } catch (e) {
        message.error(`图片插入失败: ${e}`);
      }
    }
    insertBlockNodes(editor, nodes);
    if (imageInputRef.current) imageInputRef.current.value = "";
    if (cameraInputRef.current) cameraInputRef.current.value = "";
  }

  /** 插本地视频：同插图的理由不走文件对话框；视频大，按字节直传（PC 粘贴视频也是 videoApi.save） */
  async function insertVideos(files: FileList | null) {
    const n = noteRef.current;
    if (!files || !n || !editor) return;
    const nodes = [];
    for (const file of Array.from(files)) {
      try {
        const rel = await videoApi.save(n.id, file.name, new Uint8Array(await file.arrayBuffer()));
        nodes.push({ type: "video", attrs: { src: toKbAsset(rel), id: Math.random().toString(36).slice(2, 10) } });
      } catch (e) {
        message.error(`视频插入失败: ${e}`);
      }
    }
    insertBlockNodes(editor, nodes);
    if (videoInputRef.current) videoInputRef.current.value = "";
  }

  /** 插附件：渲染成「📎 文件名 (大小)」链接，与 PC 工具栏「插入附件」同款，markdown 两端一致 */
  async function insertAttachments(files: FileList | null) {
    const n = noteRef.current;
    if (!files || !n || !editor) return;
    const nodes: Array<{ type: "text"; text: string; marks?: Array<{ type: "link"; attrs: { href: string } }> }> = [];
    for (const file of Array.from(files)) {
      try {
        const info = await attachmentApi.save(n.id, file.name, await fileToBase64(file));
        nodes.push({ type: "text", text: `📎 ${info.fileName} (${formatSize(info.size)})`, marks: [{ type: "link", attrs: { href: toKbAssetHref(info.path) } }] });
        nodes.push({ type: "text", text: "\n" });
      } catch (e) {
        message.error(`附件插入失败: ${e}`);
      }
    }
    if (nodes.length > 0) editor.chain().focus().insertContent(nodes).run();
    if (attachInputRef.current) attachInputRef.current.value = "";
  }

  /** 插链接：选中了文字就给它加链接，没选就把网址本身作为链接文字插进去 */
  function insertLink(raw: string) {
    if (!editor) return;
    const href = /^[a-z][a-z0-9+.-]*:/i.test(raw) ? raw : `https://${raw}`;
    const { from, to } = editor.state.selection;
    if (from === to) {
      editor.chain().focus().insertContent({ type: "text", text: raw, marks: [{ type: "link", attrs: { href } }] }).insertContent(" ").run();
    } else {
      editor.chain().focus().extendMarkRange("link").setLink({ href }).run();
    }
  }

  /** 斜杠清单「网络视频」项要的链接输入：弹框，用户确认 / 取消后把结果交回给它 */
  const requestEmbedUrl = useCallback(
    () =>
      new Promise<string | null>((resolve) => {
        embedResolverRef.current = resolve;
        setEmbedPromptOpen(true);
      }),
    [],
  );
  function settleEmbed(url: string | null) {
    const fn = embedResolverRef.current;
    embedResolverRef.current = null;
    fn?.(url);
  }

  /** 「更多 → 查找替换」：阅读模式只能查找（编辑器内部会隐藏替换行） */
  function openFind() {
    if (sourceMode) {
      message.info("源码模式下不支持查找替换，先在「更多」里关掉源码模式");
      return;
    }
    setSearchReq((r) => ({ seq: (r?.seq ?? 0) + 1, replace: true }));
  }

  /** 「插入」按钮：先让编辑器失焦收起键盘，面板才不会被键盘顶着；选区仍保留，插入时 focus() 会还原光标 */
  function openInsert() {
    editor?.commands.blur();
    setInsertOpen(true);
  }

  /** 大纲读的是编辑器里的标题节点；源码模式没有编辑器实例 */
  function openOutline() {
    if (sourceMode && !readOnly) {
      message.info("源码模式下没有大纲，先在「更多」里关掉源码模式");
      return;
    }
    setOutlineOpen(true);
  }

  /** 历史版本：先落盘（同 PC），否则恢复会冲掉没存的内容、手动存档也存不到最新 */
  async function openHistory() {
    if (note?.is_encrypted) {
      message.info("加密笔记不保留历史版本");
      return;
    }
    await flush();
    setHistoryOpen(true);
  }

  /** 恢复历史版本后：后端已写库，这里重灌编辑器 / 源码框，并清掉 dirty 防止旧内容被自动保存写回去 */
  function applyRestored(content: string) {
    if (saveTimerRef.current) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    dirtyRef.current = false;
    contentRef.current = content;
    if (noteRef.current) noteRef.current = { ...noteRef.current, content };
    setEditorSeed(content);
    setSeedKey((k) => k + 1);
    setSourceText(content);
    setStatus("idle");
  }

  /** 思维导图 / 演示都基于当前正文；先收起键盘 */
  function openViewer(kind: "mindmap" | "slideshow") {
    editor?.commands.blur();
    if (kind === "mindmap") {
      setMindMapEditDefault(false);
      setMindMapOpen(true);
    } else setSlideshowOpen(true);
  }

  /** 关导图：导图里改过正文的话，编辑器 / 源码框还是打开前的内容，按新正文重灌一次 */
  function closeMindMap() {
    setMindMapOpen(false);
    if (!mindMapChangedRef.current) return;
    mindMapChangedRef.current = false;
    if (sourceMode) {
      setSourceText(contentRef.current);
    } else {
      setEditorSeed(contentRef.current);
      setSeedKey((k) => k + 1);
    }
  }

  // 「新建思维导图」跳过来：笔记加载好后直接打开导图并进编辑；用完清掉路由 state，
  // 免得前进后退回到这篇又自动弹出（同 PC 编辑页）
  useEffect(() => {
    if (!note || note.id !== noteId) return;
    const st = location.state as { openMindMap?: string } | null;
    if (st?.openMindMap !== "edit") return;
    setReadingMode(false);
    setMindMapEditDefault(true);
    setMindMapOpen(true);
    navigate(location.pathname + location.search, { replace: true, state: null });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note]);

  // ─── 阅读模式左右滑切篇 ───
  const swipeEnabled = isSwipeNavEnabled() && (readingMode || readOnly) && !!note;
  useEffect(() => {
    if (!swipeEnabled || !note) {
      setNeighbors({ prev: null, next: null, search: "" });
      return;
    }
    let alive = true;
    getNeighbors(note)
      .then((n) => alive && setNeighbors(n))
      .catch(() => alive && setNeighbors({ prev: null, next: null, search: "" }));
    return () => {
      alive = false;
    };
    // 只在换篇 / 开关变化时重算；同一篇里置顶、改标题不重算
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [note?.id, swipeEnabled]);

  // 换篇后回到顶部（组件不重建，滚动位置会沿用上一篇的）
  useEffect(() => {
    if (mainRef.current) mainRef.current.scrollTop = 0;
  }, [note?.id]);

  const goNeighbor = useCallback(
    async (dir: SwipeDir) => {
      const target = dir === "next" ? neighbors.next : neighbors.prev;
      if (!target) return;
      await flush();
      // replace：连续滑过好几篇，返回仍是一步回到列表
      navigate(`/notes/${target.id}${neighbors.search}`, { replace: true });
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [neighbors, navigate],
  );

  const swipe = useSwipeNoteNav(mainRef, {
    enabled: swipeEnabled,
    hasPrev: !!neighbors.prev,
    hasNext: !!neighbors.next,
    onSwipe: (dir) => void goNeighbor(dir),
    onEdge: (dir) => message.info(dir === "next" ? "已经是最后一篇" : "已经是第一篇"),
    resetKey: note?.id,
  });

  if (Number.isNaN(noteId)) {
    return <div className="m-t-meta p-4 text-center">笔记 ID 无效</div>;
  }

  const folderPath = note?.folder_id != null ? findPath(folders, note.folder_id) : null;
  const folderLabel = note?.is_daily ? "日记" : folderPath ? folderPath.map((f) => f.name).join(" / ") : "未分类";
  const showFormatBar = !readingMode && !readOnly && !sourceMode && !!editor;

  const moreItems: ActionSheetItem[] = [
    {
      key: "source",
      label: "源码模式",
      icon: <CodeXml size={20} />,
      extra: <MSwitch on={sourceMode} />,
      onClick: () => (readOnly ? message.info("先解锁这篇加密笔记") : setSource(!sourceMode)),
    },
    { key: "move", label: "移动到…", icon: <FolderInput size={20} />, onClick: () => setMoveOpen(true) },
    { key: "share", label: "导出 / 分享", icon: <Share2 size={20} />, extra: "Markdown · 纯文本", onClick: () => void flush().then(() => setShareOpen(true)) },
    { key: "wiki", label: "复制 wiki 链接", icon: <Link size={20} />, onClick: () => copyText(`[[${titleRef.current}]]`, "已复制 wiki 链接") },
    { key: "copy-id", label: "复制笔记 ID", icon: <Copy size={20} />, onClick: () => copyText(String(noteId), `已复制 ID：${noteId}`) },
    { key: "delete", label: "删除笔记", icon: <Trash2 size={20} />, danger: true, onClick: () => void deleteNote() },
  ];

  return (
    <div
      className="fixed inset-0 z-50 flex flex-col"
      style={{ background: "var(--m-surface)", paddingTop: "var(--kb-safe-top)", paddingBottom: keyboardInset }}
    >
      {/* 顶栏：返回 · 保存状态 · 编辑/阅读 · 问 AI · 更多 */}
      <header className="flex h-12 shrink-0 items-center pl-1 pr-1.5">
        <button type="button" onClick={() => void flushAndExit()} aria-label="返回" className="m-icon-btn">
          <ChevronLeft size={24} />
        </button>
        <SaveBadge status={status} />
        <div className="flex-1" />
        {!readOnly && (
          <div className="flex rounded-[var(--m-r-l)] p-0.5" style={{ background: "var(--m-well)" }} role="tablist" aria-label="编辑或阅读">
            {[
              { key: false, label: "编辑" },
              { key: true, label: "阅读" },
            ].map((o) => (
              <button
                key={o.label}
                type="button"
                role="tab"
                aria-selected={readingMode === o.key}
                onClick={() => setReadingMode(o.key)}
                className="m-tapx h-[30px] rounded-[var(--m-r-m)] px-3 text-[13px]"
                style={readingMode === o.key ? { background: "var(--m-surface)", color: "var(--m-ink)", fontWeight: 700 } : { color: "var(--m-ink3)" }}
              >
                {o.label}
              </button>
            ))}
          </div>
        )}
        <button type="button" aria-label="针对本笔记问 AI" disabled={askingAi} onClick={() => void askAiAboutNote()} className="m-icon-btn" style={{ color: "var(--m-accent-ink)" }}>
          <Sparkles size={20} />
        </button>
        <button type="button" aria-label="更多" onClick={() => setMoreOpen(true)} className="m-icon-btn">
          <Ellipsis size={20} />
        </button>
      </header>

      {/* 左右滑时从边上露出「上一篇 / 下一篇：标题」 */}
      {swipeEnabled && swipe.offset !== 0 && (
        <SwipeHint
          side={swipe.offset > 0 ? "left" : "right"}
          item={swipe.offset > 0 ? neighbors.prev : neighbors.next}
          progress={Math.min(1, Math.abs(swipe.offset) / 120)}
        />
      )}

      <main
        ref={mainRef}
        className="m-gutter flex-1 overflow-y-auto pb-16"
        style={
          swipe.offset !== 0 || swipe.animMs
            ? {
                transform: `translateX(${swipe.offset}px)`,
                transition: swipe.animMs ? `transform ${swipe.animMs}ms ease-out` : undefined,
                willChange: "transform",
              }
            : undefined
        }
      >
        <TitleField
          value={title}
          readOnly={readOnly || readingMode}
          onChange={(v) => {
            titleRef.current = v;
            setTitle(v);
            scheduleSave();
          }}
        />

        {/* 文件夹（点击移动）· 标签 · 链入 */}
        <div className="mt-3 flex flex-wrap items-center gap-2">
          <button
            type="button"
            className="m-tapx inline-flex h-[22px] max-w-[60%] items-center gap-1 rounded-[var(--m-r-s)] px-2 text-[12px]"
            style={{ background: "var(--m-well)", color: "var(--m-ink2)" }}
            onClick={() => setMoveOpen(true)}
            disabled={note?.is_daily}
          >
            <FolderIcon size={13} className="shrink-0" />
            <span className="truncate">{folderLabel}</span>
          </button>
          {/* 标签胶囊同原型与笔记列表：信息色（不用标签自定义色当字色，暗色主题下可能看不清）。
              点任一标签或「＋ 标签」打开标签编辑面板（加密笔记只读，不给改） */}
          {tags.map((t) => (
            <button
              key={t.id}
              type="button"
              className="m-tag m-tapx"
              style={{ background: "var(--m-info-soft)", color: "var(--m-info)" }}
              disabled={readOnly}
              aria-label={`标签「${t.name}」，点按编辑标签`}
              onClick={() => setTagsOpen(true)}
            >
              {t.name}
            </button>
          ))}
          {!readOnly && note && (
            <button type="button" className="m-tag m-tapx" style={{ background: "var(--m-well)", color: "var(--m-ink3)", fontWeight: 400 }} aria-label="编辑标签" onClick={() => setTagsOpen(true)}>
              ＋ 标签
            </button>
          )}
          {note?.is_pinned && (
            <span className="m-tag" style={{ background: "var(--m-accent-soft2)", color: "var(--m-accent-ink)" }}>
              <Pin size={12} /> 置顶
            </span>
          )}
          {note?.is_hidden && (
            <span className="m-tag" style={{ background: "var(--m-bad-soft)", color: "var(--m-bad)" }}>
              已隐藏
            </span>
          )}
          {backlinks > 0 && <span className="ml-auto"><LinkBadge>链入 {backlinks}</LinkBadge></span>}
        </div>
        {/* 「更新于 · 字数」同原型挪进「…」面板的副标题，标题区只留路径 / 标签 / 链入 */}

        <div className="m-editor-body mt-6">
          {readOnly ? (
            <div className="kb-enc-locked">
              <Lock size={36} strokeWidth={1.6} />
              <div className="kb-enc-locked-title">这篇笔记已加密</div>
              <div className="kb-enc-locked-desc">输入主密码（和电脑端同一个）解锁后即可查看和编辑</div>
              <button
                type="button"
                className="m-btn"
                onClick={async () => {
                  if (await vaultGate.ensureUnlocked()) await load();
                }}
              >
                解锁查看
              </button>
            </div>
          ) : sourceMode ? (
            <textarea
              value={sourceText}
              readOnly={readingMode}
              onChange={(e) => {
                contentRef.current = e.target.value;
                setSourceText(e.target.value);
                setWords(e.target.value.replace(/\s/g, "").length);
                scheduleSave();
              }}
              placeholder="在这里写下你的想法…（Markdown 源码）"
              className="w-full resize-none bg-transparent font-mono text-[15px] leading-[1.75] outline-none"
              style={{ color: "var(--m-ink)", minHeight: "55vh" }}
            />
          ) : note ? (
            <TiptapEditor
              key={seedKey}
              content={editorSeed}
              onChange={(md) => {
                if (readOnly) return;
                contentRef.current = md;
                scheduleSave();
              }}
              placeholder="在这里写下你的想法…"
              noteId={note.id}
              readingMode={readingMode || readOnly}
              hideToolbar
              showFooterStats={false}
              onStats={(s) => {
                setWords(s.words);
                setReadMin(parseInt(s.readingTime, 10) || 0);
              }}
              onEditorReady={setEditor}
              initialSearch={initialSearch}
              openSearchRequest={searchReq}
              onWikiLinkClick={(t, id) => void openWikiLink(t, id)}
            />
          ) : null}
        </div>
      </main>

      {/* 表格工具条停靠位：光标在表格里时 TableBubbleMenu 传送进来（手机不再浮在表格顶上，
          表格一上滑就被顶到状态栏里）；空的时候 :empty 隐藏、不占高度 */}
      <div
        id="kb-table-dock"
        className="kb-table-dock shrink-0"
        style={{ paddingBottom: !showFormatBar && !keyboardInset ? "env(safe-area-inset-bottom, 0px)" : 0 }}
      />

      {/* 文字颜色条：点格式条的「文字颜色」后叠在它上方。按钮同样拦 pointerdown，
          键盘不收、选区不丢（开成底部面板会抢焦点，键盘收起再弹一次） */}
      {showFormatBar && colorBarOpen && (
        <div
          className="m-hscroll flex h-12 shrink-0 items-center gap-1 px-2"
          style={{ background: "var(--m-page)", borderTop: "0.5px solid var(--m-hair)" }}
          role="toolbar"
          aria-label="文字颜色"
        >
          <button
            type="button"
            onPointerDown={(e) => e.preventDefault()}
            onClick={() => {
              editor.chain().focus().unsetColor().run();
              setColorBarOpen(false);
            }}
            className="m-tapx shrink-0 rounded-full px-3 text-[13px]"
            style={{ height: 30, background: "var(--m-well)", color: "var(--m-ink)" }}
          >
            默认
          </button>
          {TEXT_COLORS.map((c) => {
            const cur = (editor.getAttributes("textStyle").color as string | undefined)?.toLowerCase();
            return (
              <button
                key={c}
                type="button"
                aria-label={`文字颜色 ${c}`}
                aria-pressed={cur === c}
                onPointerDown={(e) => e.preventDefault()}
                onClick={() => {
                  editor.chain().focus().setColor(c).run();
                  setColorBarOpen(false);
                }}
                className="flex h-11 w-9 shrink-0 items-center justify-center"
              >
                <span
                  className="block h-[26px] w-[26px] rounded-full"
                  style={{ background: c, boxShadow: cur === c ? "0 0 0 2px var(--m-page), 0 0 0 4px var(--m-accent)" : "inset 0 0 0 1px rgba(0,0,0,0.08)" }}
                />
              </button>
            );
          })}
        </div>
      )}

      {/* 键盘上方的格式条：常用项钉住、可横滑（阅读 / 源码 / 只读时不显示） */}
      {showFormatBar && (
        <div
          className="m-hscroll flex h-12 shrink-0 items-center px-1"
          style={{ background: "var(--m-page)", borderTop: "0.5px solid var(--m-hair)", paddingBottom: keyboardInset ? 0 : "env(safe-area-inset-bottom, 0px)" }}
        >
          {/* ＋ 打开插入面板（与斜杠命令同一份清单），钉在最左 */}
          <button type="button" aria-label="插入" onPointerDown={(e) => e.preventDefault()} onClick={openInsert} className="m-icon-btn shrink-0" style={{ color: "var(--m-accent-ink)" }}>
            <CirclePlus size={22} />
          </button>
          <span className="mx-0.5 h-5 w-px shrink-0" style={{ background: "var(--m-hair)" }} />
          {/* 标题按钮依次轮换：一级 → 二级 → 三级 → 正文（旧版这个按钮插的是一级标题，保留） */}
          <FmtBtn
            label={editor.isActive("heading", { level: 1 }) ? "二级标题" : editor.isActive("heading", { level: 2 }) ? "三级标题" : editor.isActive("heading", { level: 3 }) ? "正文" : "一级标题"}
            active={editor.isActive("heading")}
            onClick={() => {
              const c = editor.chain().focus();
              if (editor.isActive("heading", { level: 1 })) c.setHeading({ level: 2 }).run();
              else if (editor.isActive("heading", { level: 2 })) c.setHeading({ level: 3 }).run();
              else if (editor.isActive("heading", { level: 3 })) c.setParagraph().run();
              else c.setHeading({ level: 1 }).run();
            }}
          >
            <Heading size={20} />
          </FmtBtn>
          <FmtBtn label="加粗" active={editor.isActive("bold")} onClick={() => editor.chain().focus().toggleBold().run()}>
            <Bold size={20} />
          </FmtBtn>
          <FmtBtn label="斜体" active={editor.isActive("italic")} onClick={() => editor.chain().focus().toggleItalic().run()}>
            <Italic size={20} />
          </FmtBtn>
          <FmtBtn label="无序列表" active={editor.isActive("bulletList")} onClick={() => editor.chain().focus().toggleBulletList().run()}>
            <List size={20} />
          </FmtBtn>
          <FmtBtn label="任务列表" active={editor.isActive("taskList")} onClick={() => editor.chain().focus().toggleTaskList().run()}>
            <ListChecks size={20} />
          </FmtBtn>
          <FmtBtn label="高亮" active={editor.isActive("highlight")} onClick={() => editor.chain().focus().toggleHighlight().run()}>
            <Highlighter size={20} />
          </FmtBtn>
          {/* 文字颜色：图标下划线显示光标处当前颜色；点开 / 收起上方的颜色条 */}
          <FmtBtn label="文字颜色" active={colorBarOpen} onClick={() => setColorBarOpen((v) => !v)}>
            <Baseline size={20} style={{ color: (editor.getAttributes("textStyle").color as string | undefined) || undefined }} />
          </FmtBtn>
          {/* 对齐：一个按钮轮换 左 → 居中 → 右（格式条放不下三个），图标显示当前对齐方式；PC 工具栏同一套 TextAlign */}
          <FmtBtn
            label={editor.isActive({ textAlign: "center" }) ? "右对齐" : editor.isActive({ textAlign: "right" }) ? "左对齐" : "居中"}
            active={editor.isActive({ textAlign: "center" }) || editor.isActive({ textAlign: "right" })}
            onClick={() => {
              const next = editor.isActive({ textAlign: "center" }) ? "right" : editor.isActive({ textAlign: "right" }) ? "left" : "center";
              editor.chain().focus().setTextAlign(next).run();
            }}
          >
            {editor.isActive({ textAlign: "center" }) ? <AlignCenter size={20} /> : editor.isActive({ textAlign: "right" }) ? <AlignRight size={20} /> : <AlignLeft size={20} />}
          </FmtBtn>
          <FmtBtn label="插入图片" onClick={() => imageInputRef.current?.click()}>
            <ImageIcon size={20} />
          </FmtBtn>
          {/* 输入 [[ 触发双链候选，和 PC 一样 */}
          <FmtBtn label="双链" onClick={() => editor.chain().focus().insertContent("[[").run()}>
            <Link size={20} />
          </FmtBtn>
          <FmtBtn label="撤销" disabled={!editor.can().undo()} onClick={() => editor.chain().focus().undo().run()}>
            <Undo2 size={20} />
          </FmtBtn>
          <FmtBtn label="重做" disabled={!editor.can().redo()} onClick={() => editor.chain().focus().redo().run()}>
            <Redo2 size={20} />
          </FmtBtn>
          <FmtBtn label="收起键盘" onClick={() => editor.commands.blur()}>
            <KeyboardOff size={20} />
          </FmtBtn>
        </div>
      )}
      <input ref={imageInputRef} type="file" accept="image/*" multiple hidden onChange={(e) => void insertImages(e.target.files)} />
      {/* 拍照：capture 让安卓直接打开相机，拍完走同一条插图流程 */}
      <input ref={cameraInputRef} type="file" accept="image/*" capture="environment" hidden onChange={(e) => void insertImages(e.target.files)} />
      <input ref={videoInputRef} type="file" accept="video/*" multiple hidden onChange={(e) => void insertVideos(e.target.files)} />
      <input ref={attachInputRef} type="file" multiple hidden onChange={(e) => void insertAttachments(e.target.files)} />

      {note && (
        <EditorInsertSheet
          open={insertOpen}
          onClose={() => setInsertOpen(false)}
          editor={editor}
          noteId={note.id}
          requestEmbedUrl={requestEmbedUrl}
          overrides={{
            image: () => imageInputRef.current?.click(),
            camera: () => cameraInputRef.current?.click(),
            video: () => videoInputRef.current?.click(),
            attachment: () => attachInputRef.current?.click(),
            table: () => editor?.chain().focus().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run(),
            link: () => setLinkPromptOpen(true),
          }}
        />
      )}

      <ActionSheet
        open={moreOpen}
        title={title || "未命名笔记"}
        // 原型 06：「2,140 字 · 约 5 分钟」+「链出 3 · 链入 4」；更新时间从标题区挪过来放最前，放不下就换行
        subtitle={
          <span className="flex flex-wrap items-center gap-x-2 gap-y-1 whitespace-normal">
            <span className="m-num">
              {note ? `${new Date(note.updated_at).toLocaleDateString("zh-CN")} 更新 · ` : ""}
              {words.toLocaleString()} 字{readMin > 0 ? ` · 约 ${readMin} 分钟` : ""}
            </span>
            {(outlinks > 0 || backlinks > 0) && <LinkBadge>{`链出 ${outlinks} · 链入 ${backlinks}`}</LinkBadge>}
          </span>
        }
        grid={[
          { key: "pin", label: note?.is_pinned ? "已置顶" : "置顶", icon: <Pin size={22} />, active: !!note?.is_pinned, onClick: () => void togglePin() },
          { key: "outline", label: "大纲", icon: <ListTree size={22} />, onClick: openOutline },
          { key: "history", label: "历史版本", icon: <History size={22} />, onClick: () => void openHistory() },
          { key: "find", label: "查找替换", icon: <Search size={22} />, onClick: openFind },
          { key: "hide", label: note?.is_hidden ? "已隐藏" : "隐藏", icon: <EyeOff size={22} />, active: !!note?.is_hidden, onClick: () => void toggleHidden() },
          {
            key: "encrypt",
            label: note?.is_encrypted ? "已加密" : "加密",
            icon: <Lock size={22} />,
            active: !!note?.is_encrypted,
            onClick: () => void toggleEncrypt(),
          },
          { key: "mindmap", label: "思维导图", icon: <Network size={22} />, onClick: () => openViewer("mindmap") },
          { key: "slideshow", label: "演示", icon: <Presentation size={22} />, onClick: () => openViewer("slideshow") },
        ]}
        items={moreItems}
        onClose={() => setMoreOpen(false)}
      />

      {vaultGate.modal}
      <NoteOutlineSheet open={outlineOpen} onClose={() => setOutlineOpen(false)} editor={editor} />
      {note && <NoteHistorySheet open={historyOpen} onClose={() => setHistoryOpen(false)} noteId={note.id} onRestored={applyRestored} />}
      {note && <NoteTagsSheet open={tagsOpen} onClose={() => setTagsOpen(false)} noteId={note.id} tags={tags} onChange={setTags} />}

      {/* 思维导图：PC 是右侧分栏，手机改全屏；纯大纲笔记可点「编辑」直接改，改动写回正文自动保存 */}
      {mindMapOpen && (
        <div className="m-mindmap fixed inset-0 z-[70] flex flex-col" style={{ background: "var(--m-surface)", paddingTop: "var(--kb-safe-top)", paddingBottom: "env(safe-area-inset-bottom, 0px)" }}>
          <Suspense fallback={<div className="m-t-meta py-10 text-center">加载中…</div>}>
            <MobileMindMap
              markdown={contentRef.current}
              title={titleRef.current}
              onClose={closeMindMap}
              defaultEditing={mindMapEditDefault}
              editBlockedReason={
                readOnly ? "先解锁这篇加密笔记" : readingMode ? "阅读模式下不能编辑，先切回顶部的「编辑」" : undefined
              }
              onMarkdownChange={(md) => {
                contentRef.current = md;
                mindMapChangedRef.current = true;
                scheduleSave();
              }}
              onTitleChange={(t) => {
                titleRef.current = t;
                setTitle(t);
                scheduleSave();
              }}
            />
          </Suspense>
        </div>
      )}
      {/* 演示：与 PC 同一个全屏组件，按分割线分页；左右两侧点按翻页 */}
      <div className="m-slideshow">
        <SlideshowView open={slideshowOpen} onClose={() => setSlideshowOpen(false)} html={contentRef.current} title={titleRef.current} />
      </div>

      {/* 导出 / 分享：手机上没有「选保存位置」，Word / PDF / HTML 文件导出留在桌面端 */}
      <MSheet open={shareOpen} title="导出 / 分享" caption="Word、PDF、HTML 文件导出请在桌面端操作" onClose={() => setShareOpen(false)}>
        <div className="m-group">
          <button
            type="button"
            className="m-row m-row-icon"
            onClick={() => {
              setShareOpen(false);
              const t = titleRef.current.trim();
              copyText(t ? `# ${t}\n\n${contentRef.current}` : contentRef.current, "已复制 Markdown 全文");
            }}
          >
            <span className="flex w-6 shrink-0 justify-center" style={{ color: "var(--m-ink2)" }}><CodeXml size={20} /></span>
            <span className="min-w-0 flex-1 truncate text-[15px]">复制为 Markdown</span>
            <span className="m-t-meta shrink-0">含格式，可贴回笔记</span>
          </button>
          <button
            type="button"
            className="m-row m-row-icon"
            onClick={() => {
              setShareOpen(false);
              // 富文本模式直接取编辑器纯文本；源码模式没有编辑器实例，退回原文
              const body = editor && !sourceMode ? editor.getText({ blockSeparator: "\n" }) : contentRef.current;
              const t = titleRef.current.trim();
              copyText(t ? `${t}\n\n${body}` : body, "已复制纯文本");
            }}
          >
            <span className="flex w-6 shrink-0 justify-center" style={{ color: "var(--m-ink2)" }}><FileText size={20} /></span>
            <span className="min-w-0 flex-1 truncate text-[15px]">复制为纯文本</span>
            <span className="m-t-meta shrink-0">发微信、贴聊天</span>
          </button>
        </div>
      </MSheet>

      <TextPromptModal
        open={linkPromptOpen}
        title="插入链接"
        placeholder="https://"
        okText="插入"
        maxLength={2000}
        onOk={(v) => insertLink(v)}
        onClose={() => setLinkPromptOpen(false)}
      />
      <TextPromptModal
        open={embedPromptOpen}
        title="嵌入网络视频"
        placeholder={`粘贴 ${SUPPORTED_PROVIDERS} 链接`}
        okText="嵌入"
        maxLength={2000}
        onOk={(v) => settleEmbed(v)}
        onClose={() => {
          setEmbedPromptOpen(false);
          settleEmbed(null);
        }}
      />

      <FolderPickerSheet
        open={moveOpen}
        title="移动到…"
        folders={folders}
        currentId={note?.folder_id ?? null}
        rootLabel="未分类"
        onPick={(id) => void moveTo(id)}
        onClose={() => setMoveOpen(false)}
      />
    </div>
  );
}

/**
 * 手机格式条的文字颜色：电脑端工具栏「常用」那组去掉黑 / 白 / 浅灰 ——
 * 黑、白在深色 / 浅色主题下会看不见，要恢复正常颜色用「默认」（跟随主题）
 */
const TEXT_COLORS = ["#8c8c8c", "#ff4d4f", "#fa8c16", "#d4b106", "#52c41a", "#1677ff", "#722ed1", "#eb2f96"];

/** 格式条按钮：pointerdown 阻止默认 —— 否则点按钮会让编辑器失焦、键盘收起、选区丢失 */
function FmtBtn({
  label,
  active,
  disabled,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      aria-pressed={active}
      disabled={disabled}
      onPointerDown={(e) => e.preventDefault()}
      onClick={onClick}
      className="m-icon-btn disabled:opacity-35"
      style={active ? { background: "var(--m-accent-soft2)", color: "var(--m-accent-ink)" } : undefined}
    >
      {children}
    </button>
  );
}

/** 字节数 → 人类可读（附件标签用，与 PC 工具栏 formatSize 同口径） */
function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(1)} GB`;
}

function SaveBadge({ status }: { status: SaveStatus }) {
  // 原型：常驻「● 已保存」。刚打完字、还在等自动保存的那 1.2 秒如实显示「未保存」，不报假状态
  if (status === "saving") return <span className="m-t-cap">保存中…</span>;
  const dirty = status === "dirty";
  return (
    <span className="m-t-cap flex items-center gap-1.5">
      <span className="m-dot" style={{ width: 6, height: 6, background: dirty ? "var(--m-ink4)" : "var(--m-ok)" }} />
      {dirty ? "未保存" : "已保存"}
    </span>
  );
}

/** 左右滑时边上的提示：有下一篇显示标题，到头了显示「没有了」 */
function SwipeHint({ side, item, progress }: { side: "left" | "right"; item: { title: string } | null; progress: number }) {
  return (
    <div
      className="pointer-events-none fixed top-1/2 z-[51] max-w-[42vw] -translate-y-1/2 rounded-[var(--m-r-l)] px-3 py-2 text-[13px] leading-[1.4]"
      style={{
        [side]: 8,
        opacity: progress,
        background: "var(--m-well)",
        color: item ? "var(--m-ink2)" : "var(--m-ink3)",
        textAlign: side === "left" ? "left" : "right",
      }}
    >
      <div className="m-t-cap">{side === "left" ? "上一篇" : "下一篇"}</div>
      <div className="line-clamp-2 font-semibold" style={{ color: item ? "var(--m-ink)" : undefined }}>
        {item ? item.title || "无标题" : side === "left" ? "已经是第一篇" : "已经是最后一篇"}
      </div>
    </div>
  );
}

/**
 * 标题输入：随内容自动增高、长标题换行显示全。
 *
 * 以前是单行 input，长标题只露出前半截（用户反馈，希望像跑马灯一样滚动显示）。这里改成换行而不是滚动：
 * 一眼看全不用等，标题同时是编辑框，内容在动时很难点准光标；电脑端的标题本来也是换行显示。
 * 标题仍是一行文字：回车不换行，粘贴进来的换行替换成空格。
 */
function TitleField({ value, readOnly, onChange }: { value: string; readOnly: boolean; onChange: (v: string) => void }) {
  const ref = useRef<HTMLTextAreaElement>(null);
  const fit = useCallback(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, []);
  useEffect(fit, [value, fit]);
  // 横竖屏切换 / 字体加载后宽度变了，行数跟着变
  useEffect(() => {
    window.addEventListener("resize", fit);
    return () => window.removeEventListener("resize", fit);
  }, [fit]);
  return (
    <textarea
      ref={ref}
      rows={1}
      value={value}
      readOnly={readOnly}
      onChange={(e) => onChange(e.target.value.replace(/\r?\n/g, " "))}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.preventDefault();
      }}
      enterKeyHint="done"
      placeholder="无标题笔记"
      className="block w-full resize-none overflow-hidden bg-transparent pt-3 text-[26px] font-bold leading-snug outline-none placeholder:text-[var(--m-ink4)]"
      style={{ color: "var(--m-ink)", letterSpacing: "-0.01em" }}
    />
  );
}
