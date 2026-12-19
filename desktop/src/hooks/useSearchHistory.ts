import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { DesktopBridgeError, describeError } from "../bridge/DesktopBridge";
import type {
  RecordSearchHistoryInput,
  SearchHistoryEntry,
  SearchHistoryPage,
} from "../bridge/types";
import { t } from "../i18n";

const STARTUP_CORE_RETRY_DELAYS_MS = [100, 200, 400, 800, 1600];

export interface SearchHistoryController {
  entries: SearchHistoryEntry[];
  total: number;
  filter: string;
  setFilter: (value: string) => void;
  loading: boolean;
  error: string | null;
  busyId: string | null;
  clearing: boolean;
  refresh: (overrideFilter?: string) => Promise<void>;
  recordInstantClick: (input: RecordSearchHistoryInput) => Promise<void>;
  togglePin: (entry: SearchHistoryEntry) => Promise<void>;
  remove: (id: string) => Promise<boolean>;
  clearAll: (includePinned: boolean) => Promise<boolean>;
}

/**
 * 左侧抽屉搜索历史的状态管理。
 *
 * 与持久记忆（`memory_*`）完全解耦：只管理 `search_history` 表及其独占的
 * `agent_sessions`，删除/清空历史绝不影响条目库或持久记忆。
 */
export function useSearchHistory(
  bridge: DesktopBridge,
): SearchHistoryController {
  const [entries, setEntries] = useState<SearchHistoryEntry[]>([]);
  const [total, setTotal] = useState(0);
  const [filter, setFilter] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [clearing, setClearing] = useState(false);

  const requestRef = useRef(0);
  const hasLoadedRef = useRef(false);
  const filterRef = useRef(filter);
  filterRef.current = filter;

  const refresh = useCallback(
    async (overrideFilter?: string) => {
      const requestId = ++requestRef.current;
      const activeFilter = (overrideFilter ?? filterRef.current).trim();
      setLoading(true);
      setError(null);
      try {
        let page: SearchHistoryPage;
        let retryIndex = 0;
        for (;;) {
          try {
            page = await bridge.listSearchHistory({
              ...(activeFilter ? { query: activeFilter } : {}),
              limit: 100,
              offset: 0,
            });
            break;
          } catch (err) {
            const retryDelay = STARTUP_CORE_RETRY_DELAYS_MS[retryIndex];
            if (
              requestId !== requestRef.current ||
              hasLoadedRef.current ||
              !(err instanceof DesktopBridgeError) ||
              err.code !== "core_unavailable" ||
              retryDelay === undefined
            ) {
              throw err;
            }
            retryIndex += 1;
            await new Promise<void>((resolve) => {
              window.setTimeout(resolve, retryDelay);
            });
            if (requestId !== requestRef.current) {
              return;
            }
          }
        }
        if (requestId !== requestRef.current) {
          return;
        }
        hasLoadedRef.current = true;
        setEntries(page.entries);
        setTotal(page.total);
      } catch (err) {
        if (requestId === requestRef.current) {
          setError(describeError(err, t("hook.searchHistory.loadFailed")));
        }
      } finally {
        if (requestId === requestRef.current) {
          setLoading(false);
        }
      }
    },
    [bridge],
  );

  // 首次挂载立即加载，筛选词变化时防抖刷新。
  const mountedRef = useRef(false);
  useEffect(() => {
    if (!mountedRef.current) {
      mountedRef.current = true;
      void refresh("");
      return;
    }
    const timer = window.setTimeout(() => {
      void refresh(filter);
    }, 150);
    return () => {
      window.clearTimeout(timer);
    };
  }, [filter, refresh]);

  const recordInstantClick = useCallback(
    async (input: RecordSearchHistoryInput) => {
      if (!input.query.trim()) {
        return;
      }
      try {
        await bridge.recordSearchHistory(input);
        await refresh();
      } catch {
        // 点击检索结果时记录历史失败不阻断用户查看条目详情。
      }
    },
    [bridge, refresh],
  );

  const togglePin = useCallback(
    async (entry: SearchHistoryEntry) => {
      setBusyId(entry.id);
      setError(null);
      try {
        await bridge.pinSearchHistory({ id: entry.id, pinned: !entry.pinned });
        await refresh();
      } catch (err) {
        setError(describeError(err, t("hook.searchHistory.pinFailed")));
      } finally {
        setBusyId((current) => (current === entry.id ? null : current));
      }
    },
    [bridge, refresh],
  );

  const remove = useCallback(
    async (id: string): Promise<boolean> => {
      setBusyId(id);
      setError(null);
      try {
        await bridge.deleteSearchHistory(id);
        await refresh();
        return true;
      } catch (err) {
        setError(describeError(err, t("hook.searchHistory.deleteFailed")));
        return false;
      } finally {
        setBusyId((current) => (current === id ? null : current));
      }
    },
    [bridge, refresh],
  );

  const clearAll = useCallback(
    async (includePinned: boolean): Promise<boolean> => {
      setClearing(true);
      setError(null);
      try {
        await bridge.clearSearchHistory({ includePinned });
        await refresh();
        return true;
      } catch (err) {
        setError(describeError(err, t("hook.searchHistory.clearFailed")));
        return false;
      } finally {
        setClearing(false);
      }
    },
    [bridge, refresh],
  );

  return {
    entries,
    total,
    filter,
    setFilter,
    loading,
    error,
    busyId,
    clearing,
    refresh,
    recordInstantClick,
    togglePin,
    remove,
    clearAll,
  };
}
