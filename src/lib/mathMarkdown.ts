/**
 * 公式 ↔ Markdown 的读写规则（纯函数 + markdown-it 规则，不依赖编辑器，便于单测）。
 *
 * 背景：公式节点原先没有 Markdown 序列化规则，tiptap-markdown 兜底写成
 * `<span data-latex="…">`，源码模式和 Obsidian 等软件里看到的是一串 HTML。
 *
 * 🔴 写成 `$…$` 之后，读入端必须在 markdown-it 阶段就把公式原样摘出来。如果等它解析完
 * 再从文本里找 `$…$`，LaTeX 里的 `\{`、`\,`、`\\` 已经被当成 Markdown 转义吃掉一个
 * 反斜杠，公式每存一次坏一次。所以读、写两端的规则放在同一个文件里，改一边要看另一边。
 *
 * `$…$` 表达不了的公式（为空、自身含 `$`、后面紧跟数字等）一律退回 HTML，保证不丢内容。
 */
import { findInlineMathRanges } from "./inlineMathRanges";

/** 结尾是奇数个反斜杠：后面再写 `$` 会变成转义的 `\$` */
function endsWithOddBackslash(s: string): boolean {
  return (/\\+$/.exec(s)?.[0].length ?? 0) % 2 === 1;
}

/** 这段 LaTeX 能否安全地放进 `$…$`（反引号会和行内代码抢配对，也排除） */
export function isInlineMathSafe(latex: string): boolean {
  return latex.trim() !== "" && !/[$`\n]/.test(latex) && !endsWithOddBackslash(latex);
}

/** 从 pos 处的 `$` 开始匹配行内公式，判定条件与 findInlineMathRanges 一致；不是公式返回 null */
export function matchInlineMathAt(
  src: string,
  pos: number,
  max: number = src.length,
): { latex: string; end: number } | null {
  if (src[pos] !== "$" || (pos > 0 && src[pos - 1] === "$")) return null;
  const close = src.indexOf("$", pos + 1);
  if (close < 0 || close >= max) return null;
  const latex = src.slice(pos + 1, close);
  if (!isInlineMathSafe(latex)) return null;
  // `$$` 双号边界、`$10` 这类货币写法都不算收尾
  if (close + 1 < max && /[$\d]/.test(src[close + 1])) return null;
  return { latex, end: close + 1 };
}

/**
 * 把正文文本切成「普通文字」和「手敲的 `$…$`」。
 * 后者重新打开时会按公式原文读取，写盘时就不能再做 Markdown 转义（`y^*` → `y^\*` 会弄坏公式）。
 */
export function splitLiteralMath(text: string): { text: string; raw: boolean }[] {
  const out: { text: string; raw: boolean }[] = [];
  let last = 0;
  for (const r of findInlineMathRanges(text)) {
    if (!isInlineMathSafe(r.latex)) continue;
    if (r.start > last) out.push({ text: text.slice(last, r.start), raw: false });
    out.push({ text: text.slice(r.start, r.end), raw: true });
    last = r.end;
  }
  if (last < text.length) out.push({ text: text.slice(last), raw: false });
  return out;
}

/** 文本里有没有落单的 `$`（如「花了 $5」）——同段公式若写成 `$…$`，会和它错误配对 */
export function hasStrayDollar(text: string): boolean {
  return splitLiteralMath(text).some((p) => !p.raw && p.text.includes("$"));
}

/** HTML 兜底写法。换行写成 &#10;：属性里出现空行会让 markdown-it 提前结束 HTML 块 */
export function mathToHtml(kind: "inline" | "block", latex: string): string {
  const attr = latex
    .replace(/&/g, "&amp;")
    .replace(/"/g, "&quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\|/g, "&#124;")
    .replace(/\r\n?|\n/g, "&#10;");
  return kind === "inline"
    ? `<span data-latex="${attr}" data-type="inline-math"></span>`
    : `<div data-latex="${attr}" data-type="block-math"></div>`;
}

/** 块级公式写进 `$$` 之间的内容；表达不了返回 null（改走 HTML） */
export function blockMathBody(latex: string): string | null {
  // 空行在 LaTeX 公式里没有意义，却会让 Markdown 把公式拆成几段
  const body = latex
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .filter((l) => l.trim() !== "")
    .join("\n")
    .trim();
  if (!body || body.includes("$$") || body.startsWith("$") || body.endsWith("$")) return null;
  if (/^\s*(`{3,}|~{3,})/m.test(body)) return null;
  return body;
}

