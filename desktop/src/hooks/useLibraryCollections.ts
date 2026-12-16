import { useCallback } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { CategorySummary, NarrativeSummary } from "../bridge/types";
import { t } from "../i18n";
import type { AsyncState } from "./useAsyncResource";
import { useAsyncResource } from "./useAsyncResource";
import type { LibraryView } from "./useLibrary";

/** 叙事首版读取最近 200 条，与实施记录 §1.1 的约定一致。 */
const NARRATIVE_PAGE_LIMIT = 200;

export interface LibraryCollectionsController {
  /** 仍有可见条目的分类与真实计数（count DESC, name ASC）。 */
  categories: CategorySummary[];
  categoriesState: AsyncState;
  categoriesError: string | null;
  /** 最近更新在前的一页叙事摘要。 */
  narratives: NarrativeSummary[];
  narrativesState: AsyncState;
  narrativesError: string | null;
  /** 刷新集合：总是重读分类，仅当前处于叙事视图时重读叙事。 */
  refresh: () => void;
  refreshCategories: () => void;
  refreshNarratives: () => void;
}

/**
 * 文件检索页的集合数据：分类计数与叙事列表。
 *
 * - 分类只在文件页启用（`enabled`）时读取；叙事还要额外满足当前是叙事视图，
 *   避免每次切页都拉一页用不上的数据；
 * - `useAsyncResource` 负责 loading/ready/error、旧请求失效与轮询；这里额外打开
 *   `invalidateOnDisable`，让禁用或切走视图的迟到响应不得写回状态；
 * - 两个集合各自独立取数，分类失败不影响叙事（反之亦然）。
 */
export function useLibraryCollections(
  bridge: DesktopBridge,
  enabled: boolean,
  view: LibraryView,
): LibraryCollectionsController {
  const categories = useAsyncResource<CategorySummary[]>({
    loader: () => bridge.listCategories(),
    initial: [],
    errorMessage: t("hook.library.categoriesLoadFailed"),
    enabled,
    invalidateOnDisable: true,
  });

  const narrativesEnabled = enabled && view === "narratives";
  const narratives = useAsyncResource<NarrativeSummary[]>({
    loader: () =>
      bridge.listNarratives({
        limit: NARRATIVE_PAGE_LIMIT,
        offset: 0,
      }),
    initial: [],
    errorMessage: t("hook.library.narrativesLoadFailed"),
    enabled: narrativesEnabled,
    invalidateOnDisable: true,
  });

  const { refresh: refreshCategories } = categories;
  const { refresh: refreshNarratives } = narratives;

  const refresh = useCallback(() => {
    if (!enabled) {
      return;
    }
    // 分类计数会因为收入/删除变化，所以总是重读；
    // 叙事只在当前确实展示叙事列表时才值得再拉一页。
    refreshCategories();
    if (narrativesEnabled) {
      refreshNarratives();
    }
  }, [enabled, narrativesEnabled, refreshCategories, refreshNarratives]);

  return {
    categories: categories.data,
    categoriesState: categories.state,
    categoriesError: categories.error,
    narratives: narratives.data,
    narrativesState: narratives.state,
    narrativesError: narratives.error,
    refresh,
    refreshCategories,
    refreshNarratives,
  };
}
