/**
 * 正在生成的 AI 回复（全局，不持久化）。
 *
 * 后端生成一旦开始就不依赖页面：用户切到别的栏目，它照样在跑、照样发 `ai:*` 事件。
 * 所以累积进度和监听事件都不能放在页面组件里 —— 页面一卸载就没人接 token，
 * 切回来只剩一条提问，看着像断联了。这里常驻监听，页面只负责显示。
 *
 * 按会话分开存，几个会话可以同时生成。PC 对话页、手机对话页、笔记 AI 抽屉共用。
 *
 * 不监听 `ai:error`：上下文超长时后端会先发一次 error 再自动减历史重试，按事件收尾会把
 * 一次能成功的回复提前判死。失败以 sendMessage 的 reject 为准，由发起方调 {@link endAiTurn}。
 */
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import type { SkillCall } from "@/types";
import {
  liveAppendReasoning,
  liveAppendToken,
  liveStartRound,
  liveUpsertCall,
  newLiveTurn,
  type LiveTurn,
} from "@/components/ai/turnModel";

interface AiLiveStore {
  /** 会话 id → 正在生成的这一轮 */
  turns: Record<number, LiveTurn>;
}

export const useAiLiveStore = create<AiLiveStore>(() => ({ turns: {} }));

type TurnEndHandler = (convId: number) => void | Promise<void>;
const endHandlers = new Set<TurnEndHandler>();

function updateTurn(convId: number, fn: (t: LiveTurn) => LiveTurn) {
  useAiLiveStore.setState((s) => {
    const cur = s.turns[convId];
    return cur ? { turns: { ...s.turns, [convId]: fn(cur) } } : s;
  });
}

let ready: Promise<void> | null = null;

/** 注册事件监听；整个应用只注册一次，不解绑。发送前要等它完成，否则可能丢开头几个字 */
export function ensureAiLiveListeners(): Promise<void> {
  ready ??= Promise.all([
    listen<{ conversationId: number; round: number }>("ai:round", ({ payload: p }) =>
      updateTurn(p.conversationId, (t) => liveStartRound(t, p.round)),
    ),
    listen<{ conversationId: number; content: string }>("ai:token", ({ payload: p }) =>
      updateTurn(p.conversationId, (t) => liveAppendToken(t, p.content)),
    ),
    // 同一次工具调用会多次触发（running → ok/error），按 id 覆盖
    listen<SkillCall & { conversationId: number }>("ai:tool_call", ({ payload: p }) =>
      updateTurn(p.conversationId, (t) => liveUpsertCall(t, p)),
    ),
    listen<{ conversationId: number; content: string }>("ai:reasoning", ({ payload: p }) =>
      updateTurn(p.conversationId, (t) => liveAppendReasoning(t, p.content)),
    ),
    listen<number>("ai:done", ({ payload }) => void endAiTurn(payload)),
  ]).then(
    () => undefined,
    (e) => {
      ready = null; // 下次再试
      throw e;
    },
  );
  return ready;
}

/** 某个会话正在生成的这一轮（组件里用，随事件刷新） */
export function useAiTurn(convId: number | null | undefined): LiveTurn | null {
  return useAiLiveStore((s) => (convId == null ? null : (s.turns[convId] ?? null)));
}

/** 同步读取，给事件回调用 */
export function getAiTurn(convId: number): LiveTurn | null {
  return useAiLiveStore.getState().turns[convId] ?? null;
}

/**
 * 标记会话开始生成。同步生效，兼作防重复发送的锁：
 * 已经在生成时返回 null，调用方应直接放弃这次发送。
 */
export function beginAiTurn(convId: number): LiveTurn | null {
  if (getAiTurn(convId)) return null;
  const turn = newLiveTurn(convId);
  useAiLiveStore.setState((s) => ({ turns: { ...s.turns, [convId]: turn } }));
  return turn;
}

/**
 * 结束一轮：先让页面换上已存库的消息列表，再撤掉流式卡片，中间不会空一下。
 *
 * @param turn 只结束这一轮；它已经结束、会话又开始了新一轮时什么都不做
 */
export async function endAiTurn(convId: number, turn?: LiveTurn): Promise<void> {
  const startedAt = getAiTurn(convId)?.startedAt;
  if (turn && turn.startedAt !== startedAt) return;
  await Promise.allSettled([...endHandlers].map(async (h) => h(convId)));
  useAiLiveStore.setState((s) => {
    if (startedAt === undefined || s.turns[convId]?.startedAt !== startedAt) return s;
    const turns = { ...s.turns };
    delete turns[convId];
    return { turns };
  });
}

/** 任一会话的一轮结束时回调（页面在这里重拉消息），返回取消函数 */
export function onAiTurnEnd(handler: TurnEndHandler): () => void {
  void ensureAiLiveListeners().catch((e) => console.error("[aiLive] 监听 AI 事件失败:", e));
  endHandlers.add(handler);
  return () => {
    endHandlers.delete(handler);
  };
}

// ─── PC 对话页上次看的会话 ─────────────────────────
// 切走再回来要停在原来那个会话，否则得自己在列表里找回正在生成的那条

let lastConvId: number | null = null;
export const getLastAiConvId = () => lastConvId;
export const setLastAiConvId = (id: number | null) => {
  lastConvId = id;
};
