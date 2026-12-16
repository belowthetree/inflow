import { useCallback, useRef } from "react";
import type { RefObject } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
  HybridSearchHit,
} from "../../bridge/types";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import type { LibraryCollectionsController } from "../../hooks/useLibraryCollections";
import { useOmniComposer } from "../../hooks/useOmniComposer";
import type {
  ResultSplitMode,
  ResultViewMode,
  SearchWorkspaceController,
} from "../../hooks/useSearchWorkspace";
import { displayCategory, useI18n } from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import type { CaptureNotice } from "../../lib/captureFeedback";
import type { LibraryPageLibrary } from "../library-workspace/LibraryPage";
import { LibraryPage } from "../library-workspace/LibraryPage";
import {
  SearchResultFeed,
  focusResultNavigation,
} from "../presenters/SearchResultFeed";
import { BrandMark } from "../BrandMark";
import { AgentRecommendSection } from "./AgentRecommendSection";
import { EntityQuickStrip } from "./EntityQuickStrip";
import { SearchHeroBar } from "./SearchHeroBar";

export interface SearchHomePageProps {
  bridge: DesktopBridge;
  workspace: SearchWorkspaceController;
  library: LibraryPageLibrary;
  collections: LibraryCollectionsController;
  searchInputRef: RefObject<HTMLTextAreaElement | null>;
  selectedItemId: string | null;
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
  onCaptureText: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  onCaptureSecret: (input: CaptureSecretInput) => Promise<CaptureSecretResult>;
  onSelectHit: (hit: HybridSearchHit) => void;
  /** 文件夹结果卡展开匹配子项时回调（只记录点击历史，不打开详情）。 */
  onFolderExpanded?: (hit: HybridSearchHit) => void;
  onOpenItem: (itemId: string) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

const VIEW_MODES: ReadonlyArray<{
  id: ResultViewMode;
  labelKey: NoParamMessageKey;
}> = [
  { id: "auto", labelKey: "search.view.auto" },
  { id: "list", labelKey: "search.view.list" },
  { id: "grid", labelKey: "search.view.grid" },
  { id: "gallery", labelKey: "search.view.gallery" },
];

const SPLIT_MODES: ReadonlyArray<{
  id: ResultSplitMode;
  labelKey: NoParamMessageKey;
}> = [
  { id: "combined", labelKey: "search.split.combined" },
  { id: "agent", labelKey: "search.split.agent" },
  { id: "local", labelKey: "search.split.local" },
];

/** 快速浏览三卡的线性图标（24×24 viewBox，细描边风格，无框放置）。 */
const BROWSE_GLYPHS = {
  all: "M12 4l8 4.5-8 4.5-8-4.5zM4 13l8 4.5 8-4.5",
  categories:
    "M4.5 4.5h6v6h-6zM13.5 4.5h6v6h-6zM4.5 13.5h6v6h-6zM13.5 13.5h6v6h-6z",
  narratives:
    "M12 6.8C10.4 5.2 7.9 4.6 4.5 4.6v13.2c3.4 0 5.9.6 7.5 2.2 1.6-1.6 4.1-2.2 7.5-2.2V4.6c-3.4 0-5.9.6-7.5 2.2zM12 6.8v13.2",
} as const;

function BrowseGlyph({ path }: { path: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.65}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d={path} />
    </svg>
  );
}

/**
 * Search-First 统一主页：
 * - 单一稳定组件树，保证 `<SearchHeroBar>` 在 `idle → live → agent → browse`
 *   之间切换时永不卸载，输入焦点与中文输入法组合态始终连续不断。
 * - 空态首页自上而下：品牌标与标题 → 统一胶囊输入台（绝对焦点） → 快捷提示 → 快捷浏览三卡 → 分类速览。
 */
