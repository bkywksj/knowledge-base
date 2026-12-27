import { useRef, useState, useEffect, useCallback } from "react";
import { Outlet, useNavigate, useLocation } from "react-router-dom";
import { Layout, Button, Tooltip, Dropdown, message } from "antd";
import { SettingOutlined, PushpinOutlined, PushpinFilled } from "@ant-design/icons";
import { Search, Palette, ArrowLeft, ArrowRight, PanelLeftClose, PanelLeftOpen, Pin, PinOff, FilePlus2 } from "lucide-react";
import { getCurrentWindow, type Window } from "@tauri-apps/api/window";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { importApi } from "@/lib/api";
import { shouldKeepNativeContextMenu } from "@/lib/contextMenuGuard";
import { IS_DEV_BUILD } from "@/lib/appFlavor";
import { showExternalMdIntroOnce } from "@/lib/externalMdIntro";
import { notifyNoteSourceSynced, resolveOpenMdMode } from "@/lib/openMdChoice";
import { useAppStore } from "@/store";
import { useShallow } from "zustand/react/shallow";
import {
  SIDE_PANEL_MIN_WIDTH,
  SIDE_PANEL_MAX_WIDTH,
  SIDE_PANEL_DEFAULT_WIDTH,
} from "@/store";
import { getThemesByCategory } from "@/theme/tokens";
import type { ThemeMode } from "@/theme/tokens";
import {
  ActivityBar,
  deriveActiveViewFromPath,
  activityBarWidth,
} from "./ActivityBar";
import { SidePanel, viewHasPanel } from "./SidePanel";
import { TabBar } from "./TabBar";
import { isNoteWorkspacePath, isFullBleedPath, isTintedPath } from "@/lib/noteWorkspaceRoute";
import { nextIsNarrowWindow, resolveSidePanelLayout } from "@/lib/sidePanelLayout";
import { WindowControls } from "./WindowControls";
import { CommandPalette } from "@/components/ui/CommandPalette";
import { QuickCaptureAsrModal } from "@/components/QuickCaptureAsrModal";
import { QuickNoteCaptureModal } from "@/components/QuickNoteCaptureModal";
import { AsrToggleController } from "@/components/AsrToggleController";
import { ShortcutsPanel } from "@/components/ui/ShortcutsPanel";
import { createBlankAndOpen } from "@/lib/noteCreator";
import { targetFromFolderParam } from "@/lib/newNoteTarget";
import { UpdateBadge } from "@/components/ui/UpdateBadge";
import { BrandLogo } from "@/components/ui/BrandLogo";
import { UpdateModal } from "@/components/ui/UpdateModal";
import { WhatsNewModal } from "@/components/ui/WhatsNewModal";
import { UpdateReadyStrip } from "@/components/ui/UpdateReadyStrip";
import { AttachmentPreviewModal } from "@/components/preview/AttachmentPreviewModal";
import { AiImportRequestHost } from "@/components/ai/AiImportRequestHost";
import { useUpdater } from "@/components/updater/UpdaterProvider";
import { SyncStatusButton } from "./SyncStatusButton";
import { syncV1Api } from "@/lib/api";

const { Sider, Content } = Layout;

// macOS 上使用 titleBarStyle: "Overlay" 保留原生红黄绿按钮（见 tauri.macos.conf.json）。
// 避免 `decorations: false` 触发 NSWindow setStyleMask 反复重建（2026-04-22 卡死根因）。
// 因此 Mac 下需隐藏自绘 WindowControls，并给标题栏左侧留出 ~80px 让位给系统按钮。
const IS_MAC =
  typeof navigator !== "undefined" && /Mac OS X|Macintosh/.test(navigator.userAgent);
const HEADER_LEFT_PADDING = IS_MAC ? 80 : 10;
const OFFICIAL_SITE = "https://kb.ruoyi.plus/";

function getAppWindow(): Window | null {
  try {
    return getCurrentWindow();
  } catch {
    return null;
  }
}

/** 标题栏空白处按下：单击拖动窗口，双击最大化 / 还原（中间空白、左段空白共用） */
function dragWindowOnMouseDown(e: React.MouseEvent) {
  const win = getAppWindow();
  if (e.buttons !== 1 || !win) return;
  if (e.detail === 2) void win.toggleMaximize();
  else void win.startDragging();
}

/**
 * 左上角品牌按钮：点一下打开官网，按住移动超过 4px 改为拖窗口。
 * 左上角是最顺手抓窗口的位置，标签一多右侧空白又被挤没（用户反馈）；
 * 不能一按下就 startDragging —— 系统接管鼠标后 click 不再触发，点击就失效了。
 */
function useBrandDrag(onClick: () => void) {
  // 本次按下是否已转成拖窗口；拖完 click 可能还会到，靠它吞掉。每次按下重置，
  // 免得 click 没到时标记残留、吞掉下一次正常点击
  const draggedRef = useRef(false);

  function onMouseDown(e: React.MouseEvent) {
    draggedRef.current = false;
    if (e.button !== 0) return;
    const sx = e.clientX;
    const sy = e.clientY;
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
    };
    const onMove = (ev: MouseEvent) => {
      if (Math.abs(ev.clientX - sx) + Math.abs(ev.clientY - sy) < 4) return;
      cleanup();
      draggedRef.current = true;
      void getAppWindow()?.startDragging();
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  }

  function handleClick() {
    if (draggedRef.current) {
      draggedRef.current = false;
      return;
    }
    onClick();
  }

  return { onMouseDown, onClick: handleClick };
}