/** markdown-it 的最小结构签名：它只是 tiptap-markdown 的传递依赖，本项目没有它的类型 */
interface BlockState {
  src: string;
  line: number;
  blkIndent: number;
  bMarks: number[];
  eMarks: number[];
  tShift: number[];
  sCount: number[];
  getLines(begin: number, end: number, indent: number, keepLastLF: boolean): string;
  push(type: string, tag: string, nesting: number): MathToken;
}
interface InlineState {
  src: string;
  pos: number;
  posMax: number;
  push(type: string, tag: string, nesting: number): MathToken;
}
interface MathToken {
  content: string;
  map: number[] | null;
  block: boolean;
}
export interface MathMarkdownIt {
  block: {
    ruler: {
      before(
        before: string,
        name: string,
        rule: (s: BlockState, start: number, end: number, silent: boolean) => boolean,
        opts?: { alt: string[] },
      ): void;
    };
  };
  inline: {
    ruler: {
      before(before: string, name: string, rule: (s: InlineState, silent: boolean) => boolean): void;
    };
  };
  renderer: { rules: Record<string, unknown> };
}

/** parse.setup 每次解析都会被调用，同一实例只注册一次 */
const patched = new WeakSet<MathMarkdownIt>();

export function installMathRules(md: MathMarkdownIt): void {
  if (patched.has(md)) return;
  patched.add(md);

  md.inline.ruler.before("escape", "inline_math", (state, silent) => {
    const m = matchInlineMathAt(state.src, state.pos, state.posMax);
    if (!m) return false;
    if (!silent) state.push("inline_math", "", 0).content = m.latex;
    state.pos = m.end;
    return true;
  });

  md.block.ruler.before(
    "fence",
    "block_math",
    (state, start, end, silent) => {
      if (state.sCount[start] - state.blkIndent >= 4) return false; // 缩进代码块
      const lineAt = (n: number) =>
        state.src.slice(state.bMarks[n] + state.tShift[n], state.eMarks[n]).trim();

      const first = lineAt(start);
      if (!first.startsWith("$$")) return false;
      const rest = first.slice(2).trim();
      // `$$\` 是「段内换行」写法的普通段落，里面的字符带 Markdown 转义，
      // 留给 migrateOpenMathStrings 在反转义之后处理
      if (rest === "\\" || rest.startsWith("$")) return false;

      let last = start;
      if (rest.includes("$$")) {
        if (rest.indexOf("$$") !== rest.length - 2) return false;
      } else {
        for (let n = start + 1; ; n++) {
          if (n >= end || state.sCount[n] < state.blkIndent) return false; // 没有收尾
          const line = lineAt(n);
          // 遇到空行或代码围栏就放弃：宁可不识别，也不能把后面的正文吞进公式
          if (line === "" || /^(`{3,}|~{3,})/.test(line)) return false;
          if (line.endsWith("$$")) {
            last = n;
            break;
          }
          if (line.includes("$$")) return false;
        }
      }
      const latex = state
        .getLines(start, last + 1, state.blkIndent, false)
        .trim()
        .slice(2, -2)
        .trim();
      if (!latex) return false;
      if (silent) return true;

      const token = state.push("block_math", "", 0);
      token.content = latex;
      token.block = true;
      token.map = [start, last + 1];
      state.line = last + 1;
      return true;
    },
    { alt: ["paragraph", "blockquote", "list"] },
  );

  md.renderer.rules.inline_math = (tokens: MathToken[], i: number) =>
    mathToHtml("inline", tokens[i].content);
  md.renderer.rules.block_math = (tokens: MathToken[], i: number) =>
    mathToHtml("block", tokens[i].content);
}
