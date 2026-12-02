import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  CaptureTextInput,
  CaptureTextResult,
  LibraryItem,
} from "../bridge/types";
import { useRequestGuard } from "./useAsyncResource";

export type ListState = "loading" | "ready" | "error";
export type DetailState = "idle" | "loading" | "ready" | "error";

export interface LibraryController {
  query: string;
  setQuery: (query: string) => void;
  items: LibraryItem[];
  total: number;
  listState: ListState;
  listError: string | null;
  loadedOnce: boolean;
  selectedId: string | null;
  selectedItem: LibraryItem | null;
  detailState: DetailState;
  detailError: string | null;
  selectItem: (id: string) => void;
  /** 从 Agent 引用或任务进入条目，同时退出可能遮挡它的搜索过滤。 */
  openItem: (id: string) => void;
  captureText: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  /**
   * 软删除一个条目；成功后按当前搜索条件重新读取列表，选中项由既有
   * 规则回退（删除选中项时选首条，列表为空时清空选中/详情）。
   * 删除失败向上抛，不伪造成功。
   */
  deleteItem: (id: string) => Promise<void>;
  refresh: () => void;
  /** 重新读取当前选中条目的详情（不改变选中项）。 */
  reloadSelected: () => void;
  retryDetail: () => void;
}

const SEARCH_DEBOUNCE_MS = 180;
const LIST_LIMIT = 50;

/**
 * 信息库的轻量状态机：列表、搜索、选中详情、收入。
 * 不使用全局 store；桥接层通过参数注入，便于测试替换。
 */
export function useLibrary(bridge: DesktopBridge): LibraryController {
  const [query, setQuery] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [items, setItems] = useState<LibraryItem[]>([]);
  const [total, setTotal] = useState(0);
  const [listState, setListState] = useState<ListState>("loading");
  const [listError, setListError] = useState<string | null>(null);
  const [loadedOnce, setLoadedOnce] = useState(false);

  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [selectedItem, setSelectedItem] = useState<LibraryItem | null>(null);
  const [detailState, setDetailState] = useState<DetailState>("idle");
  const [detailError, setDetailError] = useState<string | null>(null);

  const listGuard = useRequestGuard();
  const detailGuard = useRequestGuard();
  const selectedIdRef = useRef(selectedId);
  const pinnedIdRef = useRef<string | null>(null);

  const changeQuery = useCallback((nextQuery: string) => {
    pinnedIdRef.current = null;
    setQuery(nextQuery);
  }, []);

  useEffect(() => {
    selectedIdRef.current = selectedId;
  }, [selectedId]);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setSearchQuery(query.trim());
    }, SEARCH_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [query]);

  const loadItems = useCallback(
    async (keyword: string, preferredId?: string) => {
      const requestId = listGuard.next();
      setListState("loading");
      setListError(null);
      try {
        const result = await bridge.searchItems({
          query: keyword,
          limit: LIST_LIMIT,
        });
        if (!listGuard.isCurrent(requestId)) {
          return;
        }
        setItems(result.items);
        setTotal(result.total);
        setListState("ready");
        setLoadedOnce(true);
        setSelectedId((current) => {
          const pinnedId = preferredId ?? pinnedIdRef.current;
          if (pinnedId) {
            // 明确的引用目标可以超出本页 50 条；列表是否包含它不影响详情定位。
            return pinnedId;
          }
          if (current && result.items.some((item) => item.id === current)) {
            return current;
          }
          return result.items[0]?.id ?? null;
        });
      } catch (error) {
        if (!listGuard.isCurrent(requestId)) {
          return;
        }
        setListState("error");
        setListError(describeError(error, "无法读取信息库，请稍后重试。"));
        setLoadedOnce(true);
      }
    },
    [bridge, listGuard],
  );

  useEffect(() => {
    void loadItems(searchQuery);
  }, [loadItems, searchQuery]);

  const loadDetail = useCallback(
    async (id: string | null) => {
      const requestId = detailGuard.next();
      if (!id) {
        setSelectedItem(null);
        setDetailState("idle");
        setDetailError(null);
        return;
      }

      setDetailState("loading");
      setDetailError(null);
      try {
        const item = await bridge.getItem(id);
        if (!detailGuard.isCurrent(requestId)) {
          return;
        }
        if (!item) {
          setSelectedItem(null);
          setDetailState("error");
          setDetailError("条目不存在或已被移除。");
          return;
        }
        setSelectedItem(item);
        setDetailState("ready");
      } catch (error) {
        if (!detailGuard.isCurrent(requestId)) {
          return;
        }
        setSelectedItem(null);
        setDetailState("error");
        setDetailError(describeError(error, "无法读取条目详情。"));
      }
    },
    [bridge, detailGuard],
  );

  useEffect(() => {
    void loadDetail(selectedId);
  }, [loadDetail, selectedId]);

  const openItem = useCallback(
    (id: string) => {
      pinnedIdRef.current = id;
      setQuery("");
      setSearchQuery("");
      setSelectedId(id);
      void loadItems("", id);
    },
    [loadItems],
  );

  const selectItem = useCallback((id: string) => {
    pinnedIdRef.current = null;
    setSelectedId(id);
  }, []);

  const captureText = useCallback(
    async (input: CaptureTextInput): Promise<CaptureTextResult> => {
      const result = await bridge.captureText(input);

      // 收入后回到完整列表并立即显示新条目；随后再与核心对齐一次。
      setQuery("");
      setSearchQuery("");
      setItems((current) => [
        result.item,
        ...current.filter((item) => item.id !== result.item.id),
      ]);
      setTotal((current) => current + 1);
      pinnedIdRef.current = null;
      setSelectedId(result.item.id);
      setListState("ready");
      setLoadedOnce(true);
      void loadItems("");

      return result;
    },
    [bridge, loadItems],
  );

  const refresh = useCallback(() => {
    void loadItems(searchQuery);
  }, [loadItems, searchQuery]);

  const deleteItem = useCallback(
    async (id: string): Promise<void> => {
      const result = await bridge.deleteItem(id);
      // 删除的条目可能就是引用目标：清掉 pinned，让选中项回到列表规则。
      if (pinnedIdRef.current === id || pinnedIdRef.current === result.itemId) {
        pinnedIdRef.current = null;
      }
      // 删除失败会在上面抛出；成功后重新读取，由 loadItems 统一回退选中项。
      await loadItems(searchQuery);
    },
    [bridge, loadItems, searchQuery],
  );

  const reloadSelected = useCallback(() => {
    void loadDetail(selectedIdRef.current);
  }, [loadDetail]);

  const retryDetail = useCallback(() => {
    void loadDetail(selectedId);
  }, [loadDetail, selectedId]);

  return {
    query,
    setQuery: changeQuery,
    items,
    total,
    listState,
    listError,
    loadedOnce,
    selectedId,
    selectedItem,
    detailState,
    detailError,
    selectItem,
    openItem,
    captureText,
    deleteItem,
    refresh,
    reloadSelected,
    retryDetail,
  };
}
