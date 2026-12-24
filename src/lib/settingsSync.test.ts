import { describe, expect, it } from "vitest";
import {
  contentHash,
  decide,
  deviceLabel,
  diffCategory,
  formatValue,
  parseProfile,
  shouldPushAfterPrompt,
  stableStringify,
  type AiModelSync,
  type CategoryState,
  type RemoteCategory,
} from "@/lib/settingsSync";

const remote = (hash: string, updatedAt = "2026-12-24T10:00:00Z"): RemoteCategory => ({
  hash,
  updatedAt,
  device: "Android 手机",
  data: {},
});

const st = (hash: string, remoteAt: string | null): CategoryState => ({ hash, remoteAt, seen: null });

describe("指纹", () => {
  it("键顺序不影响指纹", () => {
    expect(stableStringify({ b: 1, a: [1, { y: 2, x: 1 }] })).toBe(stableStringify({ a: [1, { x: 1, y: 2 }], b: 1 }));
    expect(contentHash({ a: 1, b: 2 })).toBe(contentHash({ b: 2, a: 1 }));
    expect(contentHash({ a: 1 })).not.toBe(contentHash({ a: 2 }));
  });
});

describe("decide", () => {
  it("远端还没有 → 上传", () => {
    expect(decide("h1", undefined, undefined)).toBe("upload");
    expect(decide("h1", st("h1", "t0"), undefined)).toBe("upload");
  });

  it("两边一样 → 只记状态；已记过 → 什么都不做", () => {
    expect(decide("h1", undefined, remote("h1"))).toBe("record");
    expect(decide("h1", st("h1", "2026-12-24T10:00:00Z"), remote("h1"))).toBe("none");
  });

  it("新设备第一次同步、远端和本机不同 → 问用户，不直接覆盖", () => {
    expect(decide("mine", undefined, remote("theirs"))).toBe("ask");
  });

  it("远端出了新版本 → 问；两边都改过也是问", () => {
    expect(decide("h1", st("h1", "t0"), remote("h2", "t1"))).toBe("ask");
    expect(decide("h3", st("h1", "t0"), remote("h2", "t1"))).toBe("ask");
  });

  it("远端没变、本机改过 → 上传；都没变 → 不动", () => {
    expect(decide("h2", st("h1", "t1"), remote("h1", "t1"))).toBe("upload");
    // 用户上次拒绝了远端版本：本机没变就不再问也不上传
    expect(decide("mine", st("mine", "t1"), remote("theirs", "t1"))).toBe("none");
  });
});

describe("shouldPushAfterPrompt", () => {
  it("两边都改过、用户保留本机 → 推本机的出去", () => {
    expect(shouldPushAfterPrompt(st("old", "t0"), "mine", "mine", "theirs")).toBe(true);
  });
  it("用户全部应用了远端 → 不推", () => {
    expect(shouldPushAfterPrompt(st("old", "t0"), "mine", "theirs", "theirs")).toBe(false);
  });
  it("本机没改过，只是没勾 → 不推", () => {
    expect(shouldPushAfterPrompt(st("mine", "t0"), "mine", "mine", "theirs")).toBe(false);
  });
  it("新设备第一次同步点「这次不用」→ 不推，不盖别的设备", () => {
    expect(shouldPushAfterPrompt(undefined, "mine", "mine", "theirs")).toBe(false);
  });
});

describe("diffCategory", () => {
  it("只列出不同的项，带中文名和可读取值", () => {
    const items = diffCategory(
      "typography",
      { editorLineHeight: 1.8, editorFontSize: 16, editorParagraphSpacing: 1.05 },
      { editorLineHeight: 1.6, editorFontSize: 16, editorParagraphSpacing: 0.6 },
      null,
    );
    expect(items.map((i) => i.id)).toEqual(["editorLineHeight", "editorParagraphSpacing"]);
    expect(items[0]).toMatchObject({ label: "行距", local: "1.8", remote: "1.6" });
    expect(items[1]).toMatchObject({ label: "段间距", local: "标准", remote: "适中" });
  });

  it("上次拒绝过、远端没再改的项不再问；远端又改了才问", () => {
    const seen = { editorLineHeight: 1.6, editorFontSize: 18 };
    const items = diffCategory(
      "typography",
      { editorLineHeight: 1.8, editorFontSize: 16 },
      { editorLineHeight: 1.6, editorFontSize: 20 },
      seen,
    );
    expect(items.map((i) => i.id)).toEqual(["editorFontSize"]);
  });

  it("模型按名字对应：新增 / 修改，本机独有的不动", () => {
    const m = (name: string, url: string): AiModelSync => ({
      name,
      provider: "deepseek",
      api_url: url,
      model_id: "deepseek-chat",
      max_context: null,
      max_tokens: null,
      limits_source: null,
      max_output: null,
    });
    const items = diffCategory(
      "aiModels",
      [m("A", "https://a"), m("只在本机", "https://x")],
      [m("A", "https://a2"), m("B", "https://b")],
      null,
    );
    expect(items.map((i) => [i.id, i.label])).toEqual([
      ["model:A", "模型「A」"],
      ["model:B", "新增模型「B」"],
    ]);
    expect(items[1].local).toBe("无");
  });

  it("应用行为里的开关和列表显示成人话", () => {
    const items = diffCategory(
      "appConfig",
      { reminder_sound_enabled: "true", enabled_views: '["notes"]' },
      { reminder_sound_enabled: "false", enabled_views: '["notes","tasks"]', "shortcut.quick_add": "Ctrl+Q" },
      null,
    );
    expect(items.map((i) => [i.label, i.local, i.remote])).toEqual([
      ["提醒音", "开", "关"],
      ["功能模块", "1 项", "2 项"],
      ["快捷键：quick_add", "未设置", "Ctrl+Q"],
    ]);
  });
});

describe("其它", () => {
  it("远端文件：没有 = 空；坏了 = null（不能覆盖）", () => {
    expect(parseProfile(null)).toEqual({ version: 1, categories: {} });
    expect(parseProfile("{oops")).toBeNull();
    expect(parseProfile('{"version":1}')).toBeNull();
  });

  it("设备名", () => {
    expect(deviceLabel("Mozilla/5.0 (Linux; Android 14; 23013RK75C)")).toBe("Android 手机");
    expect(deviceLabel("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")).toBe("Windows 电脑");
  });

  it("字体值", () => {
    expect(formatValue("editorHeadingFontFamily", "follow")).toBe("跟随正文");
    expect(formatValue("editorFontFamily", "kaiti")).toBe("楷体（霞鹜文楷优先）");
    expect(formatValue("editorFontFamily", "思源宋体")).toBe("思源宋体");
  });
});
