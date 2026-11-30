import { describe, expect, it } from "vitest";
import { cleanImageAlt, repairBrokenImgTags } from "./imgAltRepair";

describe("cleanImageAlt", () => {
  it("Office 自动生成的描述整段丢掉", () => {
    expect(cleanImageAlt("文本\n\n描述已自动生成")).toBe("");
    expect(cleanImageAlt("图形用户界面, 文本, 应用程序, 电子邮件\n\n描述已自动生成")).toBe("");
    expect(cleanImageAlt("A screenshot\n\nDescription automatically generated")).toBe("");
  });

  it("普通 alt 压成一行保留", () => {
    expect(cleanImageAlt("流程图\n第二行")).toBe("流程图 第二行");
    expect(cleanImageAlt(undefined)).toBe("");
  });
});

describe("repairBrokenImgTags", () => {
  it("未保存过的原始 HTML：alt 跨空行 → 修回一行", () => {
    const md =
      '<p>前文</p><p><img alt="文本\n\n描述已自动生成" src="kb-asset://kb_assets/images/71/word-1.png" /></p>';
    expect(repairBrokenImgTags(md)).toBe(
      '<p>前文</p><p><img alt="" src="kb-asset://kb_assets/images/71/word-1.png" /></p>',
    );
  });

  it("保存过的转义残片 → 还原成图片，去掉 Markdown 转义", () => {
    const md =
      '前文\n\n&lt;img alt="文本\n\n描述已自动生成" src="kb-asset://kb\\_assets/images/71/word-1795533811378-7.png" /&gt;\n\n## 相关法律条例';
    expect(repairBrokenImgTags(md)).toBe(
      '前文\n\n<img alt="" src="kb-asset://kb_assets/images/71/word-1795533811378-7.png" />\n\n## 相关法律条例',
    );
  });

  it("多张图都修", () => {
    const one = (n: number) =>
      `&lt;img alt="文本\n\n描述已自动生成" src="kb-asset://kb\\_assets/images/71/word-${n}.png" /&gt;`;
    const out = repairBrokenImgTags(`${one(1)}\n\n${one(2)}`);
    expect(out).toBe(
      '<img alt="" src="kb-asset://kb_assets/images/71/word-1.png" />\n\n<img alt="" src="kb-asset://kb_assets/images/71/word-2.png" />',
    );
  });

  it("用户自己写的 HTML 示例文字、正常图片不动", () => {
    const samples = [
      '&lt;img alt="a\nb" src="https://example.com/x.png" /&gt;',
      '&lt;img src="kb-asset://kb_assets/images/1/a.png" /&gt;',
      '<img alt="正常" src="kb-asset://kb_assets/images/1/a.png" />',
      "没有图片的正文",
    ];
    for (const s of samples) expect(repairBrokenImgTags(s)).toBe(s);
  });
});
