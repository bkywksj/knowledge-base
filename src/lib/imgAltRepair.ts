/**
 * 图片 alt 文字清洗 + 被截断的 <img> 标签修复。
 *
 * 背景：Word 会给图片自动生成替代文字，形如「文本\n\n描述已自动生成」——中间带空行。
 * mammoth 把它原样写进 `<img alt="...">`，而笔记正文按 Markdown 解析（markdown-it html:true），
 * HTML 块遇到空行就结束，于是一个 `<img>` 被拆成两段纯文本，图片显示成源码。
 * 一旦在编辑器里保存过，截断出来的文字还会被转义成 `&lt;img ... /&gt;` 落库。
 *
 * 这里提供两件事：
 * - {@link cleanImageAlt}：导入时把 alt 压成一行，并丢掉 Office 自动生成的描述
 * - {@link repairBrokenImgTags}：编辑器加载正文前，把上述两种坏形态拼回成完整的 `<img>`
 */

/** Office 自动生成的替代文字后缀（中 / 英），这类描述对阅读没有价值，整段丢掉 */
const OFFICE_AUTO_ALT = /(描述已自动生成|Description automatically generated)\s*$/i;

/** alt 压成一行；Office 自动生成的描述返回空串 */
export function cleanImageAlt(alt: string | null | undefined): string {
  if (!alt) return "";
  const oneLine = alt.replace(/\s+/g, " ").trim();
  return OFFICE_AUTO_ALT.test(oneLine) ? "" : oneLine;
}

/** 属性串里：alt 走清洗，其余含换行的引号值压成一行 */
function cleanAttrs(attrs: string): string {
  return attrs
    .replace(/\balt="([^"]*)"/, (_m, alt: string) => `alt="${cleanImageAlt(alt)}"`)
    .replace(/="([^"]*\n[^"]*)"/g, (_m, v: string) => `="${v.replace(/\s+/g, " ").trim()}"`);
}

/** Markdown 序列化时加的反斜杠转义（`kb\_assets` → `kb_assets`） */
function unescapeMarkdown(s: string): string {
  return s.replace(/\\([\\`*_{}[\]()#+\-.!~|])/g, "$1");
}

// 形态一：未保存过的原始 HTML，引号值里跨行
const RAW_IMG = /<img\s([^>]*?\n[^>]*?)\s*\/?>/g;
// 形态二：保存过、被转义的残片；只认指向本地附件的，避免误改用户写的 HTML 示例文字
const ESCAPED_IMG = /\\?&lt;img\s((?:[^&]|&(?!gt;))*?)\s*\/?&gt;/g;

/** 把被空行截断的 `<img>` 修回完整标签；没有可修的内容时原样返回（同一引用） */
export function repairBrokenImgTags(md: string): string {
  if (!md.includes("img")) return md;
  let out = md.replace(RAW_IMG, (whole, attrs: string) =>
    /\balt="[^"]*\n/.test(attrs) ? `<img ${cleanAttrs(attrs)} />` : whole,
  );
  out = out.replace(ESCAPED_IMG, (whole, attrs: string) => {
    if (!attrs.includes("\n")) return whole;
    const plain = unescapeMarkdown(attrs);
    if (!/\bsrc="kb-asset:\/\//.test(plain)) return whole;
    return `<img ${cleanAttrs(plain)} />`;
  });
  return out === md ? md : out;
}