export function SearchHomePage({
  bridge,
  workspace,
  library,
  collections,
  searchInputRef,
  selectedItemId,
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
  onCaptureText,
  onCaptureSecret,
  onSelectHit,
  onFolderExpanded,
  onOpenItem,
  onReanalyze,
  reanalyzeStates,
}: SearchHomePageProps) {
  const { t, tPlural, locale } = useI18n();
  const isIdle = workspace.stage === "idle";
  const isBrowseOpen = isIdle && workspace.browseTab !== null;
  const isHeroCentered = isIdle && !isBrowseOpen;
  const isAgentStage = workspace.stage === "agent";

  const omni = useOmniComposer({
    bridge,
    workspace,
    onCaptureText,
    onCaptureSecret,
    savedHint,
    onCaptureNotify,
  });

  const resultsRef = useRef<HTMLDivElement | null>(null);
  // 输入框按 Tab：把焦点移入当前游标结果（无游标取第一条）；没有可聚焦结果时返回 false。
  const focusResults = useCallback(
    () => focusResultNavigation(resultsRef.current),
    [],
  );

  const showAgentSection =
    isAgentStage &&
    (workspace.resultSplit === "combined" || workspace.resultSplit === "agent");
  const showLocalSection =
    !isAgentStage ||
    workspace.resultSplit === "combined" ||
    workspace.resultSplit === "local";

  const openBrowseTab = (tab: "all" | "categories" | "narratives") => {
    workspace.setBrowseTab(tab);
    library.setView(tab);
  };

  return (
    <main
      className={`search-home-shell${isHeroCentered ? " is-hero-idle" : isBrowseOpen ? " is-browse" : ` is-${workspace.stage}`}`}
      aria-label={t(
        isHeroCentered
          ? "search.home.aria.idle"
          : isBrowseOpen
            ? "search.home.aria.browse"
            : "search.home.aria.results",
      )}
    >
      <div
        className={`search-header-zone${isHeroCentered ? " is-centered" : " is-sticky"}`}
      >
        {isHeroCentered ? (
          <div className="search-idle-brand">
            <span className="search-idle-logo" aria-hidden="true">
              <BrandMark size={60} />
            </span>
            <h1>{t("brand.name")}</h1>
            <p>{t("search.home.tagline")}</p>
          </div>
        ) : null}

        <SearchHeroBar
          variant={isHeroCentered ? "hero" : "compact"}
          inputRef={searchInputRef}
          omni={omni}
          onSubmitAgent={() => void workspace.submitToAgent()}
          onFocusResults={focusResults}
          onOpenItem={onOpenItem}
          searchMode={workspace.searchMode}
          onSearchModeChange={workspace.setSearchMode}
          categories={collections.categories}
          categoryFilter={workspace.categoryFilter}
          onCategoryFilterChange={workspace.setCategoryFilter}
          tagFilters={workspace.tagFilters}
          onToggleTagFilter={workspace.toggleTagFilter}
          formatFilter={workspace.formatFilter}
          onFormatFilterChange={workspace.setFormatFilter}
          onClearFilters={workspace.clearFilters}
          hasActiveFilters={workspace.hasActiveFilters}
          isMock={isMock}
          picking={picking}
          pickerError={isBrowseOpen ? null : pickerError}
          fileDropMessage={isBrowseOpen ? null : fileDropMessage}
          fileDropError={isBrowseOpen ? null : fileDropError}
          onPickFiles={onPickFiles}
          onPickFolder={onPickFolder}
          suppressCaptureStatus={Boolean(onCaptureNotify)}
          agentPending={workspace.agent.pending}
        />

        {isHeroCentered ? (
          <>
            <p className="search-idle-hint">{t("search.home.idleHint")}</p>

            <div
              className="search-quick-browse"
              aria-label={t("search.home.quickBrowseAria")}
            >
              <button
                type="button"
                className="quick-browse-card"
                onClick={() => openBrowseTab("all")}
              >
                <span className="quick-browse-icon" aria-hidden="true">
                  <BrowseGlyph path={BROWSE_GLYPHS.all} />
                </span>
                <span className="quick-browse-text">
                  <strong>{t("search.home.browse.all.title")}</strong>
                  <small>{t("search.home.browse.all.subtitle")}</small>
                </span>
                {library.loadedOnce ? (
                  <span className="quick-browse-count">{library.total}</span>
                ) : null}
              </button>
              <button
                type="button"
                className="quick-browse-card"
                onClick={() => openBrowseTab("categories")}
              >
                <span className="quick-browse-icon" aria-hidden="true">
                  <BrowseGlyph path={BROWSE_GLYPHS.categories} />
                </span>
                <span className="quick-browse-text">
                  <strong>{t("search.home.browse.categories.title")}</strong>
                  <small>{t("search.home.browse.categories.subtitle")}</small>
                </span>
                {collections.categoriesState === "ready" ? (
                  <span className="quick-browse-count">
                    {collections.categories.length}
                  </span>
                ) : null}
              </button>
              <button
                type="button"
                className="quick-browse-card"
                onClick={() => openBrowseTab("narratives")}
              >
                <span className="quick-browse-icon" aria-hidden="true">
                  <BrowseGlyph path={BROWSE_GLYPHS.narratives} />
                </span>
                <span className="quick-browse-text">
                  <strong>{t("search.home.browse.narratives.title")}</strong>
                  <small>{t("search.home.browse.narratives.subtitle")}</small>
                </span>
                {collections.narrativesState === "ready" ? (
                  <span className="quick-browse-count">
                    {collections.narratives.length}
                  </span>
                ) : null}
              </button>
            </div>

            {collections.categories.length > 0 ? (
              <div
                className="search-idle-categories"
                aria-label={t("search.home.quickCategoriesAria")}
              >
                <span className="idle-cat-label">
                  {t("search.home.quickCategoriesLabel")}
                </span>
                {collections.categories.slice(0, 8).map((cat) => (
                  <button
                    key={cat.name}
                    type="button"
                    className="idle-cat-chip"
                    onClick={() => {
                      workspace.setCategoryFilter(cat.name);
                    }}
                  >
                    <span>{displayCategory(cat.name, locale)}</span>
                    <span className="idle-cat-count">{cat.count}</span>
                  </button>
                ))}
              </div>
            ) : null}
          </>
        ) : null}

        {isBrowseOpen ? (
          <div className="search-browse-bar">
            <button
              type="button"
              className="ghost-button compact-btn"
              onClick={() => workspace.setBrowseTab(null)}
            >
              {t("search.home.backToHome")}
            </button>
            <span className="search-browse-hint">
              {t("search.home.browseHint")}
            </span>
          </div>
        ) : null}

        {!isIdle ? (
          <EntityQuickStrip
            entities={workspace.entityHits}
            activeCategory={workspace.categoryFilter}
            activeTags={workspace.tagFilters}
            onSelectCategory={(cat) =>
              workspace.setCategoryFilter(
                workspace.categoryFilter === cat ? null : cat,
              )
            }
            onToggleTag={workspace.toggleTagFilter}
            onSelectNarrative={(title) => {
              workspace.setQuery(title);
            }}
          />
        ) : null}
      </div>

      {isBrowseOpen ? (
        <div className="search-browse-body">
          <LibraryPage
            bridge={bridge}
            library={library}
            collections={collections}
            savedHint={savedHint}
            isMock={isMock}
            picking={picking}
            pickerError={pickerError}
            fileDropMessage={fileDropMessage}
            fileDropError={fileDropError}
            onPickFiles={onPickFiles}
            onPickFolder={onPickFolder}
            onJobsMutated={onJobsMutated}
            onCaptureNotify={onCaptureNotify}
            onReanalyze={onReanalyze}
            reanalyzeStates={reanalyzeStates}
          />
        </div>
      ) : null}

      {!isIdle ? (
        <div className="search-results-canvas">
          <div className="search-results-toolbar">
            <div className="search-toolbar-left">
              {isAgentStage ? (
                <div
                  className="search-split-tabs"
                  role="tablist"
                  aria-label={t("search.results.splitAria")}
                >
                  {SPLIT_MODES.map((tab) => (
                    <button
                      key={tab.id}
                      type="button"
                      role="tab"
                      aria-selected={workspace.resultSplit === tab.id}
                      className={`search-split-tab${workspace.resultSplit === tab.id ? " is-active" : ""}`}
                      onClick={() => workspace.setResultSplit(tab.id)}
                    >
                      {t(tab.labelKey)}
                    </button>
                  ))}
                </div>
              ) : (
                <span className="search-hit-summary" aria-live="polite">
                  {workspace.liveLoading
                    ? t("search.results.loading")
                    : tPlural("search.results.hitCount", workspace.totalHits)}
                </span>
              )}
            </div>

            <div className="search-toolbar-right">
              {!isAgentStage &&
              omni.effectiveIntent.kind === "search" &&
              omni.draft.trim() ? (
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  disabled={omni.captureStatus === "saving"}
                  onClick={() => void omni.submitCapture()}
                >
                  {t("search.results.captureCurrent")}
                </button>
              ) : null}
              {showLocalSection ? (
                <div
                  className="view-mode-switcher"
                  role="group"
                  aria-label={t("search.results.viewModeAria")}
                >
                  {VIEW_MODES.map((mode) => (
                    <button
                      key={mode.id}
                      type="button"
                      className={`view-mode-btn${workspace.viewMode === mode.id ? " is-active" : ""}`}
                      aria-pressed={workspace.viewMode === mode.id}
                      onClick={() => workspace.setViewMode(mode.id)}
                    >
                      {t(mode.labelKey)}
                    </button>
                  ))}
                </div>
              ) : null}
            </div>
          </div>

          {!isAgentStage && workspace.query.trim() ? (
            <div className="agent-cta-banner">
              <div className="agent-cta-copy">
                <span className="agent-sparkle" aria-hidden="true">
                  ✦
                </span>
                <span>
                  {t("search.agentCta.prefix")}
                  <strong>Enter</strong>
                  {tPlural("search.agentCta.suffix", workspace.totalHits)}
                </span>
              </div>
              <button
                type="button"
                className="primary-button compact-btn"
                onClick={() => void workspace.submitToAgent()}
              >
                {t("search.agentCta.button")}
              </button>
            </div>
          ) : null}

          {showAgentSection ? (
            <AgentRecommendSection
              agent={workspace.agent}
              runtime={bridge.info.runtime}
              surface="main"
              restoringHistory={workspace.restoringHistory}
              restoreError={workspace.restoreError}
              onOpenItem={onOpenItem}
              onOpenUrl={(itemId) => void bridge.openItemUrl({ itemId })}
              onReanalyze={onReanalyze}
              reanalyzeStates={reanalyzeStates}
              onFollowUp={(question) =>
                void workspace.submitToAgent(question, { followUp: true })
              }
              onFillSearch={(nextQuery) => workspace.setQuery(nextQuery)}
              onRetryLast={() => {
                if (workspace.agent.failure) {
                  void workspace.agent.ask(
                    workspace.agent.failure.question,
                    false,
                  );
                }
              }}
            />
          ) : null}

          {showLocalSection ? (
            <section
              className="local-results-section"
              aria-label={t("search.results.localSectionAria")}
            >
              {isAgentStage ? (
                <header className="local-results-heading">
                  <h3>
                    {tPlural("search.results.localHeading", workspace.totalHits)}
                  </h3>
                  <span>{t("search.results.localSubheading")}</span>
                </header>
              ) : null}

              <SearchResultFeed
                hits={workspace.hits}
                runtime={bridge.info.runtime}
                viewMode={workspace.viewMode}
                loading={workspace.liveLoading}
                error={workspace.liveError}
                degraded={workspace.degraded}
                degradedReason={workspace.degradedReason}
                query={workspace.query.trim()}
                selectedItemId={selectedItemId}
                containerRef={resultsRef}
                activeHitId={workspace.activeHitId}
                onActiveHitChange={workspace.setActiveHitId}
                onFocusInput={() => searchInputRef.current?.focus()}
                onSelectHit={onSelectHit}
                onOpenDetails={onSelectHit}
                onOpenLinkedItem={onOpenItem}
                onFolderExpanded={onFolderExpanded}
                bridge={bridge}
                onRetry={() => workspace.refreshCurrentSearch()}
                onAskAgent={() => void workspace.submitToAgent()}
                onQuickCaptureQuery={
                  omni.effectiveIntent.kind === "search" &&
                  omni.draft.trim() &&
                  omni.draft.trim() === workspace.query.trim()
                    ? () => void omni.submitCapture()
                    : undefined
                }
                onFilterCategory={(cat) => workspace.setCategoryFilter(cat)}
                onFilterTag={(tag) => workspace.toggleTagFilter(tag)}
                onClearFilters={workspace.clearFilters}
                hasActiveFilters={workspace.hasActiveFilters}
                onReanalyze={onReanalyze}
                reanalyzeStates={reanalyzeStates}
              />
            </section>
          ) : null}
        </div>
      ) : null}
    </main>
  );
}
