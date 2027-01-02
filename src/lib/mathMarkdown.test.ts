import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";
import {
  blockMathBody,
  hasStrayDollar,
  installMathRules,
  isInlineMathSafe,
  mathToHtml,
  splitLiteralMath,
  type MathMarkdownIt,
} from "./mathMarkdown";

// markdown-it 是 tiptap-markdown 的传递依赖，从它的位置解析，保证测的就是编辑器实际用的那份
const require = createRequire(import.meta.url);
const markdownit = createRequire(require.resolve("tiptap-markdown"))("markdown-it");

function render(src: string): string {
  const md = markdownit({ html: true, linkify: true, breaks: true });
  installMathRules(md as MathMarkdownIt);
  return md.render(src);
}

/** 渲染结果里的公式原文 */
function formulas(src: string): string[] {
  return [...render(src).matchAll(/data-latex="([^"]*)"/g)].map((m) =>
    m[1]
      .replace(/&#10;/g, "\n")
      .replace(/&#124;/g, "|")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&quot;/g, '"')
      .replace(/&amp;/g, "&"),
  );
}

describe("公式写出再读回，内容逐字不变", () => {
  const samples = [
    "a+b",
    "\\{x\\,|\\,x>0\\}",
    "a_{1}*b*c_{2}",
    "a<b \\& c",
    "\\begin{matrix}a & b \\\\ c & d\\end{matrix}",
    "x^* + y^*",
    "[a](b)",
  ];

  it.each(samples)("行内 %s", (latex) => {
    expect(isInlineMathSafe(latex)).toBe(true);
    expect(formulas(`前文$${latex}$后文`)).toEqual([latex]);
  });

  it.each([...samples, "a &= b \\\\\n- c &= d", "# x\n= y\n> z"])("块级 %s", (latex) => {
    expect(formulas(`前文\n\n$$\n${blockMathBody(latex)}\n$$\n\n后文`)).toEqual([latex]);
  });

  it.each([...samples, "5\\$", "a\n\nb", ""])("HTML 兜底 %s", (latex) => {
    expect(formulas(mathToHtml("block", latex))).toEqual([latex]);
    expect(formulas(`前${mathToHtml("inline", latex)}后`)).toEqual([latex]);
  });

  it("列表、引用里的块级公式", () => {
    expect(formulas("- 项\n\n  $$\n  a\\\\\n  b\n  $$\n\n- 项2")).toEqual(["a\\\\\nb"]);
    expect(formulas("> $$\n> a\\{b\\}\n> $$")).toEqual(["a\\{b\\}"]);
  });

  it("管道表格里的 | 写成 \\| 能还原", () => {
    expect(formulas("| h |\n| --- |\n| $\\|x\\|$ |")).toEqual(["|x|"]);
    expect(formulas("| h |\n| --- |\n| $\\\\|x\\\\|$ |")).toEqual(["\\|x\\|"]);
  });
});

describe("不该当成公式的内容", () => {
  it.each([
    "花了 $5 和 $10",
    "`$a$`",
    "```\n$$\nx\n$$\n```",
    "\\$a\\$",
    "$PATH 和 `$HOME`",
    "    $$x$$",
  ])("%s", (src) => {
    expect(formulas(src)).toEqual([]);
  });

  it("没有收尾的 $$ 不吞后面的正文", () => {
    const html = render("$$\n第一行\n\n第二段\n\n```\necho $$\n```\n");
    expect(html).not.toContain("data-latex");
    expect(html).toContain("第二段");
  });
});

describe("写盘规则", () => {
  it("$…$ 表达不了的公式不走 $", () => {
    for (const bad of ["", "  ", "5\\$", "a`b", "a\nb", "a\\"]) expect(isInlineMathSafe(bad)).toBe(false);
    for (const bad of ["", "a$$b", "$x$", "```\na"]) expect(blockMathBody(bad)).toBeNull();
  });

  it("块级公式去掉空行", () => {
    expect(blockMathBody("a\n\n b\n")).toBe("a\n b");
  });

  it("手敲的 $…$ 单独切出来，不参与转义", () => {
    expect(splitLiteralMath("设 $y^*$ 为*值*")).toEqual([
      { text: "设 ", raw: false },
      { text: "$y^*$", raw: true },
      { text: " 为*值*", raw: false },
    ]);
  });

  it("识别落单的 $", () => {
    expect(hasStrayDollar("花了 $5，")).toBe(true);
    expect(hasStrayDollar("设 $x$ 为")).toBe(false);
  });
});
