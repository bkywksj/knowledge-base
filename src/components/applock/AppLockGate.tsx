import { useEffect } from "react";
import { useAppStore } from "@/store";
import { AppLockScreen } from "./AppLockScreen";

/**
 * 必须盖在锁屏之上的弹窗用的 z-index（锁屏 `.kb-lock` 是 3000，antd 弹窗默认 1000）。
 *
 * 只给「关窗口 / 退出」流程的弹窗用：锁屏时点关闭按钮，Rust 已 prevent_close，窗口能不能
 * 关掉全看这几个弹窗；被锁屏盖住的话用户看不见，弹窗还把焦点锁在自己身上，连锁屏密码框都
 * 输不进去，界面像卡死了一样。其它弹窗（待办提醒等）不要用：它们在锁屏时本就不该露出来。
 */
export const ABOVE_APP_LOCK_Z_INDEX = 3100;

/**
 * 触发"用户仍在使用"的活动事件。任一事件发生即重置闲置计时器。
 * passive 监听，不影响滚动/触摸性能。
 */
const ACTIVITY_EVENTS = [
  "mousemove",
  "mousedown",
  "keydown",
  "wheel",
  "touchstart",
  "click",
] as const;

/**
 * 应用启动锁门禁。仅在主窗口挂载（见 App.tsx）。
 *
 * - appLocked=true → 整页渲染锁屏，主内容（AppRouter）根本不进 DOM，真正挡住偷看。
 * - appLocked=false → 正常渲染应用，并按"闲置自动锁定"设置启动计时器：
 *   人离开座位 N 分钟无操作 → 自动回到锁屏（公用电脑场景的关键防护）。
 */
export function AppLockGate({ children }: { children: React.ReactNode }) {
  const appLocked = useAppStore((s) => s.appLocked);
  const appLockEnabled = useAppStore((s) => s.appLockEnabled);
  const autoMinutes = useAppStore((s) => s.appLockAutoMinutes);

  useEffect(() => {
    // 仅在"已配置进入密码 + 开启了自动锁定 + 当前已解锁"时运行计时器
    if (!appLockEnabled || appLocked || autoMinutes <= 0) return;

    const timeoutMs = autoMinutes * 60 * 1000;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let lastReset = 0;

    const fire = () => {
      // 触发时再走 store action（内部会校验 appLockEnabled），避免闭包里读到陈旧态
      useAppStore.getState().lockAppNow();
    };
    const reset = () => {
      const now = Date.now();
      // 节流：mousemove 等高频事件最多每秒重置一次计时器，避免性能抖动
      if (now - lastReset < 1000) return;
      lastReset = now;
      if (timer) clearTimeout(timer);
      timer = setTimeout(fire, timeoutMs);
    };

    timer = setTimeout(fire, timeoutMs);
    ACTIVITY_EVENTS.forEach((evt) =>
      window.addEventListener(evt, reset, { passive: true }),
    );
    return () => {
      if (timer) clearTimeout(timer);
      ACTIVITY_EVENTS.forEach((evt) => window.removeEventListener(evt, reset));
    };
  }, [appLockEnabled, appLocked, autoMinutes]);

  if (appLocked) return <AppLockScreen />;
  return <>{children}</>;
}
