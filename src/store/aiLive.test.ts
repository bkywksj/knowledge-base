import { beforeEach, describe, expect, it, vi } from "vitest";

const listeners = vi.hoisted(() => new Map<string, (e: { payload: unknown }) => void>());
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    listeners.set(name, cb);
    return () => listeners.delete(name);
  }),
}));

import { listen } from "@tauri-apps/api/event";
import {
  beginAiTurn,
  endAiTurn,
  ensureAiLiveListeners,
  getAiTurn,
  onAiTurnEnd,
  useAiLiveStore,
} from "./aiLive";

const emit = (name: string, payload: unknown) => listeners.get(name)!({ payload });
const token = (conversationId: number, content: string) => emit("ai:token", { conversationId, content });
const textOf = (id: number) => getAiTurn(id)?.rounds.map((r) => r.text).join("");

beforeEach(async () => {
  useAiLiveStore.setState({ turns: {} });
  await ensureAiLiveListeners();
});

describe("aiLive", () => {
  it("监听只注册一次", async () => {
    await ensureAiLiveListeners();
    onAiTurnEnd(() => {})();
    expect(listen).toHaveBeenCalledTimes(5);
  });

  it("页面卸载后（没有任何订阅者）仍继续累积", () => {
    beginAiTurn(1);
    const leave = onAiTurnEnd(() => {});
    token(1, "你");
    leave();
    token(1, "好");
    expect(textOf(1)).toBe("你好");
  });

  it("两个会话同时生成互不串", () => {
    beginAiTurn(1);
    beginAiTurn(2);
    token(1, "A");
    token(2, "B");
    expect([textOf(1), textOf(2)]).toEqual(["A", "B"]);
  });

  it("不是本窗口发起的会话不凭空长出卡片", () => {
    token(9, "x");
    expect(getAiTurn(9)).toBeNull();
  });

  it("正在生成时不能重复开始", () => {
    expect(beginAiTurn(1)).not.toBeNull();
    expect(beginAiTurn(1)).toBeNull();
  });

  it("结束时先等页面换好消息，再撤掉流式卡片", async () => {
    beginAiTurn(1);
    let liveDuringReload = false;
    const off = onAiTurnEnd(async (id) => {
      await Promise.resolve();
      liveDuringReload = getAiTurn(id) !== null;
    });
    emit("ai:done", 1);
    await vi.waitFor(() => expect(getAiTurn(1)).toBeNull());
    expect(liveDuringReload).toBe(true);
    off();
  });

  it("页面重拉失败也会收尾，不会一直显示生成中", async () => {
    beginAiTurn(1);
    const off = onAiTurnEnd(() => {
      throw new Error("boom");
    });
    await endAiTurn(1);
    expect(getAiTurn(1)).toBeNull();
    off();
  });

  it("上一轮迟到的收尾不影响新一轮", async () => {
    const now = vi.spyOn(Date, "now").mockReturnValue(1000);
    const old = beginAiTurn(1)!;
    await endAiTurn(1);
    now.mockReturnValue(2000);
    beginAiTurn(1);
    now.mockRestore();
    await endAiTurn(1, old);
    expect(getAiTurn(1)?.startedAt).toBe(2000);
  });
});
