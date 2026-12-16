import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  AgentSearchContext,
  EntitySearchHit,
  HybridSearchHit,
  QuickSearchHandoff,
  SearchHistoryEntry,
} from "../bridge/types";
import { t } from "../i18n";
import { historyMessage } from "../lib/agentText";
import type { AgentStreamController } from "./useAgentStream";
import { useAgentStream } from "./useAgentStream";

export type SearchStage = "idle" | "live" | "agent";
export type SearchMode = "hybrid" | "fts" | "vector";
export type ResultViewMode = "auto" | "list" | "grid" | "gallery";
export type ResultSplitMode = "combined" | "agent" | "local";
export type HomeBrowseTab = null | "all" | "categories" | "narratives";

const VIEW_MODE_STORAGE_KEY = "iw.search.viewMode";
const LIVE_SEARCH_DEBOUNCE_MS = 180;

function loadStoredViewMode(): ResultViewMode {
  try {
    const raw = window.localStorage.getItem(VIEW_MODE_STORAGE_KEY);
    if (raw === "auto" || raw === "list" || raw === "grid" || raw === "gallery") {
      return raw;
    }
  } catch {
    // 忽略无 localStorage 或隐私模式错误。
  }
  return "auto";
}

function buildLiveSearchKey(
  query: string,
  mode: SearchMode,
  category: string | null,
  tags: string[],
): string {
  return JSON.stringify([query.trim(), mode, category ?? "", [...tags].sort()]);
}

function hitMatchesFormat(hit: HybridSearchHit, format: string): boolean {
  if (!format) {
    return true;
  }
  if (format === "secret") {
    return hit.hasSecret;
  }
  const normalized = format.toLowerCase();
  if (hit.format && hit.format.toLowerCase() === normalized) {
    return true;
  }
  return hit.primaryType.toLowerCase() === normalized;
}

export interface SearchWorkspaceOptions {
  onHistoryMutated?: () => void;
  onOpenItem?: (itemId: string) => void;
}

export interface SearchWorkspaceController {
  stage: SearchStage;
  browseTab: HomeBrowseTab;
  setBrowseTab: (tab: HomeBrowseTab) => void;
  query: string;
  setQuery: (value: string) => void;
  searchMode: SearchMode;
  setSearchMode: (mode: SearchMode) => void;
  categoryFilter: string | null;
  setCategoryFilter: (category: string | null) => void;
  tagFilters: string[];
  toggleTagFilter: (tag: string) => void;
  clearFilters: () => void;
  formatFilter: string | null;
  setFormatFilter: (format: string | null) => void;
  hasActiveFilters: boolean;
  viewMode: ResultViewMode;
  setViewMode: (mode: ResultViewMode) => void;
  resultSplit: ResultSplitMode;
  setResultSplit: (split: ResultSplitMode) => void;
  // 实时本地检索状态
  hits: HybridSearchHit[];
  totalHits: number;
  liveLoading: boolean;
  liveError: string | null;
  degraded: boolean;
  degradedReason: string | null;
  entityHits: EntitySearchHit[];
  // 键盘游标（结果区 Tab 进入、↑/↓ 切换）；内部值不在当前命中里时对外为 null
  activeHitId: string | null;
  setActiveHitId: (itemId: string | null) => void;
  // 历史还原状态
  activeHistoryId: string | null;
  restoringHistory: boolean;
  restoreError: string | null;
  // Agent 流式会话
  agent: AgentStreamController;
  // 动作
  runLiveSearchNow: (overrideQuery?: string) => Promise<HybridSearchHit[]>;
  submitToAgent: (
    overrideQuery?: string,
    options?: { followUp?: boolean },
  ) => Promise<void>;
  restoreHistoryEntry: (entry: SearchHistoryEntry) => Promise<void>;
  applyHandoff: (handoff: QuickSearchHandoff) => Promise<void>;
  resetToHome: () => void;
  /** 仅清空筛选并回到对应阶段；不丢已生成的历史。 */
  refreshCurrentSearch: () => void;
  /** 每次 `resetToHome()` 递增，用于通知统一输入台同步清理本地草稿。 */
  resetCount: number;
}

