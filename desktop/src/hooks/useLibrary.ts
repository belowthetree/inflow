import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
  CaptureUrlInput,
  CaptureUrlResult,
  CloudPolicy,
  HybridSearchHit,
  ItemType,
  LibraryItem,
  SecurityLevel,
} from "../bridge/types";
import { t } from "../i18n";
import { useRequestGuard } from "./useAsyncResource";

export type ListState = "loading" | "ready" | "error";
export type DetailState = "idle" | "loading" | "ready" | "error";
/** 文件检索的三个视图：全部条目、分类、叙事。 */
export type LibraryView = "all" | "categories" | "narratives";
/**
 * 检索方式：关键词（`searchItems`，默认）或混合/语义（`searchHybrid`）。
 *
 * 只有关键词非空时才切换通道；空关键词始终是列表读取，与旧行为一致。
 */
export type LibrarySearchMode = "keyword" | "hybrid" | "semantic";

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
  /**
   * 当前检索方式；初始 `keyword`。切换立即重读（不防抖），并清掉引用定位
   * （过滤条件变了，上一次引用的目标不再代表当前结果）。
   */
  searchMode: LibrarySearchMode;
  setSearchMode: (mode: LibrarySearchMode) => void;
  /**
   * 标签过滤（全部包含的 AND 过滤）；初始空数组。设置时去空白、去重，内容
   * 未变化则不重复读取；变化时立即重读并清掉引用定位。
   */
  tags: string[];
  setTags: (tags: string[]) => void;
  /**
   * 混合/语义检索的命中（chunk 级，带 `score` 与 `snippet`）；关键词模式与
   * 空关键词读取恒为 `null`。失败时是空数组 + `listState === "error"`，
   * 界面据此保持命中列表形态并显示真实错误，不回退到关键词结果。
   */
  hits: HybridSearchHit[] | null;
  /**
   * 向量通道降级说明；非空时界面必须明确告知当前只有词面结果。关键词读取
   * 与失败后为 `null`。
   */
  degraded: { reason: string } | null;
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
  captureUrl: (input: CaptureUrlInput) => Promise<CaptureUrlResult>;
  /**
   * 收入一个密码条目（描述 + 保险箱封存密钥）。
   *
   * 与 `captureText` 走同一条刷新路径：写后条目置顶、选中并回到 `all` 视图，
   * 再与核心对齐一次；密钥明文只经桥接交给核心，不进入这里的任何状态。
   */
  captureSecret: (input: CaptureSecretInput) => Promise<CaptureSecretResult>;
  /**
   * 把纠错返回的写后条目放回当前状态：更新详情、列表里同 id 的条目与命中
   * 列表里的同 id 命中。不重新读取核心（返回值就是核心写后读回的结果）。
   */
  applyUpdatedItem: (item: LibraryItem) => void;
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
/** 混合/语义检索的单页上限（核心缺省也是 20）；命中是 chunk 级，够首屏。 */
const HYBRID_LIMIT = 20;

const ITEM_TYPES: readonly ItemType[] = [
  "note",
  "document",
  "webpage",
  "image",
  "audio",
  "video",
  "file",
  "other",
];

/** 命中里的 `primaryType` 是字符串；未知值退到 `other`，不做类型断言。 */
function asItemType(value: string): ItemType {
  return ITEM_TYPES.find((type) => type === value) ?? "other";
}

/** 命中里的 `securityLevel` 是字符串；未知值按最保守的 `normal` 读取。 */
function asSecurityLevel(value: string): SecurityLevel {
  return value === "private" || value === "secret" ? value : "normal";
}

/** 命中里的 `cloudPolicy` 是字符串；只有明确 `cloud_allowed` 才放行。 */
function asCloudPolicy(value: string): CloudPolicy {
  return value === "cloud_allowed" ? "cloud_allowed" : "local_only";
}

