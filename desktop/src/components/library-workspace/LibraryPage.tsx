import { useEffect, useState } from "react";
import type { KeyboardEvent } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
  LibraryItem,
} from "../../bridge/types";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useItemReanalyze } from "../../hooks/useItemReanalyze";
import type {
  LibraryController,
  LibrarySearchMode,
  LibraryView,
} from "../../hooks/useLibrary";
import type { LibraryCollectionsController } from "../../hooks/useLibraryCollections";
import {
  displayCategory,
  displayTag,
  normalizeTagsInput,
  useI18n,
} from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import type { CaptureNotice } from "../../lib/captureFeedback";
import { CaptureComposer } from "../CaptureComposer";
import { ErrorNotice } from "../ErrorNotice";
import { ItemList } from "../ItemList";
import { FolderContentViewer } from "../presenters/FolderContentViewer";
import { SearchField } from "../SearchField";
import { CategorySidebar } from "./CategorySidebar";
import { ItemDetailPanel } from "./ItemDetailPanel";
import {
  FormatContentViewer,
  hasRichBodyViewer,
} from "../presenters/FormatContentViewer";
import { LIBRARY_VIEW_HEADINGS, LIBRARY_VIEW_TABS } from "./libraryLabels";
import { NarrativeBrowser } from "./NarrativeBrowser";
import { SemanticHitList } from "./SemanticHitList";

/**
 * 文件检索页依赖的状态控制器：`useLibrary` 的既有字段加三视图字段。
 *
 * 视图字段由 `useLibrary` 提供；这里只组合类型，不复制实现，页面本身
 * 不持有列表/详情状态。
 */
export type LibraryPageLibrary = LibraryController & {
  view: LibraryView;
  setView: (view: LibraryView) => void;
  category: string | null;
  setCategory: (category: string | null) => void;
};

