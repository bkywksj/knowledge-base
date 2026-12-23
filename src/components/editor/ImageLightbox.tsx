import { useEffect, useRef, useState, type RefObject } from "react";
import { Image } from "antd";
import { useIsMobile } from "@/hooks/useIsMobile";

/**
 * 编辑器图片「双击放大」浮层（手机端为单击）。
 *
 * 背景：编辑器里的图片由 tiptap-extension-resize-image 渲染成原生 <img>（包括表格
 * 单元格内的图、figure 图注里的图），原生 <img> 没有任何「查看大图」能力，用户双击
 * 也只会选中节点，看不到大图。
 *
 * 方案：在编辑器容器上做事件委托，双击任意 <img> 即用 Ant Design 的 Image 预览
 * （自带缩放 / 旋转 / 拖拽）打开大图。好处：
 *   1. 不改动 resize-image 的 NodeView，零侵入，保留原拖拽缩放手柄。
 *   2. 事件委托天然覆盖表格 / 分栏 / figure 内的所有图片。
 *   3. 直接用 DOM 里的 currentSrc —— 明文图(asset://)与加密图(blob:)都能正确放大。
 *
 * 手机端用单击：双击不是触屏习惯，第一下点击会把光标放进正文、弹出键盘、页面跟着滚，
 * 第二下就落到了别的图上（用户反馈：想看第一张，结果打开了第二张）。
 * 但习惯双击的用户还是会点两下：第一下已打开大图，第二下落在还在放大动画里的浮层空白处，
 * 大图一闪就关了（实测复现）。所以打开后很短一段时间内的「关闭」一律忽略。
 */
const IGNORE_CLOSE_MS = 500;

export function ImageLightbox({
  containerRef,
}: {
  containerRef: RefObject<HTMLElement | null>;
}) {
  const [src, setSrc] = useState<string | null>(null);
  const openedAtRef = useRef(0);
  const isMobile = useIsMobile();

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;

    const onOpen = (e: MouseEvent) => {
      const target = e.target as HTMLElement | null;
      if (!target || target.tagName !== "IMG") return;
      // 白板块的预览图不是「一张图」而是「一块可编辑画布的封面」——
      // 双击它的语义是进画布编辑，不是放大看图。这里放行给白板自己处理，
      // 否则用户双击白板只会弹出一个看图浮层，永远进不去编辑。
      if (target.closest("[data-kb-whiteboard]")) return;
      const img = target as HTMLImageElement;
      const url = img.currentSrc || img.src;
      if (!url) return;
      // 阻止双击默认的选词 / 节点选中，避免与放大冲突
      e.preventDefault();
      e.stopPropagation();
      // 手机上点图会让正文获得焦点、弹出键盘，收起来，免得看图时页面在底下乱跳
      if (isMobile) (document.activeElement as HTMLElement | null)?.blur();
      openedAtRef.current = Date.now();
      setSrc(url);
    };

    const type = isMobile ? "click" : "dblclick";
    el.addEventListener(type, onOpen);
    return () => el.removeEventListener(type, onOpen);
  }, [containerRef, isMobile]);

  return (
    // 自身不显示，仅作为受控预览的载体；双击后由 visible 打开大图浮层
    <Image
      style={{ display: "none" }}
      src={src ?? ""}
      // 手机端样式（关闭按钮让开状态栏、点空白关闭）见 mobile.css 的 .kb-lightbox-mobile
      classNames={isMobile ? { popup: { root: "kb-lightbox-mobile" } } : undefined}
      preview={{
        visible: !!src,
        onVisibleChange: (v) => {
          if (v) return;
          // 手机上双击的第二下会立刻点到浮层空白处，别让它把刚打开的大图关掉
          if (isMobile && Date.now() - openedAtRef.current < IGNORE_CLOSE_MS) return;
          setSrc(null);
        },
      }}
    />
  );
}