/** 标题栏中间的可拖拽空白区域（单击拖动窗口，双击最大化 / 还原） */
function DragRegion() {
  return (
    <div
      onMouseDown={dragWindowOnMouseDown}
      style={{
        flex: 1,
        // 标签多时标签区会占满中间，这里保底 40px 一定能抓住窗口拖
        minWidth: 40,
        height: "100%",
        cursor: "default",
        userSelect: "none",
      }}
    />
  );
}


/**
 * 跟踪 React Router history 栈位置，给 Header 后退/前进按钮提供 disabled 信号。
 * React Router v7 在 window.history.state 上挂了 `idx` 字段，配合 length 即可判断
 * 是否能前进/后退，不需要自己维护栈。location 变更（含 POP）都会触发刷新。
 */
function useHistoryNav() {
  const location = useLocation();
  const [state, setState] = useState(() => ({
    idx: (window.history.state as { idx?: number })?.idx ?? 0,
    len: window.history.length,
  }));
  useEffect(() => {
    setState({
      idx: (window.history.state as { idx?: number })?.idx ?? 0,
      len: window.history.length,
    });
  }, [location]);
  return {
    canGoBack: state.idx > 0,
    canGoForward: state.idx < state.len - 1,
  };
}

/**
 * 手动检查更新 + 统一的结果提示（托盘「检查更新…」与右上角版本号共用）。
 * 有更新时 checkManually 内部已自动打开 UpdateModal，这里只收掉 loading 提示。
 */
async function checkUpdateWithFeedback(
  checkManually: () => Promise<{ hasUpdate: boolean; error?: string }>
) {
  const key = "manual-check-update";
  message.loading({ content: "正在检查更新…", key, duration: 0 });
  const r = await checkManually();
  if (r.error) {
    message.error({ content: `检查更新失败：${r.error}`, key });
  } else if (!r.hasUpdate) {
    message.success({ content: "已是最新版本", key });
  } else {
    message.destroy(key);
  }
}