/** 标签过滤的归一化：去空白、丢空串、按首次出现去重。 */
function normalizeTags(tags: string[]): string[] {
  const seen = new Set<string>();
  const normalized: string[] = [];
  for (const raw of tags) {
    const tag = raw.trim();
    if (!tag || seen.has(tag)) {
      continue;
    }
    seen.add(tag);
    normalized.push(tag);
  }
  return normalized;
}

/**
 * 命中 → 列表占位条目（按 `itemId` 首次出现去重，保持命中顺序）。
 *
 * 命中是 chunk 级片段，本身不带 `source`/`saveMode`/`revision`/`createdAt`，
 * 也不带条目的 `hasSecret`。这里只填命中里真实存在的字段，缺失字段用中性
 * 占位值，**不代表核心数据**：命中列表由 `SemanticHitList` 直接消费 `hits`，
 * 详情仍走 `getItem(selectedId)`，所以占位字段不会出现在界面上——命中模式下
 * `items` 只用于去重、计数与选中项回退（`id` = `itemId`）。命中占位的
 * `hasSecret` 固定为 false，界面不得据此判断条目有没有密码。
 */
function hitToListEntry(hit: HybridSearchHit): LibraryItem {
  return {
    id: hit.itemId,
    title: hit.title,
    primaryType: asItemType(hit.primaryType),
    // 片段是命中的证据，不是完整正文；完整正文只由详情读取提供。
    content: hit.snippet,
    tags: [...hit.tags],
    ...(hit.category ? { category: hit.category } : {}),
    source: { kind: "text", label: t("hook.library.searchHitLabel") },
    securityLevel: asSecurityLevel(hit.securityLevel),
    cloudPolicy: asCloudPolicy(hit.cloudPolicy),
    hasSecret: false,
    saveMode: "inline",
    createdAt: hit.updatedAt,
    updatedAt: hit.updatedAt,
    revision: 1,
  };
}

function hitListEntries(hits: HybridSearchHit[]): LibraryItem[] {
  const seen = new Set<string>();
  const entries: LibraryItem[] = [];
  for (const hit of hits) {
    if (seen.has(hit.itemId)) {
      continue;
    }
    seen.add(hit.itemId);
    entries.push(hitToListEntry(hit));
  }
  return entries;
}

/**
 * 信息库的轻量状态机：视图、分类、检索方式、标签过滤、列表、搜索、选中详情、收入。
 * 不使用全局 store；桥接层通过参数注入，便于测试替换。
 *
 * 类别、检索方式与标签改变都是“立即”条件（显式点选/输入，等待 180ms 只会让人
 * 以为操作失效），关键词仍是 180ms 防抖；它们共用同一条请求序号守卫，迟到的
 * 响应一律丢弃。
 *
 * 关键词非空且模式为混合/语义时走 `searchHybrid`（命中是 chunk 级，界面用
 * `hits` 渲染命中列表），其余情况仍走 `searchItems`（`hits` 恒为 `null`），
 * 因此默认行为与旧版完全一致。
 */
