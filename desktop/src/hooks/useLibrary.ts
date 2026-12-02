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
/** 文件检索的三个视图：全部条目、分类、叙事。 */
export type LibraryView = "all" | "categories" | "narratives";

export interface LibraryController {
  /** 当前视图；初始为 `categories`（按分类浏览信息库）。 */
  view: LibraryView;
  /**
   * 切换视图：总是清空关键词过滤（取消当前关键词定位）。
   * 进入 `all` 同时清空类别，回到不分类的完整列表。
   */
  setView: (view: LibraryView) => void;
  /** 当前类别过滤；null 表示不分类，搜索/列表都按全局语义读取。 */
  category: string | null;
  /** 选择类别；`null` 或空白表示清除过滤。类别改变立即重读（不防抖）。 */
  setCategory: (category: string | null) => void;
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
  /**
   * 从 Agent 引用或任务进入条目：回到 `all` 视图，清空类别与关键词，
   * 同时退出可能遮挡它的搜索过滤。
   */
  openItem: (id: string) => void;
  captureText: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  /**
   * 软删除一个条目；成功后按当前搜索条件与类别重新读取列表，选中项由既有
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
 * 信息库的轻量状态机：视图、分类、列表、搜索、选中详情、收入。
 * 不使用全局 store；桥接层通过参数注入，便于测试替换。
 *
 * 类别改变是“立即”条件（分类是显式点选，等待 180ms 只会让人以为点击失效），
 * 关键词仍是 180ms 防抖；两者共用同一条请求序号守卫，迟到的响应一律丢弃。
 */
export function useLibrary(bridge: DesktopBridge): LibraryController {
  const [view, setViewState] = useState<LibraryView>("categories");
  const [category, setCategoryState] = useState<string | null>(null);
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

  /**
   * 切换视图：总是清空关键词（关键词属于上一个视图的定位）。
   * 进入 `all` 时同时清空类别，回到不分类的完整列表。
   */
  const setView = useCallback((nextView: LibraryView) => {
    pinnedIdRef.current = null;
    setViewState(nextView);
    setQuery("");
    setSearchQuery("");
    if (nextView === "all") {
      setCategoryState(null);
    }
  }, []);

  /**
   * 选择类别：`null`/空白表示清除过滤。
   *
   * 与关键词一样属于过滤条件，因此同时清掉引用定位；类别改变会让
   * `loadItems` 的身份变化，列表立即重读而不经过 180ms 防抖。
   */
  const setCategory = useCallback((nextCategory: string | null) => {
    pinnedIdRef.current = null;
    setCategoryState(nextCategory?.trim() || null);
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
    async (
      keyword: string,
      options: { preferredId?: string; category?: string | null } = {},
    ) => {
      // 显式传入的类别（含“清成 null”）优先于当前 state：openItem/收入要在
      // 同一次调用里就按新条件读取，不能等下一次重渲染的闭包。
      const activeCategory =
        options.category === undefined ? category : options.category;
      const requestId = listGuard.next();
      setListState("loading");
      setListError(null);
      try {
        const result = await bridge.searchItems({
          query: keyword,
          limit: LIST_LIMIT,
          // 没有类别时省略字段，保持旧的桥接参数形状。
          ...(activeCategory ? { category: activeCategory } : {}),
        });
        if (!listGuard.isCurrent(requestId)) {
          return;
        }
        setItems(result.items);
        setTotal(result.total);
        setListState("ready");
        setLoadedOnce(true);
        setSelectedId((current) => {
          const pinnedId = options.preferredId ?? pinnedIdRef.current;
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
    [bridge, category, listGuard],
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
      // 引用目标可能在任意分类里：回到 all 并清掉类别/关键词，避免被过滤隐藏。
      setViewState("all");
      setCategoryState(null);
      setQuery("");
      setSearchQuery("");
      setSelectedId(id);
      void loadItems("", { preferredId: id, category: null });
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

      // 收入后回到 all 视图与完整列表（清类别/关键词）并立即显示新条目；
      // 随后再与核心对齐一次。
      setViewState("all");
      setCategoryState(null);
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
      void loadItems("", { category: null });

      return result;
    },
    [bridge, loadItems],
  );

  /** 按当前关键词与类别重读列表；类别与选中项规则保持不变。 */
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
    view,
    setView,
    category,
    setCategory,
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