export function AppLayout() {
  // 只订阅布局真正用到的字段（useShallow 浅比较）：原先 useAppStore() 订阅整个 store，
  // taskStatsTick / 各种 refresh tick 每变一次都会让整个布局（侧栏 + 标签页 + 内容区）重渲染
  const {
    themeCategory,
    lightTheme, darkTheme,
    setLightTheme, setDarkTheme,
    setThemeCategory,
    focusMode: focusModeRaw, setFocusMode,
    alwaysOnTop, setAlwaysOnTop,
    activeView,
    sidePanelWidth, setSidePanelWidth,
    sidePanelVisible, toggleSidePanel,
    isNarrowWindow, narrowPanelOpen, setIsNarrowWindow, setNarrowPanelOpen,
    narrowPanelPinned, setNarrowPanelPinned,
    autoHideActivityBar,
    focusModeKeepTabs,
    activityBarShowLabels,
  } = useAppStore(
    useShallow((s) => ({
      themeCategory: s.themeCategory,
      lightTheme: s.lightTheme,
      darkTheme: s.darkTheme,
      setLightTheme: s.setLightTheme,
      setDarkTheme: s.setDarkTheme,
      setThemeCategory: s.setThemeCategory,
      focusMode: s.focusMode,
      setFocusMode: s.setFocusMode,
      alwaysOnTop: s.alwaysOnTop,
      setAlwaysOnTop: s.setAlwaysOnTop,
      activeView: s.activeView,
      sidePanelWidth: s.sidePanelWidth,
      setSidePanelWidth: s.setSidePanelWidth,
      sidePanelVisible: s.sidePanelVisible,
      toggleSidePanel: s.toggleSidePanel,
      isNarrowWindow: s.isNarrowWindow,
      narrowPanelOpen: s.narrowPanelOpen,
      setIsNarrowWindow: s.setIsNarrowWindow,
      setNarrowPanelOpen: s.setNarrowPanelOpen,
      narrowPanelPinned: s.narrowPanelPinned,
      setNarrowPanelPinned: s.setNarrowPanelPinned,
      autoHideActivityBar: s.autoHideActivityBar,
      focusModeKeepTabs: s.focusModeKeepTabs,
      activityBarShowLabels: s.activityBarShowLabels,
    })),
  );
  /** 活动栏当前实际宽度：纯图标模式 48，带文字 64。布局各处统一取这个值。 */
  const ACTIVITY_BAR_WIDTH = activityBarWidth(activityBarShowLabels);
  const activeTheme = themeCategory === "light" ? lightTheme : darkTheme;

  // Pop-out 窗口：window label 以 `popout-` 开头则进精简模式（复用 focusMode 的隐藏逻辑：
  // 无侧边栏 / Header / Tabs，仅渲染 Outlet 的笔记编辑器）。
  // Why label 而不是 URL query：`?` 在 Windows 路径里非法，会让 WebviewUrl::App 把 URL
  // 拼坏 → 白屏 + Win32 消息循环卡死（主窗冻结）。
  const isPopoutWindow = (() => {
    const w = getAppWindow();
    return !!w && w.label.startsWith("popout-");
  })();
  const focusMode = focusModeRaw || isPopoutWindow;

  const location = useLocation();
  // 当前路由是否为"全页路由"（不属于任何 ActivityBar 视图，且本身有自己的左侧导航）。
  // 这类路由下 SidePanel 必须强制隐藏——否则用户从笔记跳过来仍会看到笔记面板（bug）
  const isStandalonePage =
    location.pathname === "/settings" ||
    location.pathname.startsWith("/settings/") ||
    location.pathname === "/about" ||
    location.pathname.startsWith("/about/");

  // 窄屏自动收起 SidePanel，但不改 sidePanelVisible —— 窗口拉宽后用户原本的偏好自动恢复
  useEffect(() => {
    const onResize = () => {
      setIsNarrowWindow(
        nextIsNarrowWindow(useAppStore.getState().isNarrowWindow, window.innerWidth),
      );
    };
    onResize();
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [setIsNarrowWindow]);

  // 选了笔记、切了视图都算用完了，收起浮层把内容露出来
  useEffect(() => {
    setNarrowPanelOpen(false);
  }, [location.pathname, location.search, setNarrowPanelOpen]);

  // 专注模式只服务于文档页（笔记 / 白板）。关掉最后一个标签或从文档页跳走后，
  // 侧栏顶栏仍隐藏、退出按钮又只在编辑器里，界面上就没有任何出口了（只剩 Esc）。
  // 所以路由一离开文档页就自动退出；只在路由变化时判断，不影响在其它页按 F11 手动进入。
  useEffect(() => {
    if (!useAppStore.getState().focusMode) return;
    if (/^\/(notes|whiteboard)\/[^/]+/.test(location.pathname)) return;
    setFocusMode(false);
  }, [location.pathname, setFocusMode]);

  const {
    canToggle: canTogglePanel,
    docked: panelDocked,
    overlay: panelOverlay,
  } = resolveSidePanelLayout({
    isStandalonePage,
    viewHasPanel: viewHasPanel(activeView),
    isNarrowWindow,
    sidePanelVisible,
    narrowPanelOpen,
    narrowPanelPinned,
  });
  const { canGoBack, canGoForward } = useHistoryNav();
  // Sider 永远只占 ActivityBar 宽度（48px），SidePanel 走绝对定位浮层覆盖在主区上方，
  // 这样 panel 出现/消失不会让主内容横向 reflow，彻底消掉"home → notes"卡顿
  const siderWidth = ACTIVITY_BAR_WIDTH;

  // ActivityBar 自动隐藏：开启后 Sider 不参与布局（主区让出 64px），ActivityBar 改为
  // 浮层；鼠标进入屏幕左边缘 6px 热区或浮层本体时弹出，离开后 150ms 自动收起。
  // 用 ref 持有定时器避免 React rerender 引入抖动。
  const [activityBarShown, setActivityBarShown] = useState(false);
  const hideTimerRef = useRef<number | null>(null);
  const showActivityBar = useCallback(() => {
    if (hideTimerRef.current != null) {
      window.clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
    setActivityBarShown(true);
  }, []);
  const scheduleHideActivityBar = useCallback(() => {
    if (hideTimerRef.current != null) window.clearTimeout(hideTimerRef.current);
    hideTimerRef.current = window.setTimeout(() => {
      setActivityBarShown(false);
      hideTimerRef.current = null;
    }, 150);
  }, []);
  useEffect(() => {
    // 关闭自动隐藏后清掉残留定时器；浮层不再渲染，状态值无所谓
    if (!autoHideActivityBar && hideTimerRef.current != null) {
      window.clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
  }, [autoHideActivityBar]);

  // 自动隐藏开启时 Sider 不参与布局，主区获得 64px 额外空间
  const effectiveSiderWidth =
    !focusMode && !autoHideActivityBar ? ACTIVITY_BAR_WIDTH : 0;

  // SidePanel 容器 DOM 引用：拖拽时直接改样式，避免 React 每 mousemove 重渲染
  const panelRef = useRef<HTMLDivElement>(null);
  const handleRef = useRef<HTMLDivElement>(null);
  // 标题栏左段（Logo + 品牌名 + 折叠按钮）：面板展开时与「活动栏 + 面板」等宽，拖动时一起变
  const titleLeftRef = useRef<HTMLDivElement>(null);

  const startPanelResize = useCallback(
    (e: React.MouseEvent) => {
      e.preventDefault();
      const startX = e.clientX;
      const startW = sidePanelWidth;
      let pendingWidth = startW;
      let rafId: number | null = null;

      function applyWidth(w: number) {
        const panel = panelRef.current;
        if (panel) {
          // 浮层模式下只需要改 width；不再依赖 flex（已脱离 Sider 内部 flex 容器）
          panel.style.width = `${w}px`;
        }
        if (handleRef.current) {
          handleRef.current.style.left = `${effectiveSiderWidth + w - 2}px`;
        }
        if (titleLeftRef.current) {
          titleLeftRef.current.style.width = `${effectiveSiderWidth + w}px`;
        }
      }

      function onMove(ev: MouseEvent) {
        const next = Math.max(
          SIDE_PANEL_MIN_WIDTH,
          Math.min(SIDE_PANEL_MAX_WIDTH, startW + (ev.clientX - startX)),
        );
        pendingWidth = next;
        if (rafId == null) {
          rafId = requestAnimationFrame(() => {
            rafId = null;
            applyWidth(pendingWidth);
          });
        }
      }
      function onUp() {
        if (rafId != null) {
          cancelAnimationFrame(rafId);
          rafId = null;
        }
        document.removeEventListener("mousemove", onMove);
        document.removeEventListener("mouseup", onUp);
        document.body.style.userSelect = "";
        document.body.style.cursor = "";
        document.body.classList.remove("sidebar-resizing");
        // 松手时把最终宽度写入 store（触发一次渲染 + 持久化）
        setSidePanelWidth(pendingWidth);
      }
      document.addEventListener("mousemove", onMove);
      document.addEventListener("mouseup", onUp);
      document.body.style.userSelect = "none";
      document.body.style.cursor = "col-resize";
      document.body.classList.add("sidebar-resizing");
    },
    [sidePanelWidth, setSidePanelWidth, effectiveSiderWidth],
  );
  const navigate = useNavigate();
  // 回首页有活动栏「首页」，品牌按钮改为打开官网（用户要求）
  const brandDrag = useBrandDrag(() => {
    openUrl(OFFICIAL_SITE).catch((e) => message.error(`打开失败: ${e}`));
  });

  // URL → activeView 单向同步：任意来源的 navigate（ActivityBar / 命令面板 /
  // 快捷键 / 笔记列表跳转等）都会更新 store.activeView，保证 SidePanel 正确分发
  useEffect(() => {
    const derived = deriveActiveViewFromPath(location.pathname);
    if (derived && derived !== useAppStore.getState().activeView) {
      useAppStore.getState().setActiveView(derived);
    }
  }, [location.pathname]);

  // 双击 md 打开本应用 / 应用内"打开 md"按钮后的系统级落点：
  // 1) 首次启动：后端把 argv 里的 md 路径存到 AppState，这里拉一次
  // 2) 已打开应用时：single-instance 插件把新 argv emit 成 "open-md-file" 事件
  useEffect(() => {
    let unlisten: UnlistenFn | null = null;

    // 同一路径 3 秒内只处理一次：macOS 冷启动时 pending 与 open-md-file 事件可能同时到达
    let lastOpen: { path: string; at: number } | null = null;

    async function openByPath(path: string) {
      const now = Date.now();
      if (lastOpen && lastOpen.path === path && now - lastOpen.at < 3000) return;
      lastOpen = { path, at: now };
      // 同一个 key 让 loading 被后面的结果提示原地替换；按路径区分，连开两个文件互不覆盖
      const key = `open-md:${path}`;
      try {
        // 先问以什么方式打开（已记住偏好则直接返回，不弹窗）
        const fileName = path.split(/[\\/]/).pop() || path;
        const mode = await resolveOpenMdMode(fileName);
        // 文中的网络图片要先下载到本地才返回，慢的时候要等好几秒 ——
        // 没有这条提示，用户双击后只看到窗口停在原页，会以为"打不开"
        message.loading({ content: `正在打开「${fileName}」…`, key, duration: 0 });
        const result = await importApi.openMarkdownFile(path, mode === "scratch");
        if (result.wasSynced) {
          message.info({ content: "已根据最新 md 文件同步笔记内容", key });
          // 这条笔记可能已开在编辑器里：让它重新加载，否则提示同步了、界面还是旧正文
          notifyNoteSourceSynced(result.noteId);
        } else {
          message.destroy(key);
        }
        // Q-003：系统快捷菜单 / argv 启动场景，同样需要首次引导（用户报告就是这条路径下找不到保存）
        // 临时编辑不需要这条引导：它讲的是"已加入知识库"，与临时模式的预期相反
        if (!result.isScratch) showExternalMdIntroOnce();
        useAppStore.getState().bumpNotesRefresh();
        navigate(`/notes/${result.noteId}`);
      } catch (e) {
        message.error({ content: `打开 ${path} 失败: ${e}`, key });
      }
    }

    // 启动时拉一次
    invoke<string | null>("take_pending_open_md_path")
      .then((path) => {
        if (path) openByPath(path);
      })
      .catch(() => {
        // 启动期没有 md 参数属于正常
      });

    // 监听"第二实例带来的 md 路径"
    listen<string>("open-md-file", (ev) => {
      if (!ev.payload) return;
      // 后端（macOS Opened）会同时把路径存进 pending，这里顺手清掉，避免 WebView 重载后重复打开
      invoke("take_pending_open_md_path").catch(() => {});
      openByPath(ev.payload);
    }).then((fn) => {
      unlisten = fn;
    });

    return () => {
      unlisten?.();
    };
    // 依赖只放 navigate，避免重复注册
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 托盘菜单事件（新建/今日/搜索/同步结果），在应用全局只注册一次
  useEffect(() => {
    const unlisteners: UnlistenFn[] = [];

    listen("tray:new-note", () => {
      // 有意不跟随当前文件夹上下文（与 Ctrl+N / 侧边栏按钮不同）：
      // 从托盘点进来时用户多半在别的应用里，脑子里没有"我正在哪个文件夹"，
      // 拿一个他看不见的选中态决定落点会很意外。这种场景套全局默认更合适。
      createBlankAndOpen(null, navigate, { useDefaults: true });
    }).then((fn) => unlisteners.push(fn));

    listen("tray:open-daily", () => {
      navigate("/daily");
    }).then((fn) => unlisteners.push(fn));

    listen("tray:open-search", () => {
      setPaletteOpen(true);
    }).then((fn) => unlisteners.push(fn));

    // 桌面便签上点「详情 ›」/「在主窗口打开」：便签窗口已经把主窗口唤到前台，这里跳到待办页。
    // 详情走 ?taskId=N（待办页自动打开编辑框，和 Ctrl+K 搜索点中待办同一条路）。
    // 只接受 /tasks 开头的路径：事件谁都能发，不让它把主窗口带去别处。
    listen<string>("task-widget:navigate", (e) => {
      if (typeof e.payload === "string" && e.payload.startsWith("/tasks")) {
        navigate(e.payload);
      }
    }).then((fn) => unlisteners.push(fn));

    // 应用内 ASR 控制器 fallback：当 Ctrl+Shift+Space 触发时焦点不在可注入输入框，
    // controller 会 dispatch window CustomEvent("asr:open_capture") → 这里打开 Modal
    const onAsrOpenCapture = () => setAsrCaptureOpen(true);
    window.addEventListener("asr:open_capture", onAsrOpenCapture);
    unlisteners.push(() => window.removeEventListener("asr:open_capture", onAsrOpenCapture));

    listen<{ success: boolean; error?: string; stats?: { notesCount?: number } }>(
      "sync:manual-push-result",
      (e) => {
        if (e.payload.success) {
          const n = e.payload.stats?.notesCount;
          message.success(
            typeof n === "number" ? `已同步 ${n} 条笔记到云端` : "同步成功"
          );
        } else {
          message.error(`同步失败：${e.payload.error || "未知错误"}`);
        }
      }
    ).then((fn) => unlisteners.push(fn));

    // 全局快捷键「剪贴板 → 新笔记」捕获成功后的事件：刷新笔记列表 / 首页统计。
    // 后端已经走系统通知反馈，这里只负责让 UI 跟上。
    listen("quick_capture:note_created", () => {
      useAppStore.getState().bumpNotesRefresh();
    }).then((fn) => unlisteners.push(fn));

    listen("tray:check-update", () => checkUpdateWithFeedback(checkManually)).then((fn) =>
      unlisteners.push(fn)
    );

    // 托盘「更新状态」项：已就绪时点它直接重启安装，其它状态（暂停 / 失败）打开更新弹窗
    listen("tray:open-update", () => openModal()).then((fn) => unlisteners.push(fn));
    listen("tray:install-update", () => void installUpdate()).then((fn) => unlisteners.push(fn));

    // 托盘 CheckMenuItem 切换"窗口置顶"后回传：skipEmit 避免再回流到 Rust
    listen<boolean>("rust:always-on-top-changed", (e) => {
      useAppStore.getState().setAlwaysOnTop(e.payload, { skipEmit: true });
    }).then((fn) => unlisteners.push(fn));

    return () => {
      unlisteners.forEach((fn) => fn());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [asrCaptureOpen, setAsrCaptureOpen] = useState(false);
  const [quickNoteOpen, setQuickNoteOpen] = useState(false);
  // 主题菜单打开时收起「切换主题」提示：鼠标还停在按钮上，提示会一直盖着菜单顶部
  const [themeMenuOpen, setThemeMenuOpen] = useState(false);
  const updater = useUpdater();
  const update = updater?.update ?? null;
  const updatePhase = updater?.phase ?? "idle";
  const updateProgress = updater?.progress ?? 0;
  const openModal = updater?.openModal ?? (() => {});
  const installUpdate = updater?.installAndRelaunch ?? (async () => {});
  const checkManually =
    updater?.checkManually ??
    (async (): Promise<{ hasUpdate: boolean; error?: string }> => ({ hasUpdate: false }));

  // 启动时静默 pull：让用户从其他设备做的修改自动拉到本地，避免后续编辑产生冲突。
  // 只主窗（label === 'main'）跑一次：pop-out 子窗共用同一个 DB，没必要重复 pull。
  // 延迟 3s 让 UI 先就绪；失败用 message.warning 不打断当前页。
  useEffect(() => {
    const w = getAppWindow();
    if (w && w.label !== "main") return;
    const timer = setTimeout(async () => {
      try {
        const backends = await syncV1Api.listBackends();
        const enabled = backends.filter((b) => b.enabled);
        const errs: string[] = [];
        const held: string[] = [];
        for (const b of enabled) {
          try {
            const r = await syncV1Api.pull(b.id);
            // 刚打开软件就弹删除确认太突兀：只提示，去设置页手动拉取时再确认
            if ((r.deletionsHeld ?? 0) > 0) held.push(`${b.name}（${r.deletionsHeld} 篇）`);
          } catch (e) {
            errs.push(`${b.name}: ${e}`);
          }
        }
        if (held.length > 0) {
          message.warning(
            `启动同步：云端要求删除的笔记数量异常，已暂停删除 ${held.join("、")}，请到「设置 → 同步」手动拉取确认`,
            8,
          );
        }
        if (errs.length > 0) {
          message.warning(`启动同步：${errs.length} 个后端拉取失败（${errs.join("；")}）`);
        }
      } catch {
        // backends 列表读不到属于早期初始化阶段问题，静默
      }
    }, 3000);
    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const themeMenuItems = [
    { type: "group" as const, label: "亮色主题", children: getThemesByCategory("light").map(t => ({
      key: t.key,
      label: <span className="flex items-center gap-2">
        <span className="flex gap-1">{t.colors.slice(0,3).map((c,i) => <span key={i} style={{width:10,height:10,borderRadius:3,background:c,display:'inline-block'}} />)}</span>
        {t.label}
      </span>,
    }))},
    { type: "group" as const, label: "暗色主题", children: getThemesByCategory("dark").map(t => ({
      key: t.key,
      label: <span className="flex items-center gap-2">
        <span className="flex gap-1">{t.colors.slice(0,3).map((c,i) => <span key={i} style={{width:10,height:10,borderRadius:3,background:c,display:'inline-block'}} />)}</span>
        {t.label}
      </span>,
    }))},
  ];

  function handleThemeSelect({ key }: { key: string }) {
    const mode = key as ThemeMode;
    if (mode.startsWith("light")) {
      setLightTheme(mode);
      setThemeCategory("light");
    } else {
      setDarkTheme(mode);
      setThemeCategory("dark");
    }
  }

  const handleGlobalKeyDown = useCallback((e: KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "k") {
      e.preventDefault();
      setPaletteOpen((prev) => !prev);
    }
    if (e.key === "F1") {
      e.preventDefault();
      setShortcutsOpen((prev) => !prev);
    }
    if (e.key === "Escape" && focusMode) {
      setFocusMode(false);
    }
    if (e.key === "F11") {
      e.preventDefault();
      setFocusMode(!focusMode);
    }
    // Alt + ←/→ 历史后退/前进
    if (e.altKey && e.key === "ArrowLeft") {
      e.preventDefault();
      navigate(-1);
    }
    if (e.altKey && e.key === "ArrowRight") {
      e.preventDefault();
      navigate(1);
    }
    // Ctrl/Cmd + Alt + N：快速记一笔（追加到今天的日记，每条带时间戳 callout 块）
    // 不用 Ctrl+Shift+N —— 它已被 global.quickCapture「剪贴板内容→新笔记」占用（系统级全局热键）
    if ((e.ctrlKey || e.metaKey) && e.altKey && e.key.toLowerCase() === "n") {
      e.preventDefault();
      setQuickNoteOpen(true);
      return;
    }
    // Ctrl/Cmd + N 新建笔记 —— 跟随当前页面的文件夹上下文。
    // 用户正在某个文件夹页面按 Ctrl+N，期望和点该页面上的「+ 新建笔记」结果一致；
    // 以前这里写死 null，同一个界面两条路建到不同地方。
    // location.search 读的是即时值（回调重新创建时刷新），不用额外订阅 searchParams。
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "n") {
      e.preventDefault();
      const target = targetFromFolderParam(
        new URLSearchParams(location.search).get("folder"),
      );
      createBlankAndOpen(target.folderId, navigate, {
        useDefaults: target.useDefaults,
      });
    }
  }, [focusMode, setFocusMode, navigate, location.search]);

  useEffect(() => {
    window.addEventListener("keydown", handleGlobalKeyDown);
    return () => window.removeEventListener("keydown", handleGlobalKeyDown);
  }, [handleGlobalKeyDown]);

  return (
    <div
      style={{ height: "100vh", display: "flex", flexDirection: "column" }}
      // 全局右键守卫：input/textarea/[contenteditable=true] 与「在选中文字上右键」白名单
      // （搜索框 / Tiptap 编辑器 / 阅读模式选中文字仍走浏览器原生剪切/复制/粘贴菜单），其他位置吞 WebView 默认菜单。
      // 各 panel / 页面已接入的自定义菜单子级 onContextMenu 先跑 preventDefault + ctx.open，
      // 不影响。这相当于提前启用 #16 守卫的等效效果——P0/P1 已接入完，体验全局一致
      onContextMenu={(e) => {
        if (shouldKeepNativeContextMenu(e.nativeEvent)) return;
        e.preventDefault();
      }}
    >
      {/*
        v4 标题栏：通栏横跨窗口（原型 docs/design/ui-v4 .titlebar），活动栏 / 侧栏面板 / 主区都在它下面。
        左段宽度 = 活动栏 + 面板（面板展开时），与下方两列对齐；面板收起时按内容宽（CSS 最小 250px，给拖动窗口留空白）。
        专注模式 / pop-out 窗口不显示（与原 Header 一致）。样式见 global.css .kb-titlebar
      */}
      {!focusMode && (
        <header className="kb-titlebar">
          <div
            ref={titleLeftRef}
            className="kb-tb-left"
            style={{
              paddingLeft: HEADER_LEFT_PADDING,
              width: panelDocked ? effectiveSiderWidth + sidePanelWidth : undefined,
            }}
            // 只响应左段自身（品牌按钮 margin-right:auto 撑出来的空白），按钮的点击不受影响
            onMouseDown={(e) => {
              if (e.target === e.currentTarget) dragWindowOnMouseDown(e);
            }}
          >
            <Tooltip title="访问官网 kb.ruoyi.plus">
              <button
                type="button"
                className="kb-tb-brand"
                onMouseDown={brandDrag.onMouseDown}
                onClick={brandDrag.onClick}
              >
                <BrandLogo size={22} />
                <span>知识库</span>
                {/* 开发版徽章：和正式版同时开着时一眼分清（系统标题 / 托盘提示另有 [DEV]、托盘图标有角标） */}
                {IS_DEV_BUILD && (
                  <span className="kb-tb-dev" title="开发版：数据与正式版分开">
                    DEV
                  </span>
                )}
              </button>
            </Tooltip>
            {canTogglePanel && (
              <Tooltip title={panelDocked || panelOverlay ? "折叠面板" : "展开面板"}>
                <Button
                  type="text"
                  className="kb-tb-btn"
                  icon={
                    panelDocked || panelOverlay ? (
                      <PanelLeftClose size={16} />
                    ) : (
                      <PanelLeftOpen size={16} />
                    )
                  }
                  onClick={toggleSidePanel}
                />
              </Tooltip>
            )}
            {/* 只在窄窗口、面板开着时出现：宽窗口本来就占位，固定与否没区别 */}
            {isNarrowWindow && (panelOverlay || (narrowPanelPinned && panelDocked)) && (
              <Tooltip title={narrowPanelPinned ? "取消固定（窄窗口下用完自动收起）" : "固定面板（窄窗口也不自动收起）"}>
                <Button
                  type="text"
                  className="kb-tb-btn"
                  aria-pressed={narrowPanelPinned}
                  icon={narrowPanelPinned ? <PinOff size={16} /> : <Pin size={16} />}
                  onClick={() => setNarrowPanelPinned(!narrowPanelPinned)}
                />
              </Tooltip>
            )}
            {/* 后退 / 前进放左段（原在右段标签前）：左段面板展开时本来就空着一大块，
                挪过来给标签多让出 60px（用户反馈标签多了右上角不够用） */}
            <Tooltip title="后退 (Alt+←)">
              <Button
                type="text"
                className="kb-tb-btn"
                icon={<ArrowLeft size={16} />}
                disabled={!canGoBack}
                onClick={() => navigate(-1)}
              />
            </Tooltip>
            <Tooltip title="前进 (Alt+→)">
              <Button
                type="text"
                className="kb-tb-btn"
                icon={<ArrowRight size={16} />}
                disabled={!canGoForward}
                onClick={() => navigate(1)}
              />
            </Tooltip>
          </div>
          <div className="kb-tb-right">
            {/* 笔记标签：v4 起嵌在标题栏里（原型 .tabs），只在笔记工作区挂载——挂载条件的理由见下方 row 形态处的注释。
                标题栏只在非专注模式出现，所以这里天然就是「!focusMode」分支 */}
            {isNoteWorkspacePath(location.pathname) && <TabBar variant="titlebar" />}
            <DragRegion />
            <div className="kb-tb-actions">
              <UpdateBadge
                update={update}
                phase={updatePhase}
                progress={updateProgress}
                onClick={openModal}
                onCheck={() => void checkUpdateWithFeedback(checkManually)}
              />
              <Tooltip title="快速记一笔 (Ctrl+Alt+N) — 追加到今天的日记">
                <Button
                  type="text"
                  className="kb-tb-btn"
                  icon={<FilePlus2 size={16} />}
                  onClick={() => setQuickNoteOpen(true)}
                />
              </Tooltip>
              <Tooltip title="搜索 (Ctrl+K)">
                <Button
                  type="text"
                  className="kb-tb-btn"
                  icon={<Search size={16} />}
                  onClick={() => setPaletteOpen(true)}
                />
              </Tooltip>
              <SyncStatusButton />
              <Dropdown
                menu={{ items: themeMenuItems, onClick: handleThemeSelect, selectedKeys: [activeTheme] }}
                trigger={["click"]}
                onOpenChange={setThemeMenuOpen}
              >
                <Tooltip title="切换主题" open={themeMenuOpen ? false : undefined}>
                  <Button type="text" className="kb-tb-btn" icon={<Palette size={16} />} />
                </Tooltip>
              </Dropdown>
              <Tooltip title="设置">
                <Button
                  type="text"
                  className="kb-tb-btn"
                  icon={<SettingOutlined />}
                  onClick={() => navigate("/settings")}
                />
              </Tooltip>
              <Tooltip title={alwaysOnTop ? "取消置顶" : "窗口置顶"}>
                <Button
                  type="text"
                  className={alwaysOnTop ? "kb-tb-btn is-on" : "kb-tb-btn"}
                  icon={alwaysOnTop ? <PushpinFilled /> : <PushpinOutlined />}
                  onClick={() => setAlwaysOnTop(!alwaysOnTop)}
                />
              </Tooltip>
              {!IS_MAC && <WindowControls />}
            </div>
          </div>
        </header>
      )}
    <Layout
      style={{ flex: 1, minHeight: 0, position: "relative" }}
    >
      {!focusMode && !autoHideActivityBar && (
        <Sider width={siderWidth}>
          <ActivityBar />
        </Sider>
      )}
      {/* ActivityBar 自动隐藏模式：左边缘 6px 热区 + 浮层式 ActivityBar */}
      {!focusMode && autoHideActivityBar && (
        <>
          <div
            aria-hidden
            onMouseEnter={showActivityBar}
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              bottom: 0,
              width: 6,
              zIndex: 60,
              background: "transparent",
            }}
          />
          <div
            onMouseEnter={showActivityBar}
            onMouseLeave={scheduleHideActivityBar}
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              bottom: 0,
              width: ACTIVITY_BAR_WIDTH,
              transform: activityBarShown
                ? "translateX(0)"
                : `translateX(-${ACTIVITY_BAR_WIDTH}px)`,
              transition: "transform 200ms cubic-bezier(0.2, 0.8, 0.2, 1)",
              zIndex: 61,
              // 浮层模式下活动栏本身透明，这里补一块与窗口底色相同的底，免得滑出时透出下面的内容
              background: "var(--kb-bg-app)",
              boxShadow: activityBarShown
                ? "2px 0 12px rgba(0,0,0,0.15)"
                : "none",
            }}
          >
            <ActivityBar />
          </div>
        </>
      )}
      {/*
        SidePanel 浮层：用 absolute 覆盖在主区上方而不是占布局位置。
        切到/离开有 panel 的 view 时，主区不会因 sider 宽度变化而回流，
        消除 home→notes 的卡顿。
      */}
      {/* 窄窗口浮层的遮罩：点内容区就收起 */}
      {!focusMode && panelOverlay && (
        <div
          aria-hidden
          data-testid="side-panel-scrim"
          onClick={() => setNarrowPanelOpen(false)}
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: effectiveSiderWidth + sidePanelWidth,
            right: 0,
            zIndex: 39,
            background: "rgba(0, 0, 0, 0.12)",
          }}
        />
      )}
      {!focusMode && (panelDocked || panelOverlay) && (
        <div
          ref={panelRef}
          // kb-surface：启用背景图时改由「内容区透明度」滑杆统一控制，
          // 让侧栏和主区共用同一档不透明度（否则两边对不上）。
          className="side-panel-enter kb-surface"
          style={{
            position: "absolute",
            top: 0,
            left: effectiveSiderWidth,
            width: sidePanelWidth,
            bottom: 0,
            // v4：面板不再是白底毛玻璃卡片，直接透出窗口底色，与活动栏、标题栏连成一片；
            // 右侧白色「纸张」内容区自带圆角与投影，层次由它来区分（原型 .side）
            // 浮层盖在内容上，透明会露出底下的笔记列表，要用窗口底色
            background: panelOverlay ? "var(--ant-color-bg-layout)" : "transparent",
            boxShadow: panelOverlay ? "2px 0 12px rgba(0,0,0,0.15)" : undefined,
            overflow: "hidden",
            zIndex: 40,
          }}
        >
          <SidePanel />
        </div>
      )}
      {/* 可拖拽调节 SidePanel 宽度的手柄：绝对定位叠在 SidePanel 右边缘 */}
      {!focusMode && panelDocked && (
        <div
          ref={handleRef}
          role="separator"
          aria-orientation="vertical"
          aria-label="拖动调整面板宽度"
          onMouseDown={startPanelResize}
          onDoubleClick={() => setSidePanelWidth(SIDE_PANEL_DEFAULT_WIDTH)}
          title="拖动调整宽度（双击恢复默认）"
          style={{
            position: "absolute",
            top: 0,
            left: effectiveSiderWidth + sidePanelWidth - 2,
            width: 5,
            height: "100%",
            cursor: "col-resize",
            zIndex: 50,
            background: "transparent",
          }}
          className="kb-panel-resizer"
        />
      )}
      <Layout
        style={{
          // 主区让出 SidePanel 的宽度，避免被浮层遮挡。
          // 浮层只做出现/消失的动画，主区用 transition 平滑过渡 margin，
          // 二者解耦：sider 宽度永远不变（无 reflow 卡顿），只有这个 margin 在变化。
          //
          // 专注模式下 SidePanel 浮层本身被隐藏，但若仍套用旧 margin 会在主区
          // 左侧留出 ~280px 空白，所以这里用 focusMode 一并清掉
          marginLeft: !focusMode && panelDocked ? sidePanelWidth : 0,
          transition: "margin-left 180ms cubic-bezier(0.2, 0.8, 0.2, 1)",
        }}
      >
        {/* 标签栏只在笔记工作区渲染。刻意做成"不挂载"而非 TabBar 内部 early return：
            TabBar 注册了全局 Ctrl+W 关闭当前 tab，若在日记 / 待办页仍挂着，按 Ctrl+W
            会关掉一个屏幕上根本看不见的笔记 tab。不挂载则快捷键随之失效，语义才对。
            tabs store 不受影响（只是不渲染），切回笔记时标签原样还在。

            🔴 这里必须用 focusModeRaw 而不是上面那个 focusMode ——
            `focusMode = focusModeRaw || isPopoutWindow` 把两件事合并了：
            pop-out 是"单篇笔记的独立窗口"，给它挂一条全局标签栏是错的，
            所以 popout 一律不显示；而真正的专注模式则听用户的
            focusModeKeepTabs（默认开，否则专注模式下没有任何切换笔记的入口）。 */}
        {/* v4：平时标签在标题栏里；只有专注模式（标题栏隐藏）且用户开了「保留标签栏」时，才在这里单独占一行 */}
        {!isPopoutWindow &&
          focusModeRaw &&
          focusModeKeepTabs &&
          isNoteWorkspacePath(location.pathname) && <TabBar variant="row" />}
        {/* 更新已下载好的轻提示：放在 Content 外面单独一行 —— 编辑器页是 absolute 铺满 Content 的，
            放里面会被盖住。专注模式 / pop-out 不打扰 */}
        {!focusMode && <UpdateReadyStrip />}
        <Content
          // v4「纸张」：右 / 下各留 8px、圆角 12、淡投影（样式见 global.css .kb-sheet）；
          // 专注模式与 pop-out 窗口铺满，不做纸张
          className={
            [focusMode ? "" : "kb-sheet", isTintedPath(location.pathname) ? "kb-content-tinted" : ""]
              .filter(Boolean)
              .join(" ") || undefined
          }
          style={{
            // 🔴 四边一律写 longhand，不要再混用 `padding` shorthand。
            // 曾经写成 `padding: 24` + `paddingLeft/Right: isPopoutWindow ? 16 : undefined`，
            // React 是逐条 set style 的：shorthand 先展开成四边，随后两条 longhand 拿到
            // undefined 被置空，等于把左右padding 又删掉 —— 主窗口里左右实际是 0，
            // 只剩上下 24，页面左边贴着 ActivityBar、右边被滚动条顶出一条缝（看着不对称）。
            // popout 窗口用 OS 原生标题栏（decorations:true），顶部 ~32px 被系统占用，
            // 给内容让位，否则编辑器 topbar 会被系统标题栏盖住。
            paddingTop: isPopoutWindow ? 32 : focusMode ? 0 : 20,
            paddingBottom: focusMode ? 0 : 24,
            // v4 纸张内统一 24（原型 .pg 20/24）：页面标题左边线与卡片左边线对齐。
            // 之前是 12——内容直接贴着活动栏 / 面板时 24 显窄；现在纸张本身就是一块独立底板，按原型来
            paddingLeft: isPopoutWindow ? 16 : focusMode ? 0 : 24,
            paddingRight: isPopoutWindow ? 16 : focusMode ? 0 : 24,
            overflow: "auto",
            // 滚动条只占右侧，会让左右视觉留白差一个滚动条宽度；stable 让两侧都预留，
            // 顺带消掉「内容变长冒出滚动条时整页横向抖一下」。
            //
            // 🔴 但撑满型页面（日记 / 笔记编辑器，根节点是 absolute inset:0 的
            // .editor-page）要关掉：gutter 会把 padding box 左右各缩 8px，
            // 绝对定位的页面跟着缩，于是侧栏与正文之间、正文右侧各露出一条背景色竖缝，
            // 正文也比上方 Header 窄 16px 对不齐（用户反馈「中间有一条紫色的缝」）。
            // 这类页面自己在 .editor-body 里滚动，Content 这层从不滚动 → gutter 无用。
            scrollbarGutter: isFullBleedPath(location.pathname)
              ? "auto"
              : "stable both-edges",
          }}
        >
          <Outlet />
        </Content>
      </Layout>
      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        onOpenShortcuts={() => { setPaletteOpen(false); setShortcutsOpen(true); }}
      />
      <ShortcutsPanel open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
      <QuickCaptureAsrModal
        open={asrCaptureOpen}
        onClose={() => setAsrCaptureOpen(false)}
      />
      <QuickNoteCaptureModal
        open={quickNoteOpen}
        onClose={() => setQuickNoteOpen(false)}
      />
      {/* 状态直接取自全局更新状态（useUpdater），不用逐个传 */}
      <UpdateModal />
      {/* 更新后首次打开弹一次「新功能」 */}
      <WhatsNewModal />
      <AttachmentPreviewModal />
      <AiImportRequestHost />
      <AsrToggleController />
    </Layout>
    </div>
  );
}
