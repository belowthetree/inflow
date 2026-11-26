import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  CaptureTextInput,
  CaptureTextResult,
  LibraryItem,
} from "../bridge/types";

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
  captureText: (input: CaptureTextInput) => Promise<CaptureTextResult>;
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

  const listRequestRef = useRef(0);
  const detailRequestRef = useRef(0);
  const selectedIdRef = useRef(selectedId);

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
    async (keyword: string) => {
      const requestId = ++listRequestRef.current;
      setListState("loading");
      setListError(null);
      try {
        const result = await bridge.searchItems({
          query: keyword,
          limit: LIST_LIMIT,
        });
        if (requestId !== listRequestRef.current) {
          return;
        }
        setItems(result.items);
        setTotal(result.total);
        setListState("ready");
        setLoadedOnce(true);
        setSelectedId((current) => {
          if (current && result.items.some((item) => item.id === current)) {
            return current;
          }
          return result.items[0]?.id ?? null;
        });
      } catch (error) {
        if (requestId !== listRequestRef.current) {
          return;
        }
        setListState("error");
        setListError(describeError(error, "无法读取信息库，请稍后重试。"));
        setLoadedOnce(true);
      }
    },
    [bridge],
  );

  useEffect(() => {
    void loadItems(searchQuery);
  }, [loadItems, searchQuery]);

  const loadDetail = useCallback(
    async (id: string | null) => {
      const requestId = ++detailRequestRef.current;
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
        if (requestId !== detailRequestRef.current) {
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
        if (requestId !== detailRequestRef.current) {
          return;
        }
        setSelectedItem(null);
        setDetailState("error");
        setDetailError(describeError(error, "无法读取条目详情。"));
      }
    },
    [bridge],
  );

  useEffect(() => {
    void loadDetail(selectedId);
  }, [loadDetail, selectedId]);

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

  const reloadSelected = useCallback(() => {
    void loadDetail(selectedIdRef.current);
  }, [loadDetail]);

  const retryDetail = useCallback(() => {
    void loadDetail(selectedId);
  }, [loadDetail, selectedId]);

  return {
    query,
    setQuery,
    items,
    total,
    listState,
    listError,
    loadedOnce,
    selectedId,
    selectedItem,
    detailState,
    detailError,
    selectItem: setSelectedId,
    captureText,
    refresh,
    reloadSelected,
    retryDetail,
  };
}