export function useSearchWorkspace(
  bridge: DesktopBridge,
  options: SearchWorkspaceOptions = {},
): SearchWorkspaceController {
  const [stage, setStage] = useState<SearchStage>("idle");
  const [browseTab, setBrowseTab] = useState<HomeBrowseTab>(null);
  const [query, setQueryState] = useState("");
  const [searchMode, setSearchMode] = useState<SearchMode>("hybrid");
  const [categoryFilter, setCategoryFilter] = useState<string | null>(null);
  const [tagFilters, setTagFilters] = useState<string[]>([]);
  const [formatFilter, setFormatFilter] = useState<string | null>(null);
  const [viewMode, setViewModeState] = useState<ResultViewMode>(loadStoredViewMode);
  const [resultSplit, setResultSplit] = useState<ResultSplitMode>("combined");

  const [rawHits, setRawHits] = useState<HybridSearchHit[]>([]);
  const [liveLoading, setLiveLoading] = useState(false);
  const [liveError, setLiveError] = useState<string | null>(null);
  const [degraded, setDegraded] = useState(false);
  const [degradedReason, setDegradedReason] = useState<string | null>(null);
  const [entityHits, setEntityHits] = useState<EntitySearchHit[]>([]);
  const [rawActiveHitId, setRawActiveHitId] = useState<string | null>(null);

  const [activeHistoryId, setActiveHistoryId] = useState<string | null>(null);
  const [restoringHistory, setRestoringHistory] = useState(false);
  const [restoreError, setRestoreError] = useState<string | null>(null);
  const [resetCount, setResetCount] = useState(0);

  const searchRequestRef = useRef(0);
  const restoreRequestRef = useRef(0);
  const lastCompletedSearchRef = useRef<{
    key: string;
    hits: HybridSearchHit[];
  } | null>(null);
  const inFlightSearchRef = useRef<{
    requestId: number;
    key: string;
    promise: Promise<HybridSearchHit[]>;
  } | null>(null);
  const debounceTimerRef = useRef<number | null>(null);
  const optionsRef = useRef(options);
  optionsRef.current = options;

  const agent = useAgentStream(bridge, {
    onRunFinished: () => {
      optionsRef.current.onHistoryMutated?.();
    },
  });

  const setViewMode = useCallback((mode: ResultViewMode) => {
    setViewModeState(mode);
    try {
      window.localStorage.setItem(VIEW_MODE_STORAGE_KEY, mode);
    } catch {
      // 忽略存储写入异常。
    }
  }, []);

  const hits = useMemo(() => {
    if (!formatFilter) {
      return rawHits;
    }
    return rawHits.filter((hit) => hitMatchesFormat(hit, formatFilter));
  }, [rawHits, formatFilter]);

  // 结果重排或刷新后，失效的游标按「无游标」处理，避免高亮悬空。
  const activeHitId = useMemo(() => {
    if (!rawActiveHitId) {
      return null;
    }
    return hits.some((hit) => hit.itemId === rawActiveHitId)
      ? rawActiveHitId
      : null;
  }, [rawActiveHitId, hits]);

  const hasActiveFilters = Boolean(
    categoryFilter || tagFilters.length > 0 || formatFilter,
  );

  const executeLiveSearch = useCallback(
    async (params: {
      query: string;
      mode: SearchMode;
      category: string | null;
      tags: string[];
    }): Promise<HybridSearchHit[]> => {
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
        debounceTimerRef.current = null;
      }
      const requestId = ++searchRequestRef.current;
      const trimmed = params.query.trim();
      const requestKey = buildLiveSearchKey(
        trimmed,
        params.mode,
        params.category,
        params.tags,
      );
      if (!trimmed && !params.category && params.tags.length === 0) {
        lastCompletedSearchRef.current = null;
        inFlightSearchRef.current = null;
        setRawHits([]);
        setEntityHits([]);
        setLiveLoading(false);
        setLiveError(null);
        setDegraded(false);
        setDegradedReason(null);
        return [];
      }

      const runPromise = (async (): Promise<HybridSearchHit[]> => {
        setLiveLoading(true);
        setLiveError(null);

        try {
          const hybridPromise = bridge.searchHybrid({
            query: trimmed,
            mode: params.mode,
            limit: 30,
            ...(params.category ? { category: params.category } : {}),
            ...(params.tags.length > 0 ? { tags: params.tags } : {}),
          });

          // 并发做分类/标签/叙事实体直达提示；嵌入不可用时静默降级为空数组。
          const entityPromise = trimmed
            ? Promise.allSettled([
                bridge.semanticEntitySearch({
                  query: trimmed,
                  kind: "category",
                  limit: 3,
                }),
                bridge.semanticEntitySearch({
                  query: trimmed,
                  kind: "tag",
                  limit: 4,
                }),
                bridge.semanticEntitySearch({
                  query: trimmed,
                  kind: "narrative",
                  limit: 2,
                }),
              ])
            : Promise.resolve([]);

          const [hybridResult, entitySettled] = await Promise.all([
            hybridPromise,
            entityPromise,
          ]);

          if (requestId !== searchRequestRef.current) {
            return [];
          }

          // 按 itemId 去重，保留最高分 chunk，避免同一条目多段刷屏。
          const deduped: HybridSearchHit[] = [];
          const seenItems = new Set<string>();
          for (const hit of hybridResult.hits) {
            if (!seenItems.has(hit.itemId)) {
              seenItems.add(hit.itemId);
              deduped.push(hit);
            }
          }

          const mergedEntities: EntitySearchHit[] = [];
          for (const entry of entitySettled) {
            if (entry.status === "fulfilled") {
              mergedEntities.push(...entry.value.hits);
            }
          }

          setRawHits(deduped);
          setDegraded(hybridResult.degraded);
          setDegradedReason(hybridResult.degradedReason ?? null);
          setEntityHits(mergedEntities);
          lastCompletedSearchRef.current = { key: requestKey, hits: deduped };
          return deduped;
        } catch (err) {
          if (requestId === searchRequestRef.current) {
            setLiveError(describeError(err, t("hook.search.liveFailed")));
            setRawHits([]);
            setEntityHits([]);
          }
          return [];
        } finally {
          if (requestId === searchRequestRef.current) {
            setLiveLoading(false);
          }
          if (inFlightSearchRef.current?.requestId === requestId) {
            inFlightSearchRef.current = null;
          }
        }
      })();

      inFlightSearchRef.current = {
        requestId,
        key: requestKey,
        promise: runPromise,
      };
      return runPromise;
    },
    [bridge],
  );

  const setQuery = useCallback((value: string) => {
    setQueryState(value);
    setRestoreError(null);
    // 改写查询即换了一批结果，键盘游标不再有意义。
    setRawActiveHitId(null);
    const trimmed = value.trim();
    if (trimmed) {
      setBrowseTab(null);
      setStage((current) => (current === "idle" ? "live" : current));
    } else if (!categoryFilter && tagFilters.length === 0 && !formatFilter) {
      setStage((current) => (current === "live" ? "idle" : current));
    }
  }, [categoryFilter, tagFilters.length, formatFilter]);

  // 实时输入/筛选防抖触发本地双路检索。
  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed && !categoryFilter && tagFilters.length === 0 && !formatFilter) {
      searchRequestRef.current += 1;
      lastCompletedSearchRef.current = null;
      inFlightSearchRef.current = null;
      setRawHits([]);
      setEntityHits([]);
      setLiveLoading(false);
      setLiveError(null);
      setDegraded(false);
      setDegradedReason(null);
      return;
    }

    if (stage === "idle") {
      setStage("live");
      setBrowseTab(null);
    }

    const effectKey = buildLiveSearchKey(
      trimmed,
      searchMode,
      categoryFilter,
      tagFilters,
    );
    const timer = window.setTimeout(() => {
      if (debounceTimerRef.current === timer) {
        debounceTimerRef.current = null;
      }
      if (
        lastCompletedSearchRef.current?.key === effectKey ||
        inFlightSearchRef.current?.key === effectKey
      ) {
        return;
      }
      void executeLiveSearch({
        query: trimmed,
        mode: searchMode,
        category: categoryFilter,
        tags: tagFilters,
      });
    }, LIVE_SEARCH_DEBOUNCE_MS);
    debounceTimerRef.current = timer;
    return () => {
      if (debounceTimerRef.current === timer) {
        debounceTimerRef.current = null;
      }
      window.clearTimeout(timer);
    };
  }, [
    query,
    searchMode,
    categoryFilter,
    tagFilters,
    formatFilter,
    executeLiveSearch,
    stage,
  ]);

  const toggleTagFilter = useCallback((tag: string) => {
    const cleaned = tag.trim();
    if (!cleaned) return;
    setTagFilters((current) =>
      current.includes(cleaned)
        ? current.filter((item) => item !== cleaned)
        : [...current, cleaned],
    );
  }, []);

  const clearFilters = useCallback(() => {
    setCategoryFilter(null);
    setTagFilters([]);
    setFormatFilter(null);
  }, []);

  const runLiveSearchNow = useCallback(
    async (overrideQuery?: string) => {
      const targetQuery = (overrideQuery ?? query).trim();
      return executeLiveSearch({
        query: targetQuery,
        mode: searchMode,
        category: categoryFilter,
        tags: tagFilters,
      });
    },
    [query, searchMode, categoryFilter, tagFilters, executeLiveSearch],
  );

  const submitToAgent = useCallback(
    async (
      overrideQuery?: string,
      submitOptions: { followUp?: boolean } = {},
    ) => {
      const target = (overrideQuery ?? query).trim();
      if (!target) {
        return;
      }
      setRestoreError(null);
      setBrowseTab(null);
      setStage("agent");
      setResultSplit("combined");

      let rawCurrentHits: HybridSearchHit[];
      const targetKey = buildLiveSearchKey(
        target,
        searchMode,
        categoryFilter,
        tagFilters,
      );
      if (overrideQuery !== undefined && target !== query.trim()) {
        setQueryState(target);
        rawCurrentHits = await executeLiveSearch({
          query: target,
          mode: searchMode,
          category: categoryFilter,
          tags: tagFilters,
        });
      } else if (lastCompletedSearchRef.current?.key === targetKey) {
        rawCurrentHits = lastCompletedSearchRef.current.hits;
      } else if (inFlightSearchRef.current?.key === targetKey) {
        rawCurrentHits = await inFlightSearchRef.current.promise;
      } else {
        rawCurrentHits = await executeLiveSearch({
          query: target,
          mode: searchMode,
          category: categoryFilter,
          tags: tagFilters,
        });
      }

      const currentHits = formatFilter
        ? rawCurrentHits.filter((hit) => hitMatchesFormat(hit, formatFilter))
        : rawCurrentHits;

      if (!submitOptions.followUp) {
        setActiveHistoryId(null);
        agent.startNewSession();
      }

      const searchContext: AgentSearchContext = {
        liveHitItemIds: currentHits.slice(0, 20).map((hit) => hit.itemId),
        searchMode,
        ...(categoryFilter ? { category: categoryFilter } : {}),
        ...(tagFilters.length > 0 ? { tags: [...tagFilters] } : {}),
        ...(formatFilter ? { format: formatFilter } : {}),
      };

      await agent.ask(target, true, searchContext);
      optionsRef.current.onHistoryMutated?.();
    },
    [
      query,
      searchMode,
      categoryFilter,
      tagFilters,
      formatFilter,
      executeLiveSearch,
      agent,
    ],
  );

  const restoreHistoryEntry = useCallback(
    async (entry: SearchHistoryEntry) => {
      const reqId = ++restoreRequestRef.current;
      setActiveHistoryId(entry.id);
      setRestoreError(null);
      setBrowseTab(null);
      setRawActiveHitId(null);

      const mode: SearchMode =
        entry.searchMode === "fts" || entry.searchMode === "vector"
          ? entry.searchMode
          : "hybrid";
      const nextCategory = entry.filters.category ?? null;
      const nextTags = entry.filters.tags ? [...entry.filters.tags] : [];
      const nextFormat = entry.filters.format ?? null;

      setQueryState(entry.query);
      setSearchMode(mode);
      setCategoryFilter(nextCategory);
      setTagFilters(nextTags);
      setFormatFilter(nextFormat);

      void executeLiveSearch({
        query: entry.query,
        mode,
        category: nextCategory,
        tags: nextTags,
      });

      if (entry.kind === "agent" && entry.sessionId) {
        setStage("agent");
        setResultSplit("combined");
        setRestoringHistory(true);
        agent.stop(false);
        try {
          const detail = await bridge.getAgentSession(entry.sessionId);
          if (reqId !== restoreRequestRef.current) {
            return;
          }
          agent.applySession(
            detail.sessionId,
            detail.messages.map(historyMessage),
          );
          agent.clearFailure();
        } catch (err) {
          if (reqId === restoreRequestRef.current) {
            setRestoreError(
              describeError(err, t("hook.search.historySessionUnavailable")),
            );
          }
        } finally {
          if (reqId === restoreRequestRef.current) {
            setRestoringHistory(false);
          }
        }
      } else {
        agent.startNewSession();
        setStage("live");
        if (entry.clickedItemId) {
          optionsRef.current.onOpenItem?.(entry.clickedItemId);
        }
      }
    },
    [bridge, agent, executeLiveSearch],
  );

  const applyHandoff = useCallback(
    async (handoff: QuickSearchHandoff) => {
      const reqId = ++restoreRequestRef.current;
      setActiveHistoryId(null);
      setRestoreError(null);
      setBrowseTab(null);
      setRawActiveHitId(null);

      const mode: SearchMode =
        handoff.searchMode === "fts" || handoff.searchMode === "vector"
          ? handoff.searchMode
          : "hybrid";
      const nextQuery = (handoff.query ?? "").trim();
      const nextCategory = handoff.filters?.category ?? null;
      const nextTags = handoff.filters?.tags ? [...handoff.filters.tags] : [];
      const nextFormat = handoff.filters?.format ?? null;

      setQueryState(nextQuery);
      setSearchMode(mode);
      setCategoryFilter(nextCategory);
      setTagFilters(nextTags);
      setFormatFilter(nextFormat);

      if (nextQuery || nextCategory || nextTags.length > 0) {
        void executeLiveSearch({
          query: nextQuery,
          mode,
          category: nextCategory,
          tags: nextTags,
        });
      }

      if (handoff.sessionId) {
        setStage("agent");
        setResultSplit("combined");
        setRestoringHistory(true);
        agent.stop(false);
        try {
          const detail = await bridge.getAgentSession(handoff.sessionId);
          if (reqId !== restoreRequestRef.current) {
            return;
          }
          agent.applySession(
            detail.sessionId,
            detail.messages.map(historyMessage),
          );
          agent.clearFailure();
        } catch (err) {
          if (reqId === restoreRequestRef.current) {
            setRestoreError(
              describeError(
                err,
                t("hook.search.quickSearchSessionUnavailable"),
              ),
            );
          }
        } finally {
          if (reqId === restoreRequestRef.current) {
            setRestoringHistory(false);
          }
        }
      } else if (nextQuery || nextCategory || nextTags.length > 0 || nextFormat) {
        agent.startNewSession();
        setStage("live");
      }

      if (handoff.itemId) {
        optionsRef.current.onOpenItem?.(handoff.itemId);
      }
    },
    [bridge, agent, executeLiveSearch],
  );

  const resetToHome = useCallback(() => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    searchRequestRef.current += 1;
    restoreRequestRef.current += 1;
    lastCompletedSearchRef.current = null;
    inFlightSearchRef.current = null;
    agent.startNewSession();
    setQueryState("");
    setCategoryFilter(null);
    setTagFilters([]);
    setFormatFilter(null);
    setRawHits([]);
    setEntityHits([]);
    setLiveError(null);
    setLiveLoading(false);
    setDegraded(false);
    setDegradedReason(null);
    setActiveHistoryId(null);
    setRestoreError(null);
    setBrowseTab(null);
    setRawActiveHitId(null);
    setResultSplit("combined");
    setStage("idle");
    setResetCount((count) => count + 1);
  }, [agent]);

  const refreshCurrentSearch = useCallback(() => {
    const trimmed = query.trim();
    if (!trimmed && !categoryFilter && tagFilters.length === 0) {
      return;
    }
    lastCompletedSearchRef.current = null;
    void executeLiveSearch({
      query: trimmed,
      mode: searchMode,
      category: categoryFilter,
      tags: tagFilters,
    });
  }, [query, searchMode, categoryFilter, tagFilters, executeLiveSearch]);

  return {
    stage,
    browseTab,
    setBrowseTab,
    query,
    setQuery,
    searchMode,
    setSearchMode,
    categoryFilter,
    setCategoryFilter,
    tagFilters,
    toggleTagFilter,
    clearFilters,
    formatFilter,
    setFormatFilter,
    hasActiveFilters,
    viewMode,
    setViewMode,
    resultSplit,
    setResultSplit,
    hits,
    totalHits: hits.length,
    liveLoading,
    liveError,
    degraded,
    degradedReason,
    entityHits,
    activeHitId,
    setActiveHitId: setRawActiveHitId,
    activeHistoryId,
    restoringHistory,
    restoreError,
    agent,
    runLiveSearchNow,
    submitToAgent,
    restoreHistoryEntry,
    applyHandoff,
    resetToHome,
    refreshCurrentSearch,
    resetCount,
  };
}
