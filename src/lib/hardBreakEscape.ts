/**
 * 段内换行（hardBreak）后面紧跟「看起来像块标记」的行 —— 转义掉，别让 Markdown 把它解析成新块。
 *
 * 背景（用户反馈：手机端有序列表行末多出「\」）：段内换行在 Markdown 里写成行尾 `\`。
 * Word / 网页粘贴来的「1. xxx」「- xxx」常常只是段内换行隔开的普通文字，序列化后是：
 *
 *     **花钱和理财的好习惯**：\
 *     1. 把每月的开支分成四份；\
 *     2. 养成记账的习惯；\
 *
 * 重新解析时，CommonMark 允许「1.」开头的行打断段落 → 变成真的有序列表，
 * 而上一行行尾的 `\` 后面已经没有同段内容，就成了字面上的反斜杠显示出来。
 *
 * 处理：hardBreak 之后的行若以 `1.` `1)` `-` `+` `*` `#` `>` 或 setext 下划线开头，在标记前补 `\`
 * （`1\.`、`\-` 渲染出来仍是原样文字）。读入前做一遍能修好已经存坏的笔记，写盘前做一遍让 .md 文件本身就是对的。
 * 围栏代码块里的行不动。
 */

const FENCE = /^ {0,3}(`{3,}|~{3,})/;

/** 行尾是否是段内换行：奇数个反斜杠（偶数个是转义出来的字面反斜杠） */
function endsWithHardBreak(line: string): boolean {
  const s = line.endsWith("\r") ? line.slice(0, -1) : line;
  let n = 0;
  for (let i = s.length - 1; i >= 0 && s[i] === "\\"; i--) n++;
  return n % 2 === 1;
}

function escapeLeadingMarker(line: string): string {
  return line
    .replace(/^(\s*)(\d{1,9})([.)])(?=\s|$)/, "$1$2\\$3")
    .replace(/^(\s*)([-+*])(?=\s|$)/, "$1\\$2")
    .replace(/^(\s*)(#{1,6})(?=\s|$)/, "$1\\$2")
    .replace(/^(\s*)>/, "$1\\>")
    .replace(/^(\s*)(=+|-{2,})(\s*\r?)$/, "$1\\$2$3");
}

export function escapeBlockMarkersAfterHardBreak(md: string): string {
  if (!md || (!md.includes("\\\n") && !md.includes("\\\r\n"))) return md;
  const lines = md.split("\n");
  let fence: string | null = null;
  let changed = false;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const m = FENCE.exec(line);
    if (fence) {
      if (m && m[1][0] === fence[0] && m[1].length >= fence.length && line.trim() === m[1]) fence = null;
      continue;
    }
    if (m) {
      fence = m[1];
      continue;
    }
    if (i === 0 || !endsWithHardBreak(lines[i - 1])) continue;
    const next = escapeLeadingMarker(line);
    if (next !== line) {
      lines[i] = next;
      changed = true;
    }
  }
  return changed ? lines.join("\n") : md;
}
