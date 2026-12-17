/**
 * 全局关掉输入框的「自动纠正 / 自动首字母大写」。
 *
 * 背景：macOS 上 Tauri 跑在系统 WKWebView（Safari 内核）里，会继承系统的
 * 「自动纠正拼写」「自动将字词首字母大写」（系统默认开着）。输入框不写关闭属性时，
 * 用户名敲 `root` + 空格会被改成 `Root`，主机、路径、命令同理 —— 这些框里的内容
 * 大小写敏感，被改了用户还不一定发现。Windows 的 WebView2（Chromium 内核）没有这个行为。
 *
 * 2026-12-17 在 macOS 15 真机上逐个属性实测（WKWebView + 系统级按键）：
 *   - 不加属性 / 只加 autocapitalize=off / 只加 autocomplete=off → 仍变成 `Root`
 *   - 只加 autocorrect=off 或只加 spellcheck=false → 保持 `root`
 * 所以真正起作用的是 autocorrect / spellcheck；autocapitalize 顺手一起关（iOS 上要它）。
 *
 * 做法：焦点进入输入框时（focusin，capture）补上三个属性 —— 全站输入框逐个写
 * 不现实，新加的框也容易漏。只补元素**自己没写**的属性，单个框需要保留时自己写明
 * （如 `spellCheck` 为 true），或给它 / 它的祖先加 `data-allow-autocorrect`。
 * focusin 发生在用户敲第一个键之前，补上即生效（真机验证过）。Windows 上加了也无害。
 */

/** 会出现自动纠正的 input 类型（空字符串 = 没写 type，即 text） */
const TEXT_INPUT_TYPES = new Set(["", "text", "search", "url", "email", "tel", "password"]);

const ATTRS: ReadonlyArray<[string, string]> = [
  ["autocorrect", "off"],
  ["spellcheck", "false"],
  ["autocapitalize", "off"],
];

function shouldPatch(el: EventTarget | null): el is HTMLInputElement | HTMLTextAreaElement {
  const isTextField =
    el instanceof HTMLTextAreaElement ||
    (el instanceof HTMLInputElement && TEXT_INPUT_TYPES.has((el.getAttribute("type") ?? "").toLowerCase()));
  return isTextField && el.closest("[data-allow-autocorrect]") === null;
}

let installed = false;

/** 在首帧渲染前调用一次；重复调用无副作用。 */
export function installNoAutocorrect() {
  if (installed || typeof document === "undefined") return;
  installed = true;
  document.addEventListener(
    "focusin",
    (e) => {
      const el = e.target;
      if (!shouldPatch(el)) return;
      for (const [name, value] of ATTRS) {
        if (!el.hasAttribute(name)) el.setAttribute(name, value);
      }
    },
    { capture: true },
  );
}
