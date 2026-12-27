/**
 * 开发版 / 正式版 —— 与后端同一个结论。
 *
 * 后端（`src-tauri/src/app_flavor.rs`）在页面脚本运行前注入 `window.__KB_DEV_BUILD__`，
 * 值等于后端的 `cfg!(debug_assertions)`；数据目录、`dev-` 前缀等后端逻辑都按它分。
 *
 * 不再直接用 `import.meta.env.DEV`：它只在 Vite 开发服务器下为真，
 * `tauri build --debug` 出来的调试版会被误判成正式版，偏好写进正式版的 settings.json。
 * 只有拿不到注入值时（纯浏览器预览、单元测试）才退回它。
 */
declare global {
  interface Window {
    __KB_DEV_BUILD__?: boolean;
  }
}

export const IS_DEV_BUILD: boolean =
  typeof window !== "undefined" && typeof window.__KB_DEV_BUILD__ === "boolean"
    ? window.__KB_DEV_BUILD__
    : import.meta.env.DEV;

/** 偏好文件名：开发版 dev-settings.json，正式版 settings.json（与后端 `services::sync` 同口径） */
export const SETTINGS_STORE_FILE = IS_DEV_BUILD ? "dev-settings.json" : "settings.json";