export interface LibraryPageProps {
  bridge: DesktopBridge;
  library: LibraryPageLibrary;
  /** 分类与叙事集合（`useLibraryCollections`）。 */
  collections: LibraryCollectionsController;
  savedHint: string;
  isMock: boolean;
  picking: boolean;
  pickerError: string | null;
  fileDropMessage: string | null;
  fileDropError: string | null;
  onPickFiles: () => void;
  onPickFolder?: () => void;
  onJobsMutated?: () => void;
  onCaptureNotify?: (notice: CaptureNotice) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

const CAPTURE_DRAWER_ID = "library-capture-drawer";
const VIEW_PANEL_ID = "library-view-panel";

/** 检索方式按钮：顺序固定，`keyword` 是默认（旧行为）。 */
const SEARCH_MODE_TABS: ReadonlyArray<{
  id: LibrarySearchMode;
  labelKey: NoParamMessageKey;
}> = [
  { id: "keyword", labelKey: "lib.searchMode.keyword" },
  { id: "hybrid", labelKey: "lib.searchMode.hybrid" },
  { id: "semantic", labelKey: "lib.searchMode.semantic" },
];

/** 标签输入的提交口径：按空白拆分、丢空串、内置英文别名归一为规范键并去重。 */
function parseTags(value: string): string[] {
  return normalizeTagsInput(value.split(/\s+/));
}

const PLUS_ICON = (
  <svg
    className="library-icon"
    viewBox="0 0 24 24"
    fill="none"
    aria-hidden="true"
  >
    <path
      d="M12 5v14M5 12h14"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
    />
  </svg>
);

/**
 * 页签徽标：只在计数可信时显示。
 *
 * “全部条目”用列表总数；选中类别时该总数只代表类别内结果，会误导，
 * 所以此时不显示徽标。分类/叙事徽标只在集合读取成功后显示。
 */
function tabCount(
  view: LibraryView,
  library: LibraryPageLibrary,
  collections: LibraryCollectionsController,
): number | null {
  if (view === "categories") {
    return collections.categoriesState === "ready"
      ? collections.categories.length
      : null;
  }
  if (view === "narratives") {
    return collections.narrativesState === "ready"
      ? collections.narratives.length
      : null;
  }
  return library.loadedOnce && !library.category ? library.total : null;
}

/**
 * 文件检索三视图：全部条目 / 分类浏览 / 叙事浏览。
 *
 * 页面只组合状态与组件：列表/搜索/详情来自 `useLibrary`，分类与叙事来自
 * `useLibraryCollections`；收入抽屉默认收起到“收入条目”按钮后面。
 */
export function LibraryPage({
  bridge,
  library,
  collections,
  savedHint,
  isMock,
  picking,
  pickerError,
  fileDropMessage,
  fileDropError,
  onPickFiles,
  onPickFolder,
  onJobsMutated,
  onCaptureNotify,
  onReanalyze,
  reanalyzeStates,
}: LibraryPageProps) {
  const { t, tPlural, locale } = useI18n();
  const localReanalyze = useItemReanalyze(bridge, {
    onReanalyzed: (result) => {
      library.applyUpdatedItem(result.item);
      onJobsMutated?.();
    },
  });
  const effectiveOnReanalyze = onReanalyze ?? localReanalyze.reanalyze;
  const effectiveReanalyzeStates =
    onReanalyze !== undefined ? reanalyzeStates : localReanalyze.entries;
  const [captureOpen, setCaptureOpen] = useState(false);
  const [tagDraft, setTagDraft] = useState(() =>
    library.tags.map((tag) => displayTag(tag, locale)).join(" "),
  );
  const view = library.view;
  const isNarratives = view === "narratives";

  // 标签过滤的受控值来自 controller（进入叙事视图等外部变化会清空它）；
  // 输入过程中本地草稿保持原样，回车/失焦提交时才写回 controller。
  const tagsText = library.tags.map((tag) => displayTag(tag, locale)).join(" ");
  useEffect(() => {
    setTagDraft(tagsText);
  }, [tagsText]);

  const commitTags = () => {
    library.setTags(parseTags(tagDraft));
  };

  const changeView = (next: LibraryView) => {
    if (next === view) {
      return;
    }
    // `useLibrary.setView` 自己负责清空关键词；这里不再重复写 query。
    library.setView(next);
  };

  const handleViewKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") {
      nextIndex = (index + 1) % LIBRARY_VIEW_TABS.length;
    } else if (event.key === "ArrowLeft") {
      nextIndex = (index - 1 + LIBRARY_VIEW_TABS.length) % LIBRARY_VIEW_TABS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = LIBRARY_VIEW_TABS.length - 1;
    }
    if (nextIndex === null) {
      return;
    }
    event.preventDefault();
    const next = LIBRARY_VIEW_TABS[nextIndex];
    changeView(next.id);
    document.getElementById(`library-view-tab-${next.id}`)?.focus();
  };

  const scheduleWebpageRefresh = () => {
    window.setTimeout(() => {
      library.refresh();
      library.reloadSelected();
      collections.refresh();
      onJobsMutated?.();
    }, 2500);
  };

  const handleCapture = async (
    input: CaptureTextInput,
  ): Promise<CaptureTextResult> => {
    const result = await library.captureText(input);
    const hasChildWebpages = (result.item.linkedWebpages?.length ?? 0) > 0;
    if (result.item.primaryType === "webpage" || hasChildWebpages) {
      onJobsMutated?.();
    }
    // 新条目会改变分类计数；集合读取失败不影响本次收入结果。
    collections.refresh();
    if (result.jobId || result.item.primaryType === "webpage" || hasChildWebpages) {
      scheduleWebpageRefresh();
    }
    return result;
  };

  const handleCaptureSecret = async (
    input: CaptureSecretInput,
  ): Promise<CaptureSecretResult> => {
    const result = await library.captureSecret(input);
    // 密码条目的描述同样进入列表与流水线；刷新路径与普通收入一致。
    collections.refresh();
    return result;
  };

  const handleDelete = async (itemId: string) => {
    await library.deleteItem(itemId);
    // 只有核心删除成功后才更新分类计数；失败仍由卡片展示原错误。
    collections.refreshCategories();
  };

  const handleItemUpdated = (updated: LibraryItem) => {
    // 纠错返回的是核心写后读回的条目：直接放回详情与列表，不伪造也不重读。
    library.applyUpdatedItem(updated);
    // 分类可能变了，分类计数与叙事成员随之变化。
    collections.refresh();
  };

  const narrativeTotal = collections.narratives.length;
  const countLabel = isNarratives
    ? collections.narrativesState === "loading" && narrativeTotal === 0
      ? t("common.loading")
      : tPlural("lib.count.narratives", narrativeTotal)
    : library.hits !== null
      ? tPlural("lib.count.semanticMatches", library.total)
      : !library.loadedOnce
        ? t("common.loading")
        : library.query.trim()
          ? tPlural("lib.count.matches", library.total)
          : tPlural("common.itemCount", library.total);

  const heading = LIBRARY_VIEW_HEADINGS[view];
  const filterNote = isNarratives
    ? t("lib.filterNote.narratives")
    : view === "categories"
      ? library.category
        ? displayCategory(library.category, locale)
        : t("lib.categories.all")
      : t("lib.filterNote.recent");
  const categoryScope = view === "categories" ? library.category : null;

  return (
    <div className="library-page">
      <header className="library-page-header">
        <div>
          <span className="pane-eyebrow">LOCAL LIBRARY</span>
          <h1>{t("lib.page.title")}</h1>
          <p>{t("lib.page.subtitle")}</p>
        </div>
        <div className="library-header-actions">
          <span className="library-total" aria-live="polite">
            {countLabel}
          </span>
          <button
            type="button"
            className="primary-button library-capture-toggle"
            aria-expanded={captureOpen}
            aria-controls={CAPTURE_DRAWER_ID}
            onClick={() => setCaptureOpen((open) => !open)}
          >
            {PLUS_ICON}
            {t("lib.page.captureButton")}
          </button>
        </div>
      </header>

      {captureOpen ? (
        <section
          className="library-capture-drawer"
          id={CAPTURE_DRAWER_ID}
          aria-label={t("lib.page.captureButton")}
        >
          <CaptureComposer
            onCapture={handleCapture}
            onCaptureSecret={handleCaptureSecret}
            savedHint={savedHint}
            onCaptureNotify={onCaptureNotify}
            suppressInlineResult={Boolean(onCaptureNotify)}
          />

          {!isMock ? (
            <div className="library-file-row">
              <button
                type="button"
                className="ghost-button"
                disabled={picking}
                onClick={() => onPickFiles()}
              >
                {t(picking ? "lib.page.picking" : "lib.page.pickFiles")}
              </button>
              {onPickFolder ? (
                <button
                  type="button"
                  className="ghost-button"
                  disabled={picking}
                  onClick={() => onPickFolder()}
                >
                  {t(picking ? "lib.page.picking" : "lib.page.pickFolder")}
                </button>
              ) : null}
              <p className="file-drop-hint">{t("lib.page.dropHint")}</p>
            </div>
          ) : null}

          {!onCaptureNotify && pickerError ? (
            <p className="field-error file-drop-error" role="alert">
              {pickerError}
            </p>
          ) : null}
          {!onCaptureNotify && fileDropMessage ? (
            <p className="file-drop-status" role="status">
              {fileDropMessage}
            </p>
          ) : null}
          {!onCaptureNotify && fileDropError ? (
            <p className="field-error file-drop-error" role="alert">
              {fileDropError}
            </p>
          ) : null}
        </section>
      ) : null}

      <section
        className="library-browser"
        aria-label={t("lib.page.browserAria")}
      >
        <div className="library-toolbar">
          <div
            className="library-view-tabs"
            role="tablist"
            aria-label={t("lib.page.viewTabsAria")}
          >
            {LIBRARY_VIEW_TABS.map((tab, index) => {
              const count = tabCount(tab.id, library, collections);
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  id={`library-view-tab-${tab.id}`}
                  className={`library-view-tab${view === tab.id ? " is-active" : ""}`}
                  aria-label={tab.label}
                  aria-selected={view === tab.id}
                  aria-controls={VIEW_PANEL_ID}
                  tabIndex={view === tab.id ? 0 : -1}
                  onClick={() => changeView(tab.id)}
                  onKeyDown={(event) => handleViewKeyDown(event, index)}
                >
                  {tab.label}
                  {count === null ? null : (
                    <span className="library-tab-count">{count}</span>
                  )}
                </button>
              );
            })}
          </div>

          <SearchField
            value={library.query}
            onChange={library.setQuery}
            placeholder={t(
              isNarratives
                ? "lib.page.searchPlaceholder.narratives"
                : "lib.search.placeholder",
            )}
          />

          {!isNarratives ? (
            <div className="library-search-controls">
              {/* 检索方式只影响非空关键词；默认关键词即旧行为。 */}
              <div
                className="library-mode-group"
                role="group"
                aria-label={t("lib.page.searchModeAria")}
              >
                {SEARCH_MODE_TABS.map((mode) => (
                  <button
                    key={mode.id}
                    type="button"
                    className={`library-mode-button${library.searchMode === mode.id ? " is-active" : ""}`}
                    aria-pressed={library.searchMode === mode.id}
                    onClick={() => library.setSearchMode(mode.id)}
                  >
                    {t(mode.labelKey)}
                  </button>
                ))}
              </div>

              {/* 标签是 AND 过滤；本地草稿在回车/失焦时按空白拆分提交。 */}
              <input
                type="text"
                className="library-tag-filter"
                aria-label={t("lib.page.tagFilterAria")}
                autoComplete="off"
                value={tagDraft}
                placeholder={t("lib.page.tagFilterPlaceholder")}
                onChange={(event) => setTagDraft(event.target.value)}
                onBlur={commitTags}
                onKeyDown={(event) => {
                  if (event.key !== "Enter") {
                    return;
                  }
                  event.preventDefault();
                  commitTags();
                }}
              />
            </div>
          ) : null}
        </div>

        <div className="library-subheader">
          <div className="library-view-heading">
            <strong>{heading.title}</strong>
            <span>{heading.description}</span>
          </div>
          <span className="library-filter-note">{filterNote}</span>
        </div>

        <div
          className="library-view-body"
          id={VIEW_PANEL_ID}
          role="tabpanel"
          aria-labelledby={`library-view-tab-${view}`}
        >
          {isNarratives ? (
            <NarrativeBrowser
              bridge={bridge}
              narratives={collections.narratives}
              state={collections.narrativesState}
              error={collections.narrativesError}
              query={library.query}
              onRetry={collections.refreshNarratives}
              onClearSearch={() => library.setQuery("")}
              onOpenItem={library.openItem}
              onReanalyze={effectiveOnReanalyze}
              reanalyzeStates={effectiveReanalyzeStates}
            />
          ) : (
            <div
              className={`library-items-layout${view === "categories" ? " with-categories" : ""}`}
            >
              {view === "categories" ? (
                <CategorySidebar
                  categories={collections.categories}
                  state={collections.categoriesState}
                  error={collections.categoriesError}
                  selected={library.category}
                  totalCount={library.category ? null : library.total}
                  onSelect={library.setCategory}
                  onRetry={collections.refreshCategories}
                />
              ) : null}

              <section
                className="library-results-panel"
                aria-label={t("lib.page.resultsAria")}
              >
                {library.degraded ? (
                  <p className="library-degraded-note" role="status">
                    {t("lib.page.degradedNote", {
                      reason: library.degraded.reason,
                    })}
                  </p>
                ) : null}

                <div className="library-results-caption">
                  <span className="library-active-filter">
                    {view === "categories"
                      ? library.category
                        ? displayCategory(library.category, locale)
                        : t("lib.categories.all")
                      : t("lib.page.captionRecent")}
                  </span>
                  <span>{t("lib.filterNote.recent")}</span>
                </div>

                {library.listError && library.items.length > 0 ? (
                  <div className="library-inline-error">
                    <ErrorNotice
                      compact
                      message={library.listError}
                      onRetry={library.refresh}
                    />
                  </div>
                ) : null}

                <div className="library-results-scroll">
                  {library.hits !== null ? (
                    <SemanticHitList
                      hits={library.hits}
                      selectedId={library.selectedId}
                      listState={library.listState}
                      listError={library.listError}
                      onSelect={library.selectItem}
                      onReanalyze={effectiveOnReanalyze}
                      reanalyzeStates={effectiveReanalyzeStates}
                      onRetry={library.refresh}
                      onClearSearch={() => library.setQuery("")}
                    />
                  ) : (
                    <ItemList
                      items={library.items}
                      selectedId={library.selectedId}
                      listState={library.listState}
                      loadedOnce={library.loadedOnce}
                      listError={library.listError}
                      query={library.query.trim()}
                      runtime={bridge.info.runtime}
                      onSelect={library.selectItem}
                      onOpenItem={library.openItem}
                      onOpenUrl={(itemId) => void bridge.openItemUrl({ itemId })}
                      onDelete={handleDelete}
                      onReanalyze={effectiveOnReanalyze}
                      reanalyzeStates={effectiveReanalyzeStates}
                      onClearSearch={() => library.setQuery("")}
                      onRetry={library.refresh}
                      emptyTitle={
                        categoryScope
                          ? t("lib.page.emptyCategoryTitle", {
                              category: categoryScope,
                            })
                          : undefined
                      }
                      emptyDescription={
                        categoryScope
                          ? t("lib.page.emptyCategoryDesc")
                          : undefined
                      }
                    />
                  )}
                </div>
              </section>

              <section
                className="library-detail-pane"
                aria-label={t("lib.detail.regionAria")}
              >
                {library.selectedItem &&
                (library.selectedItem.primaryType === "folder" ||
                  library.selectedItem.format === "folder" ||
                  library.selectedItem.source.kind === "folder") ? (
                  <FolderContentViewer
                    bridge={bridge}
                    item={library.selectedItem}
                    runtime={bridge.info.runtime}
                    onOpenItem={library.openItem}
                    onItemUpdated={handleItemUpdated}
                    onJobsMutated={onJobsMutated}
                  />
                ) : null}
                {(() => {
                  const showRichViewer = Boolean(
                    library.selectedItem &&
                      hasRichBodyViewer(library.selectedItem),
                  );
                  return (
                    <>
                      {showRichViewer && library.selectedItem ? (
                        <FormatContentViewer
                          bridge={bridge}
                          item={library.selectedItem}
                          runtime={bridge.info.runtime}
                          onOpenItem={library.openItem}
                          onItemUpdated={handleItemUpdated}
                          onJobsMutated={onJobsMutated}
                        />
                      ) : null}
                      <ItemDetailPanel
                        bridge={bridge}
                        runtime={bridge.info.runtime}
                        item={library.selectedItem}
                        state={library.detailState}
                        error={library.detailError}
                        onRetry={library.retryDetail}
                        onOpenItem={library.openItem}
                        onOpenUrl={(itemId) =>
                          void bridge.openItemUrl({ itemId })
                        }
                        onItemUpdated={handleItemUpdated}
                        onReanalyze={effectiveOnReanalyze}
                        hideRichBody={showRichViewer}
                        reanalyzeEntry={
                          library.selectedItem
                            ? effectiveReanalyzeStates?.[library.selectedItem.id]
                            : undefined
                        }
                      />
                    </>
                  );
                })()}
              </section>
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