export function useLibrary(bridge: DesktopBridge): LibraryController {
  const [view, setViewState] = useState<LibraryView>("categories");
  const [category, setCategoryState] = useState<string | null>(null);
  const [searchMode, setSearchModeState] =
    useState<LibrarySearchMode>("keyword");
  const [tags, setTagsState] = useState<string[]>([]);
  const [query, setQuery] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [items, setItems] = useState<LibraryItem[]>([]);
  const [total, setTotal] = useState(0);
  const [hits, setHits] = useState<HybridSearchHit[] | null>(null);
  const [degraded, setDegraded] = useState<{ reason: string } | null>(null);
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
   * 进入 `all` 时同时清空类别，回到不分类的完整列表；进入叙事视图清空标签
   * （叙事视图没有标签过滤），检索方式保留，切回列表时继续生效。
   */
  const setView = useCallback((nextView: LibraryView) => {
    pinnedIdRef.current = null;
    setViewState(nextView);
    setQuery("");
    setSearchQuery("");
    if (nextView === "narratives") {
      setTagsState([]);
    }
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

  /**
   * 切换检索方式：立即生效（`loadItems` 身份变化触发重读），并清掉引用定位。
   * 目标超出当前结果集时由 `loadItems` 的选中项规则回退到首条。
   */
  const setSearchMode = useCallback((mode: LibrarySearchMode) => {
    pinnedIdRef.current = null;
    setSearchModeState(mode);
  }, []);

  /**
   * 设置标签过滤：去空白、去重；内容没变就不重复读取（失焦重复提交同一组
   * 标签不该再发一次请求），但引用定位一律清掉。变化时立即重读。
   */
  const setTags = useCallback((nextTags: string[]) => {
    pinnedIdRef.current = null;
    const normalized = normalizeTags(nextTags);
    setTagsState((current) =>
      current.length === normalized.length &&
      current.every((tag, index) => tag === normalized[index])
        ? current
        : normalized,
    );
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
      options: {
        preferredId?: string;
        category?: string | null;
        tags?: string[];
      } = {},
    ) => {
      // 显式传入的类别 / 标签（含“清成 null / []”）优先于当前 state：openItem
      // 与收入要在同一次调用里就按新条件读取，不能等下一次重渲染的闭包。
      const activeCategory =
        options.category === undefined ? category : options.category;
      const activeTags = options.tags === undefined ? tags : options.tags;
      // 空关键词与关键词模式都是列表读取；只有非空关键词 + 混合/语义模式
      // 才换通道。过滤条件（类别/标签）在两条通道上语义相同。
      const useHybrid = keyword.trim().length > 0 && searchMode !== "keyword";
      const tagFilter = activeTags.length > 0 ? { tags: [...activeTags] } : {};
      const categoryFilter = activeCategory
        ? { category: activeCategory }
        : {};
      const requestId = listGuard.next();
      setListState("loading");
      setListError(null);

      const commitSelection = (nextItems: LibraryItem[]) => {
        setSelectedId((current) => {
          const pinnedId = options.preferredId ?? pinnedIdRef.current;
          if (pinnedId) {
            // 明确的引用目标可以超出本页 50 条；列表是否包含它不影响详情定位。
            return pinnedId;
          }
          if (current && nextItems.some((item) => item.id === current)) {
            return current;
          }
          return nextItems[0]?.id ?? null;
        });
      };

      try {
        if (useHybrid) {
          const result = await bridge.searchHybrid({
            query: keyword,
            limit: HYBRID_LIMIT,
            mode: searchMode === "hybrid" ? "hybrid" : "vector",
            ...categoryFilter,
            ...tagFilter,
          });
          if (!listGuard.isCurrent(requestId)) {
            return;
          }
          const entries = hitListEntries(result.hits);
          setHits(result.hits);
          setItems(entries);
          setTotal(entries.length);
          setDegraded(
            result.degraded
              ? { reason: result.degradedReason ?? "vector_index_unavailable" }
              : null,
          );
          setListState("ready");
          setLoadedOnce(true);
          commitSelection(entries);
          return;
        }

        const result = await bridge.searchItems({
          query: keyword,
          limit: LIST_LIMIT,
          ...categoryFilter,
          ...tagFilter,
        });
        if (!listGuard.isCurrent(requestId)) {
          return;
        }
        setHits(null);
        setDegraded(null);
        setItems(result.items);
        setTotal(result.total);
        setListState("ready");
        setLoadedOnce(true);
        commitSelection(result.items);
      } catch (error) {
        if (!listGuard.isCurrent(requestId)) {
          return;
        }
        if (useHybrid) {
          // 命中检索失败：保持“命中列表”形态（空命中 + 错误），把真实错误交给
          // 界面显示，不回退到关键词结果、也不伪造空成功。
          setHits([]);
          setItems([]);
          setTotal(0);
          setDegraded(null);
        }
        setListState("error");
        setListError(describeError(error, t("hook.library.listLoadFailed")));
        setLoadedOnce(true);
      }
    },
    [bridge, category, listGuard, searchMode, tags],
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
          setDetailError(t("hook.library.itemNotFound"));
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
        setDetailError(
          describeError(error, t("hook.library.detailLoadFailed")),
        );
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
      // 引用目标可能在任意分类或标签下：回到 all 并清掉类别/关键词/标签，
      // 避免它被过滤隐藏。
      setViewState("all");
      setCategoryState(null);
      setTagsState([]);
      setQuery("");
      setSearchQuery("");
      setSelectedId(id);
      void loadItems("", { preferredId: id, category: null, tags: [] });
    },
    [loadItems],
  );

  const selectItem = useCallback((id: string) => {
    pinnedIdRef.current = null;
    setSelectedId(id);
  }, []);

  /**
   * 收入成功后的公共刷新路径（文本与密码条目共用）。
   *
   * 回到 `all` 视图与完整列表（清类别/关键词/标签）并立即置顶新条目，选中它，
   * 随后再与核心对齐一次。
   */
  const commitCapturedItem = useCallback(
    (item: LibraryItem) => {
      setViewState("all");
      setCategoryState(null);
      setTagsState([]);
      setQuery("");
      setSearchQuery("");
      setItems((current) => [
        item,
        ...current.filter((existing) => existing.id !== item.id),
      ]);
      setTotal((current) => current + 1);
      pinnedIdRef.current = null;
      setSelectedId(item.id);
      setListState("ready");
      setLoadedOnce(true);
      void loadItems("", { category: null, tags: [] });
    },
    [loadItems],
  );

  const captureText = useCallback(
    async (input: CaptureTextInput): Promise<CaptureTextResult> => {
      const result = await bridge.captureText(input);
      commitCapturedItem(result.item);
      return result;
    },
    [bridge, commitCapturedItem],
  );

  const captureUrl = useCallback(
    async (input: CaptureUrlInput): Promise<CaptureUrlResult> => {
      const result = await bridge.captureUrl(input);
      commitCapturedItem(result.item);
      return result;
    },
    [bridge, commitCapturedItem],
  );

  const captureSecret = useCallback(
    async (input: CaptureSecretInput): Promise<CaptureSecretResult> => {
      const result = await bridge.captureSecret(input);
      // 返回值只有描述条目（`hasSecret=true`）；明文不经过这里。
      commitCapturedItem(result.item);
      return result;
    },
    [bridge, commitCapturedItem],
  );

  /**
   * 纠错成功后把核心写后读回的条目放回状态，不重新读取核心。
   *
   * 详情只在它仍是选中条目时替换；列表条目与命中条目按 id 合并写后字段，
   * 让卡片立即反映新的分类 / 标签 / 标题。列表不整体重读：当前过滤条件
   * （类别 / 标签）下该条目可能已不匹配，那由后续任务完成刷新处理。
   */
  const applyUpdatedItem = useCallback((updated: LibraryItem) => {
    setSelectedItem((current) =>
      current && current.id === updated.id ? updated : current,
    );
    setItems((current) =>
      current.map((item) => (item.id === updated.id ? updated : item)),
    );
    setHits((current) =>
      current
        ? current.map((hit) => {
            if (hit.itemId !== updated.id) {
              return hit;
            }
            const nextSourceUrl =
              updated.source.kind === "url"
                ? (updated.source.location ?? undefined)
                : undefined;
            const next = {
              ...hit,
              title: updated.title,
              primaryType: updated.primaryType,
              category: updated.category ?? null,
              tags: [...updated.tags],
              summary: updated.summary,
              format: updated.format,
              sourceKind: updated.source.kind,
              sourceUrl: nextSourceUrl,
              sourceLocation: updated.source.location,
            };
            if (updated.linkedWebpages && updated.linkedWebpages.length > 0) {
              next.linkedWebpages = updated.linkedWebpages;
            } else {
              delete next.linkedWebpages;
            }
            return next;
          })
        : current,
    );
  }, []);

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
    searchMode,
    setSearchMode,
    tags,
    setTags,
    hits,
    degraded,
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
    captureUrl,
    captureSecret,
    applyUpdatedItem,
    deleteItem,
    refresh,
    reloadSelected,
    retryDetail,
  };
}
