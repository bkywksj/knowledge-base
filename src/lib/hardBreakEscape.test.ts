import { describe, expect, it } from "vitest";
import { escapeBlockMarkersAfterHardBreak as fix } from "./hardBreakEscape";

const BS = "\\";

describe("escapeBlockMarkersAfterHardBreak", () => {
  it("段内换行后的「1.」「2.」不再被解析成有序列表（用户反馈的行末多出 \\）", () => {
    const src = [`**好习惯**：${BS}`, `1. 分成四份；${BS}`, `2. 记账；${BS}`, "3. 做预算；"].join("\n");
    expect(fix(src)).toBe([`**好习惯**：${BS}`, `1${BS}. 分成四份；${BS}`, `2${BS}. 记账；${BS}`, `3${BS}. 做预算；`].join("\n"));
  });

  it("无序列表 / 标题 / 引用 / setext 下划线标记同样转义", () => {
    const src = [`a${BS}`, "- b", "", `c${BS}`, "# d", "", `e${BS}`, "> f", "", `g${BS}`, "---"].join("\n");
    expect(fix(src)).toBe([`a${BS}`, `${BS}- b`, "", `c${BS}`, `${BS}# d`, "", `e${BS}`, `${BS}> f`, "", `g${BS}`, `${BS}---`].join("\n"));
  });

  it("不是段内换行（行尾是转义的字面反斜杠 / 空行隔开）就不动", () => {
    const src = [`a${BS}${BS}`, "1. 真列表", "", "b", "", "- 真列表"].join("\n");
    expect(fix(src)).toBe(src);
  });

  it("围栏代码块里的内容不动", () => {
    const src = ["```sh", `echo a ${BS}`, "- 参数", "```", `x${BS}`, "1. y"].join("\n");
    expect(fix(src)).toBe(["```sh", `echo a ${BS}`, "- 参数", "```", `x${BS}`, `1${BS}. y`].join("\n"));
  });

  it("列表项里缩进的续行也处理；已转义的不重复转义（幂等）", () => {
    const src = [`- 节省时间${BS}`, "  1. 时间就是金钱"].join("\n");
    const once = fix(src);
    expect(once).toBe([`- 节省时间${BS}`, `  1${BS}. 时间就是金钱`].join("\n"));
    expect(fix(once)).toBe(once);
  });

  it("CRLF 也认", () => {
    expect(fix(`a${BS}\r\n1. b`)).toBe(`a${BS}\r\n1${BS}. b`);
  });
});
