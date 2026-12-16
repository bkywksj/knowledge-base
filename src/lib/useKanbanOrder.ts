import { useCallback, useEffect, useRef, useState } from "react";
import { configApi } from "@/lib/api";

/**
 * 看板列内手动排序 + 多条置顶（通用，与条目类型无关）。
 *
 * - 数据存在 app_config（configApi）里，按 `storageKey` 区分不同看板，
 *   值是 JSON：`{ pinned: string[], order: string[] }`，id 统一转成字符串，
 *   这样待办任务（数字 id）和笔记任务（复合 id）都能复用。
 * - `pinned`：置顶条目，按数组顺序排在列首；可以多条，置顶条目之间也能拖拽调整顺序。
 * - `order`：非置顶条目的相对顺序（全局一份，不分列——卡片换列后仍保留相对位置）。
 *   从没手动排过的条目（不在 order 里）排在已排序条目之前，保持传入时的自然顺序，
 *   这样新建的条目会出现在列顶部（置顶区之下），不会被埋到底部。
 */
export interface KanbanOrderState {
  pinned: string[];
  order: string[];
}

/** order 列表上限：防止已删除条目的 id 无限累积 */
const MAX_ORDER_LEN = 3000;

function parseState(raw: string | null | undefined): KanbanOrderState {
  if (!raw) return { pinned: [], order: [] };
  try {
    const v = JSON.parse(raw);
    const toArr = (x: unknown) =>
      Array.isArray(x) ? x.filter((i) => typeof i === "string" || typeof i === "number").map(String) : [];
    return { pinned: toArr(v?.pinned), order: toArr(v?.order) };
  } catch {
    return { pinned: [], order: [] };
  }
}

/**
 * 按「置顶在前（按置顶顺序）→ 未手动排序的条目（保持原顺序）→ 已排序条目（按 order）」排列。
 * 纯函数，方便单测。
 */
export function sortKanbanItems<T>(
  items: T[],
  getId: (item: T) => string,
  state: KanbanOrderState,
): T[] {
  const pinIdx = new Map(state.pinned.map((id, i) => [id, i]));
  const ordIdx = new Map(state.order.map((id, i) => [id, i]));
  const pinned: T[] = [];
  const fresh: T[] = [];
  const ordered: T[] = [];
  for (const it of items) {
    const id = getId(it);
    if (pinIdx.has(id)) pinned.push(it);
    else if (ordIdx.has(id)) ordered.push(it);
    else fresh.push(it);
  }
  pinned.sort((a, b) => pinIdx.get(getId(a))! - pinIdx.get(getId(b))!);
  ordered.sort((a, b) => ordIdx.get(getId(a))! - ordIdx.get(getId(b))!);
  return [...pinned, ...fresh, ...ordered];
}

/**
 * 把 `dragId` 插到某列显示顺序 `columnIds` 的 `index` 位置后，算出新的排序状态。
 * - 置顶条目只能落在置顶区内、非置顶条目只能落在置顶区之后（越界会被夹回边界），
 *   置顶状态不会因为拖拽而改变——置顶 / 取消置顶走 togglePin。
 * - 只改动本列涉及的 id，其它列的相对顺序保持不变。
 * 纯函数，方便单测。
 */
export function moveKanbanItem(
  state: KanbanOrderState,
  columnIds: string[],
  dragId: string,
  index: number,
): KanbanOrderState {
  const pinnedSet = new Set(state.pinned);
  const isPinned = pinnedSet.has(dragId);
  const without = columnIds.filter((id) => id !== dragId);
  // index 是按「含被拖条目」的显示列表算的，同列下移时要减掉它自己占的位置
  const oldIdx = columnIds.indexOf(dragId);
  let target = oldIdx >= 0 && oldIdx < index ? index - 1 : index;
  const pinCount = without.filter((id) => pinnedSet.has(id)).length;
  target = isPinned
    ? Math.min(Math.max(target, 0), pinCount)
    : Math.min(Math.max(target, pinCount), without.length);
  const next = [...without.slice(0, target), dragId, ...without.slice(target)];

  if (isPinned) {
    const colPinned = next.filter((id) => pinnedSet.has(id));
    const colSet = new Set(colPinned);
    // 本列置顶条目按新顺序放在最前，其它列的置顶条目保持原顺序跟在后面
    return { ...state, pinned: [...colPinned, ...state.pinned.filter((id) => !colSet.has(id))] };
  }
  // 本列非置顶条目整体写入 order（含此前未排序的条目，从此固定下来），
  // 插到 order 原先本列第一个条目所在位置，尽量不打乱其它列
  const colUnpinned = next.filter((id) => !pinnedSet.has(id));
  const colSet = new Set(colUnpinned);
  const firstPos = state.order.findIndex((id) => colSet.has(id));
  const rest = state.order.filter((id) => !colSet.has(id));
  const insertAt = firstPos < 0 ? rest.length : state.order.slice(0, firstPos).filter((id) => !colSet.has(id)).length;
  const order = [...rest.slice(0, insertAt), ...colUnpinned, ...rest.slice(insertAt)];
  return { ...state, order: order.slice(-MAX_ORDER_LEN) };
}

/**
 * React hook：读取 / 持久化某个看板的排序与置顶状态。
 * @param storageKey app_config 里的 key，如 `tasks.kanbanOrder`
 */
export function useKanbanOrder(storageKey: string) {
  const [state, setState] = useState<KanbanOrderState>({ pinned: [], order: [] });
  const stateRef = useRef(state);
  stateRef.current = state;

  useEffect(() => {
    let alive = true;
    configApi
      .get(storageKey)
      .catch(() => "")
      .then((raw) => {
        if (alive) setState(parseState(raw));
      });
    return () => {
      alive = false;
    };
  }, [storageKey]);

  const persist = useCallback(
    (next: KanbanOrderState) => {
      setState(next);
      configApi.set(storageKey, JSON.stringify(next)).catch((e) => {
        console.error("[kanban] 保存排序失败", e);
      });
    },
    [storageKey],
  );

  const isPinned = useCallback((id: string | number) => state.pinned.includes(String(id)), [state]);

  /** 置顶 / 取消置顶。新置顶的条目排在置顶区最上面；取消置顶后回到普通区顶部 */
  const togglePin = useCallback(
    (id: string | number) => {
      const sid = String(id);
      const cur = stateRef.current;
      if (cur.pinned.includes(sid)) {
        persist({
          pinned: cur.pinned.filter((x) => x !== sid),
          order: cur.order.filter((x) => x !== sid),
        });
      } else {
        persist({ pinned: [sid, ...cur.pinned], order: cur.order.filter((x) => x !== sid) });
      }
    },
    [persist],
  );

  const sortItems = useCallback(
    <T>(items: T[], getId: (item: T) => string | number) =>
      sortKanbanItems(items, (it) => String(getId(it)), state),
    [state],
  );

  /** 把 dragId 放到某列（显示顺序 columnIds）的 index 位置 */
  const moveItem = useCallback(
    (columnIds: (string | number)[], dragId: string | number, index: number) => {
      persist(moveKanbanItem(stateRef.current, columnIds.map(String), String(dragId), index));
    },
    [persist],
  );

  return { state, isPinned, togglePin, sortItems, moveItem };
}
