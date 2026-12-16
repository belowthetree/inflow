import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { ReanalyzeItemResult } from "../bridge/types";
import { t } from "../i18n";

export type ItemReanalyzeStatus = "pending" | "queued" | "active" | "error";

export interface ItemReanalyzeEntry {
  status: ItemReanalyzeStatus;
  message?: string;
}

export type ItemReanalyzeMap = Record<string, ItemReanalyzeEntry>;

export type ReanalyzeItemAction = (
  itemId: string,
) => Promise<ReanalyzeItemResult | null | void> | void;

export interface ItemReanalyzeController {
  entries: ItemReanalyzeMap;
  reanalyze: (itemId: string) => Promise<ReanalyzeItemResult | null>;
  getEntry: (itemId: string) => ItemReanalyzeEntry | undefined;
}

const FEEDBACK_RESET_MS = 3500;

/**
 * 统一管理各卡片与详情页触发的「重新分析」请求状态：
 * - 按 `itemId` 独立维护 `pending / queued / active / error`，支持并发触发不同卡片；
 * - 同一 `itemId` 在途期间屏蔽重复点击；
 * - 成功后短暂提示「已加入分析」或「分析进行中」（复用活跃任务），并通知上层刷新任务队列；
 * - 失败保留真实错误信息供卡片内联呈现，不吞错、不伪造成功。
 */
export function useItemReanalyze(
  bridge: DesktopBridge,
  options: {
    onReanalyzed?: (result: ReanalyzeItemResult) => void;
  } = {},
): ItemReanalyzeController {
  const [entries, setEntries] = useState<ItemReanalyzeMap>({});
  const inFlightRef = useRef<Set<string>>(new Set());
  const timersRef = useRef<Map<string, number>>(new Map());
  const mountedRef = useRef(true);
  const onReanalyzedRef = useRef(options.onReanalyzed);
  onReanalyzedRef.current = options.onReanalyzed;

  useEffect(() => {
    mountedRef.current = true;
    const timers = timersRef.current;
    return () => {
      mountedRef.current = false;
      for (const id of timers.values()) {
        window.clearTimeout(id);
      }
      timers.clear();
    };
  }, []);

  const scheduleClear = useCallback((itemId: string) => {
    const existing = timersRef.current.get(itemId);
    if (existing !== undefined) {
      window.clearTimeout(existing);
    }
    const timer = window.setTimeout(() => {
      timersRef.current.delete(itemId);
      if (!mountedRef.current) {
        return;
      }
      setEntries((prev) => {
        const current = prev[itemId];
        if (!current || (current.status !== "queued" && current.status !== "active")) {
          return prev;
        }
        const next = { ...prev };
        delete next[itemId];
        return next;
      });
    }, FEEDBACK_RESET_MS);
    timersRef.current.set(itemId, timer);
  }, []);

  const reanalyze = useCallback(
    async (itemId: string): Promise<ReanalyzeItemResult | null> => {
      if (inFlightRef.current.has(itemId)) {
        return null;
      }
      const existingTimer = timersRef.current.get(itemId);
      if (existingTimer !== undefined) {
        window.clearTimeout(existingTimer);
        timersRef.current.delete(itemId);
      }

      inFlightRef.current.add(itemId);
      setEntries((prev) => ({
        ...prev,
        [itemId]: { status: "pending" },
      }));

      try {
        const result = await bridge.reanalyzeItem(itemId);
        if (!mountedRef.current) {
          return result;
        }
        const status: ItemReanalyzeStatus = result.alreadyActive
          ? "active"
          : "queued";
        const message = result.alreadyActive
          ? t("hook.reanalyze.active")
          : t("hook.reanalyze.queued");
        setEntries((prev) => ({
          ...prev,
          [itemId]: { status, message },
        }));
        scheduleClear(itemId);
        onReanalyzedRef.current?.(result);
        return result;
      } catch (error) {
        if (mountedRef.current) {
          setEntries((prev) => ({
            ...prev,
            [itemId]: {
              status: "error",
              message: describeError(error, t("hook.reanalyze.failed")),
            },
          }));
        }
        return null;
      } finally {
        inFlightRef.current.delete(itemId);
      }
    },
    [bridge, scheduleClear],
  );

  const getEntry = useCallback(
    (itemId: string): ItemReanalyzeEntry | undefined => entries[itemId],
    [entries],
  );

  return { entries, reanalyze, getEntry };
}

/**
 * 供各卡片容器使用：若父层传入了共享 `reanalyzeStates` 则直接透传，
 * 若组件单独挂载（如单测仅传 `onReanalyze`）则自动回退到局部状态机。
 */
export function useResolvedReanalyze(
  onReanalyze?: ReanalyzeItemAction,
  reanalyzeStates?: ItemReanalyzeMap,
): {
  trigger: ((itemId: string) => void) | undefined;
  getEntry: (itemId: string) => ItemReanalyzeEntry | undefined;
} {
  const [localEntries, setLocalEntries] = useState<ItemReanalyzeMap>({});
  const inFlightRef = useRef<Set<string>>(new Set());
  const timersRef = useRef<Map<string, number>>(new Map());
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    const timers = timersRef.current;
    return () => {
      mountedRef.current = false;
      for (const id of timers.values()) {
        window.clearTimeout(id);
      }
      timers.clear();
    };
  }, []);

  const trigger = useCallback(
    (itemId: string) => {
      if (!onReanalyze) {
        return;
      }
      if (reanalyzeStates !== undefined) {
        void onReanalyze(itemId);
        return;
      }
      if (inFlightRef.current.has(itemId)) {
        return;
      }
      const prevTimer = timersRef.current.get(itemId);
      if (prevTimer !== undefined) {
        window.clearTimeout(prevTimer);
        timersRef.current.delete(itemId);
      }
      inFlightRef.current.add(itemId);
      setLocalEntries((prev) => ({
        ...prev,
        [itemId]: { status: "pending" },
      }));

      Promise.resolve(onReanalyze(itemId))
        .then((result) => {
          if (!mountedRef.current) {
            return;
          }
          const alreadyActive = Boolean(
            result && typeof result === "object" && "alreadyActive" in result && result.alreadyActive,
          );
          const status: ItemReanalyzeStatus = alreadyActive ? "active" : "queued";
          const message = alreadyActive
            ? t("hook.reanalyze.active")
            : t("hook.reanalyze.queued");
          setLocalEntries((prev) => ({
            ...prev,
            [itemId]: { status, message },
          }));
          const timer = window.setTimeout(() => {
            timersRef.current.delete(itemId);
            if (!mountedRef.current) return;
            setLocalEntries((prev) => {
              const cur = prev[itemId];
              if (!cur || (cur.status !== "queued" && cur.status !== "active")) {
                return prev;
              }
              const next = { ...prev };
              delete next[itemId];
              return next;
            });
          }, FEEDBACK_RESET_MS);
          timersRef.current.set(itemId, timer);
        })
        .catch((error: unknown) => {
          if (!mountedRef.current) {
            return;
          }
          setLocalEntries((prev) => ({
            ...prev,
            [itemId]: {
              status: "error",
              message: describeError(error, t("hook.reanalyze.failed")),
            },
          }));
        })
        .finally(() => {
          inFlightRef.current.delete(itemId);
        });
    },
    [onReanalyze, reanalyzeStates],
  );

  const activeMap = reanalyzeStates ?? localEntries;
  const getEntry = useCallback(
    (itemId: string): ItemReanalyzeEntry | undefined => activeMap[itemId],
    [activeMap],
  );

  return {
    trigger: onReanalyze ? trigger : undefined,
    getEntry,
  };
}
