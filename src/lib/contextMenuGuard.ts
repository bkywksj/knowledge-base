/**
 * 右键时要不要保留 WebView 原生菜单（剪切 / 复制 / 粘贴 / 全选）。
 *
 * 保留的两种情况：
 * 1. 在输入区里：`input` / `textarea` / `[contenteditable='true']`；
 * 2. 在一段已选中的文字上右键 —— 比如阅读模式（编辑器是 `contenteditable="false"`）、
 *    只读预览里选了字，要能右键「复制」。点在选区外面不算，仍吞掉默认菜单。
 */
export function shouldKeepNativeContextMenu(e: MouseEvent): boolean {
  const target = e.target;
  if (!(target instanceof Element)) return false;
  if (target.closest("input, textarea, [contenteditable='true']")) return true;
  return isOnTextSelection(e.clientX, e.clientY);
}

/** 坐标是否落在当前（非空）文字选区的某个矩形里 */
function isOnTextSelection(x: number, y: number): boolean {
  const sel = window.getSelection();
  if (!sel || sel.isCollapsed || sel.rangeCount === 0) return false;
  if (sel.toString().trim() === "") return false;
  for (let i = 0; i < sel.rangeCount; i++) {
    const rects = sel.getRangeAt(i).getClientRects();
    for (const r of Array.from(rects)) {
      if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return true;
    }
  }
  return false;
}

/**
 * 全局右键菜单守卫：在 window 上拦截 contextmenu 事件，阻止 WebView 默认菜单
 * （「返回 / 刷新 / 另存为 / 打印」之类）出现在桌面应用里。
 *
 * 白名单见 `shouldKeepNativeContextMenu`。目前主窗口的守卫挂在 `AppLayout` 根节点上
 * （同一个判断），本函数留给独立窗口按需使用。
 *
 * @returns 卸载函数。一般无需调用（应用整个生命周期都需要守卫）
 */
export function installContextMenuGuard(): () => void {
  const handler = (e: MouseEvent) => {
    if (shouldKeepNativeContextMenu(e)) return;
    e.preventDefault();
  };
  window.addEventListener("contextmenu", handler);
  return () => window.removeEventListener("contextmenu", handler);
}
