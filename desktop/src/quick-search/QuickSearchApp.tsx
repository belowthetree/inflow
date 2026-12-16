import { useCallback, useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureTextInput,
  CategorySummary,
  HybridSearchHit,
  LibraryItem,
  QuickSearchHandoff,
} from "../bridge/types";
import { CaptureToast } from "../components/CaptureToast";
import { ItemDetailPanel } from "../components/library-workspace/ItemDetailPanel";
import { FormatContentViewer } from "../components/presenters/FormatContentViewer";
import {
  SearchResultFeed,
  focusHitCard,
  focusResultNavigation,
} from "../components/presenters/SearchResultFeed";
import { ReanalyzeButton, ReanalyzeFeedback } from "../components/ReanalyzeButton";
import { AgentRecommendSection } from "../components/search-home/AgentRecommendSection";
import { EntityQuickStrip } from "../components/search-home/EntityQuickStrip";
import { SearchHeroBar } from "../components/search-home/SearchHeroBar";
import { useCaptureToast } from "../hooks/useCaptureToast";
import { useDetailBackNavigation } from "../hooks/useDetailBackNavigation";
import { useFileDrop } from "../hooks/useFileDrop";
import { useItemReanalyze } from "../hooks/useItemReanalyze";
import type { DetailState } from "../hooks/useLibrary";
import { useOmniComposer } from "../hooks/useOmniComposer";
import type {
  ResultSplitMode,
  ResultViewMode,
} from "../hooks/useSearchWorkspace";
import { useSearchWorkspace } from "../hooks/useSearchWorkspace";
import { t as translate, useI18n } from "../i18n";
import type { NoParamMessageKey } from "../i18n";
import { buildCaptureErrorNotice } from "../lib/captureFeedback";
import { submitShortcutLabel } from "../lib/platform";
import {
  notifyHistoryMutatedAcrossWindows,
  notifyLibraryMutatedAcrossWindows,
} from "../lib/quickSearchSync";

export interface QuickSearchAppProps {
  bridge: DesktopBridge;
}

interface QuickSearchShownPayload {
  seq: number;
  maxHeight: number;
}

const VIEW_MODES: Array<{ id: ResultViewMode; labelKey: NoParamMessageKey }> = [
  { id: "auto", labelKey: "quickSearch.viewMode.auto" },
  { id: "list", labelKey: "quickSearch.viewMode.list" },
  { id: "grid", labelKey: "quickSearch.viewMode.grid" },
  { id: "gallery", labelKey: "quickSearch.viewMode.gallery" },
];

const SPLIT_MODES: Array<{ id: ResultSplitMode; labelKey: NoParamMessageKey }> = [
  { id: "combined", labelKey: "quickSearch.splitMode.combined" },
  { id: "agent", labelKey: "quickSearch.splitMode.agent" },
  { id: "local", labelKey: "quickSearch.splitMode.local" },
];

/** 隐藏超过该时长后再次唤出，自动清空回到干净待输入状态（仍保留记忆的开关档位）。 */
const STALE_RESET_MS = 60_000;
const DEFAULT_MAX_HEIGHT = 680;
const MIN_WINDOW_HEIGHT = 96;

/**
 * 全局快捷键唤出的独立搜索与快捷收入浮窗：
 * - 完整复用 `useSearchWorkspace`、`useOmniComposer`、`SearchHeroBar`、
 *   `EntityQuickStrip`、`AgentRecommendSection` 与 `SearchResultFeed`；
 * - 支持统一搜索、问 Agent、文本/网页/密码自动识别与加密收入、以及文件/文件夹拖放；
 * - 除用户显式点击「在主窗口打开」外，绝不唤起主应用窗口，写操作静默广播通知主窗口刷新；
 * - 按 `ESC`（保护输入法合成态、密码确认框与筛选弹层）或失焦关闭时立即清空密码明文。
 */
export function QuickSearchApp({ bridge }: QuickSearchAppProps) {
  const { t, tPlural } = useI18n();
  const [categories, setCategories] = useState<CategorySummary[]>([]);
  const [maxHeight, setMaxHeight] = useState<number>(DEFAULT_MAX_HEIGHT);
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [closePopoverSignal, setClosePopoverSignal] = useState(0);
  const [picking, setPicking] = useState(false);
  const [pickerError, setPickerError] = useState<string | null>(null);

  // 浮窗内条目详情预览状态（严格不打开主窗口；隐藏时强制清空以销毁任何已解密明文）
  const [detailItemId, setDetailItemId] = useState<string | null>(null);
  const [detailItem, setDetailItem] = useState<LibraryItem | null>(null);
  const [detailState, setDetailState] = useState<DetailState>("idle");
  const [detailError, setDetailError] = useState<string | null>(null);
  const detailRequestRef = useRef(0);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLTextAreaElement | null>(null);
  const resultsRef = useRef<HTMLDivElement | null>(null);
  const lastHiddenAtRef = useRef<number | null>(null);
  const lastSentHeightRef = useRef<number>(0);
  const captureToast = useCaptureToast();

  const loadCategories = useCallback(async () => {
    try {
      const list = await bridge.listCategories();
      setCategories(list);
    } catch {
      // 分类加载失败不阻断输入台。
    }
  }, [bridge]);

  useEffect(() => {
    void loadCategories();
  }, [loadCategories]);

  const clearDetail = useCallback(() => {
    detailRequestRef.current += 1;
    setDetailItemId(null);
    setDetailItem(null);
    setDetailState("idle");
    setDetailError(null);
  }, []);

  const openInlineItem = useCallback(
    (itemId: string) => {
      const reqId = ++detailRequestRef.current;
      setDetailItemId(itemId);
      setDetailState("loading");
      setDetailError(null);
      void bridge
        .getItem(itemId)
        .then((loaded) => {
          if (reqId !== detailRequestRef.current) {
            return;
          }
          if (!loaded) {
            setDetailItem(null);
            setDetailState("error");
            setDetailError(translate("quickSearch.detail.notFound"));
            return;
          }
          setDetailItem(loaded);
          setDetailState("ready");
        })
        .catch((err: unknown) => {
          if (reqId !== detailRequestRef.current) {
            return;
          }
          setDetailItem(null);
          setDetailState("error");
          setDetailError(
            describeError(err, translate("quickSearch.detail.loadError")),
          );
        });
    },
    [bridge],
  );

  const workspace = useSearchWorkspace(bridge, {
    onHistoryMutated: () => {
      notifyHistoryMutatedAcrossWindows();
    },
    onOpenItem: openInlineItem,
  });

  const itemReanalyze = useItemReanalyze(bridge, {
    onReanalyzed: () => {
      notifyLibraryMutatedAcrossWindows();
    },
  });

  const workspaceRef = useRef(workspace);
  workspaceRef.current = workspace;

  const scheduleOverlayRefresh = useCallback(() => {
    window.setTimeout(() => {
      void loadCategories();
      workspaceRef.current.refreshCurrentSearch();
      notifyLibraryMutatedAcrossWindows();
    }, 2500);
  }, [loadCategories]);

  const handleCaptureText = useCallback(
    async (input: CaptureTextInput) => {
      const result = await bridge.captureText(input);
      void loadCategories();
      workspaceRef.current.refreshCurrentSearch();
      notifyLibraryMutatedAcrossWindows();
      const hasChildWebpages = (result.item.linkedWebpages?.length ?? 0) > 0;
      if (
        result.jobId ||
        result.item.primaryType === "webpage" ||
        hasChildWebpages
      ) {
        scheduleOverlayRefresh();
      }
      return result;
    },
    [bridge, loadCategories, scheduleOverlayRefresh],
  );

  const handleCaptureSecret = useCallback(
    async (input: CaptureSecretInput) => {
      const result = await bridge.captureSecret(input);
      void loadCategories();
      workspaceRef.current.refreshCurrentSearch();
      notifyLibraryMutatedAcrossWindows();
      return result;
    },
    [bridge, loadCategories],
  );

  const fileDrop = useFileDrop(
    bridge,
    (items) => {
      if (items.length > 0) {
        void loadCategories();
        workspaceRef.current.refreshCurrentSearch();
        notifyLibraryMutatedAcrossWindows();
        scheduleOverlayRefresh();
      }
    },
    { onNotify: captureToast.showToast },
  );

  const handlePickFiles = useCallback(async () => {
    if (picking) {
      return;
    }
    setPicking(true);
    setPickerError(null);
    try {
      const paths = await bridge.pickFiles();
      await fileDrop.capturePaths(paths);
    } catch (pickerFailure) {
      const message = describeError(
        pickerFailure,
        translate("shell.picker.filesError"),
      );
      setPickerError(message);
      captureToast.showToast(buildCaptureErrorNotice(message));
    } finally {
      setPicking(false);
    }
  }, [bridge, captureToast, fileDrop, picking]);

  const handlePickFolder = useCallback(async () => {
    if (picking) {
      return;
    }
    setPicking(true);
    setPickerError(null);
    try {
      const path = await bridge.pickFolder();
      if (path) {
        await fileDrop.capturePaths([path]);
      }
    } catch (pickerFailure) {
      const message = describeError(
        pickerFailure,
        translate("shell.picker.folderError"),
      );
      setPickerError(message);
      captureToast.showToast(buildCaptureErrorNotice(message));
    } finally {
      setPicking(false);
    }
  }, [bridge, captureToast, fileDrop, picking]);

  const savedHint =
    bridge.info.runtime === "mock"
      ? t("shell.savedHint.mock")
      : t("common.saved");

  const omni = useOmniComposer({
    bridge,
    workspace,
    onCaptureText: handleCaptureText,
    onCaptureSecret: handleCaptureSecret,
    savedHint,
    onCaptureNotify: captureToast.showToast,
    onDraftUserEdited: () => {
      if (detailItemId !== null) {
        clearDetail();
      }
    },
  });

  const omniRef = useRef(omni);
  omniRef.current = omni;

  const focusSearchInput = useCallback((selectAll: boolean) => {
    window.setTimeout(() => {
      const input = searchInputRef.current;
      if (!input) return;
      input.focus();
      if (selectAll && input.value) {
        input.select();
      }
    }, 0);
  }, []);

  // 输入框按 Tab：把焦点移入当前游标结果（无游标取第一条）；详情视图或无结果时返回 false。
  const focusResults = useCallback(
    () => focusResultNavigation(resultsRef.current),
    [],
  );

  // 鼠标后退键 / 退格键：关掉内联详情回到结果列表，并把焦点还给刚才选中的那张卡片。
  const returnToCardList = useCallback(() => {
    const returnId = detailItemId;
    clearDetail();
    if (returnId) {
      workspace.setActiveHitId(returnId);
    }
    window.setTimeout(() => {
      const root = resultsRef.current;
      if (returnId && focusHitCard(returnId, root)) {
        return;
      }
      // 这张卡不在当前结果里（从 Agent 推荐进入）：退回结果区游标卡，再退回搜索框。
      if (!focusResultNavigation(root)) {
        focusSearchInput(false);
      }
    }, 0);
  }, [clearDetail, detailItemId, focusSearchInput, workspace.setActiveHitId]);

  useDetailBackNavigation(
    detailItemId !== null && !popoverOpen,
    returnToCardList,
  );

  const handleHiddenCleanup = useCallback(() => {
    lastHiddenAtRef.current = Date.now();
    // 硬安全不变量：隐藏瞬间清空详情解密明文与未提交密码输入/确认态。
    clearDetail();
    omniRef.current.purgeSensitiveState();
    captureToast.dismissToast();
    setClosePopoverSignal((n) => n + 1);
  }, [captureToast.dismissToast, clearDetail]);

  const closeOverlay = useCallback(() => {
    handleHiddenCleanup();
    void bridge.hideQuickSearch().catch(() => undefined);
  }, [bridge, handleHiddenCleanup]);

  // 初始挂载聚焦输入框（便于浏览器预览与单测直接输入）
  useEffect(() => {
    focusSearchInput(false);
  }, [focusSearchInput]);

  // 监听 Tauri 后端显隐事件（`quick-search:shown` / `quick-search:hidden`）
  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      return;
    }
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    void import("@tauri-apps/api/event")
      .then(async ({ listen }) => {
        if (disposed) return;
        const stopShown = await listen<QuickSearchShownPayload>(
          "quick-search:shown",
          (event) => {
            if (disposed) return;
            const nextMax = event.payload?.maxHeight;
            if (typeof nextMax === "number" && Number.isFinite(nextMax) && nextMax >= 240) {
              setMaxHeight(Math.round(nextMax));
            }
            const hiddenAt = lastHiddenAtRef.current;
            const shouldReset =
              hiddenAt !== null && Date.now() - hiddenAt > STALE_RESET_MS;
            if (shouldReset) {
              workspaceRef.current.resetToHome();
              clearDetail();
            }
            void loadCategories();
            const hasExistingQuery = Boolean(omniRef.current.draft.trim());
            focusSearchInput(!shouldReset && hasExistingQuery);
          },
        );
        if (disposed) {
          stopShown();
          return;
        }
        unlisteners.push(stopShown);

        const stopHidden = await listen("quick-search:hidden", () => {
          if (disposed) return;
          handleHiddenCleanup();
        });
        if (disposed) {
          stopHidden();
          return;
        }
        unlisteners.push(stopHidden);
      })
      .catch(() => {
        // 非 Tauri 环境或事件模块不可用时静默忽略。
      });

    return () => {
      disposed = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [
    bridge.info.runtime,
    clearDetail,
    focusSearchInput,
    handleHiddenCleanup,
    loadCategories,
  ]);

  // 层级 ESC 处理（输入法保护 -> 筛选弹层/密码确认框/灯箱 -> 内联详情回退 -> 隐藏浮窗）
  useEffect(() => {
    const triggerEscape = () => {
      if (popoverOpen) {
        setClosePopoverSignal((n) => n + 1);
        return;
      }
      if (detailItemId !== null) {
        clearDetail();
        focusSearchInput(false);
        return;
      }
      closeOverlay();
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) {
        return;
      }
      if (event.key !== "Escape") {
        return;
      }
      if (event.defaultPrevented && popoverOpen) {
        // 筛选弹层或密码确认框已在捕获阶段处理了这次 ESC。
        return;
      }
      event.preventDefault();
      triggerEscape();
    };

    const handleSandboxEscape = () => {
      triggerEscape();
    };

    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("iw:sandbox-escape", handleSandboxEscape);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("iw:sandbox-escape", handleSandboxEscape);
    };
  }, [clearDetail, closeOverlay, detailItemId, focusSearchInput, popoverOpen]);

  // 动态测量浮窗内容高度并上报 Rust 端（锁定顶部锚点，避免透明空白区拦截桌面点击）
  const reportWindowHeight = useCallback(() => {
    const el = stageRef.current;
    if (!el) return;
    const measured = Math.ceil(el.getBoundingClientRect().height);
    const clamped = Math.max(MIN_WINDOW_HEIGHT, Math.min(maxHeight, measured));
    if (Math.abs(clamped - lastSentHeightRef.current) < 2) {
      return;
    }
    lastSentHeightRef.current = clamped;
    void bridge.resizeQuickSearch(clamped).catch(() => undefined);
  }, [bridge, maxHeight]);

  useEffect(() => {
    let rafId = 0;
    const schedule = () => {
      if (rafId) {
        window.cancelAnimationFrame(rafId);
      }
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        reportWindowHeight();
      });
    };

    schedule();
    const target = stageRef.current;
    if (!target || typeof ResizeObserver === "undefined") {
      return () => {
        if (rafId) window.cancelAnimationFrame(rafId);
      };
    }

    const observer = new ResizeObserver(schedule);
    observer.observe(target);
    return () => {
      observer.disconnect();
      if (rafId) window.cancelAnimationFrame(rafId);
    };
  }, [
    reportWindowHeight,
    workspace.stage,
    workspace.hits.length,
    workspace.agent.messages.length,
    detailItemId,
    popoverOpen,
    omni.effectiveIntent.kind,
    omni.draft,
    omni.titleOpen,
    omni.captureFeedback,
    omni.captureError,
    captureToast.toast?.id,
    fileDrop.active,
    fileDrop.message,
    fileDrop.error,
  ]);

  // 记录本次点击的搜索历史（主窗口/浮窗共用语义）：只写历史，不打开详情。
  const recordHitHistory = useCallback(
    (hit: HybridSearchHit) => {
      const activeQuery = workspace.query.trim();
      if (!activeQuery) {
        return;
      }
      void bridge
        .recordSearchHistory({
          query: activeQuery,
          searchMode: workspace.searchMode,
          filters: {
            ...(workspace.categoryFilter
              ? { category: workspace.categoryFilter }
              : {}),
            ...(workspace.tagFilters.length > 0
              ? { tags: [...workspace.tagFilters] }
              : {}),
            ...(workspace.formatFilter
              ? { format: workspace.formatFilter }
              : {}),
          },
          clickedItemId: hit.itemId,
          resultCount: workspace.totalHits,
        })
        .then(() => {
          notifyHistoryMutatedAcrossWindows();
        })
        .catch(() => {
          // 记录历史失败不阻断浮窗内预览条目。
        });
    },
    [bridge, workspace],
  );

  const handleSelectHit = useCallback(
    (hit: HybridSearchHit) => {
      recordHitHistory(hit);
      openInlineItem(hit.itemId);
    },
    [openInlineItem, recordHitHistory],
  );

  // 文件夹卡展开只记录历史，不打开浮窗内联预览（详情按钮仍走 handleSelectHit）。
  const handleFolderExpanded = useCallback(
    (hit: HybridSearchHit) => {
      recordHitHistory(hit);
    },
    [recordHitHistory],
  );

  const handleHandoffToMain = useCallback(
    (overrideItemId?: string) => {
      const handoff: QuickSearchHandoff = {
        ...(workspace.query.trim() ? { query: workspace.query.trim() } : {}),
        searchMode: workspace.searchMode,
        ...(workspace.hasActiveFilters
          ? {
              filters: {
                ...(workspace.categoryFilter
                  ? { category: workspace.categoryFilter }
                  : {}),
                ...(workspace.tagFilters.length > 0
                  ? { tags: [...workspace.tagFilters] }
                  : {}),
                ...(workspace.formatFilter
                  ? { format: workspace.formatFilter }
                  : {}),
              },
            }
          : {}),
        ...(workspace.stage === "agent" && workspace.agent.messages.length > 0
          ? { sessionId: workspace.agent.sessionId }
          : {}),
        ...(overrideItemId ?? detailItemId
          ? { itemId: overrideItemId ?? detailItemId ?? undefined }
          : {}),
      };
      handleHiddenCleanup();
      void bridge.handoffQuickSearchToMain(handoff).catch(() => undefined);
    },
    [bridge, detailItemId, handleHiddenCleanup, workspace],
  );

  const handleItemUpdated = useCallback(
    (updated: LibraryItem) => {
      setDetailItem(updated);
      workspace.refreshCurrentSearch();
      void loadCategories();
      notifyLibraryMutatedAcrossWindows();
    },
    [loadCategories, workspace],
  );

  const isIdle = workspace.stage === "idle";
  const isAgentStage = workspace.stage === "agent";
  const showDropdown = !isIdle || detailItemId !== null;
  const showAgentSection =
    isAgentStage &&
    (workspace.resultSplit === "combined" || workspace.resultSplit === "agent");
  const showLocalSection =
    !isAgentStage ||
    workspace.resultSplit === "combined" ||
    workspace.resultSplit === "local";

  const dropdownMaxHeight = Math.max(200, maxHeight - 118);

  return (
    <div
      ref={stageRef}
      className={`quick-search-stage${showDropdown ? " has-dropdown" : ""}`}
      style={{ "--qs-dropdown-max-h": `${dropdownMaxHeight}px` } as CSSProperties}
      data-testid="quick-search-stage"
    >
      <div
        className="quick-search-frame"
        role="region"
        aria-label={t("window.title.quick-search")}
      >
        <SearchHeroBar
          variant="compact"
          mode="quick"
          inputRef={searchInputRef}
          omni={omni}
          onSubmitAgent={() => {
            clearDetail();
            void workspace.submitToAgent();
          }}
          onFocusResults={focusResults}
          onOpenItem={openInlineItem}
          searchMode={workspace.searchMode}
          onSearchModeChange={workspace.setSearchMode}
          categories={categories}
          categoryFilter={workspace.categoryFilter}
          onCategoryFilterChange={workspace.setCategoryFilter}
          tagFilters={workspace.tagFilters}
          onToggleTagFilter={workspace.toggleTagFilter}
          formatFilter={workspace.formatFilter}
          onFormatFilterChange={workspace.setFormatFilter}
          onClearFilters={workspace.clearFilters}
          hasActiveFilters={workspace.hasActiveFilters}
          onPopoverOpenChange={setPopoverOpen}
          closePopoverSignal={closePopoverSignal}
          isMock={bridge.info.runtime === "mock"}
          picking={picking}
          pickerError={pickerError}
          fileDropMessage={fileDrop.message}
          fileDropError={fileDrop.error}
          onPickFiles={() => void handlePickFiles()}
          onPickFolder={() => void handlePickFolder()}
          suppressCaptureStatus
          agentPending={workspace.agent.pending}
        />

        <CaptureToast
          toast={captureToast.toast}
          variant="inline"
          onDismiss={captureToast.dismissToast}
          onOpenItem={openInlineItem}
        />

        {fileDrop.active ? (
          <div className="quick-search-drop-banner" role="status" aria-live="polite">
            <strong>{t("shell.dropOverlay.title")}</strong>
            <span>{t("quickSearch.dropOverlay.hint")}</span>
          </div>
        ) : null}

        {showDropdown ? (
          <section
            className="quick-search-dropdown"
            aria-label={
              detailItemId !== null
                ? t("quickSearch.dropdown.detailLabel")
                : t("quickSearch.dropdown.resultsLabel")
            }
            data-testid="quick-search-dropdown"
          >
            {detailItemId !== null ? (
              <div className="quick-search-detail-view" data-testid="quick-search-detail">
                <header className="quick-search-detail-bar">
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    onClick={() => {
                      clearDetail();
                      focusSearchInput(false);
                    }}
                  >
                    {t("quickSearch.detail.back")}
                  </button>
                  <strong className="quick-search-detail-title">
                    {detailItem?.title ?? t("quickSearch.detail.fallbackTitle")}
                  </strong>
                  <div className="quick-search-detail-actions">
                    {detailItem ? (
                      <ReanalyzeButton
                        itemTitle={detailItem.title}
                        entry={itemReanalyze.getEntry(detailItem.id)}
                        variant="pill"
                        className="ghost-button compact-btn drawer-reanalyze-btn"
                        onClick={() => void itemReanalyze.reanalyze(detailItem.id)}
                      />
                    ) : null}
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      onClick={() => handleHandoffToMain(detailItemId)}
                    >
                      {t("quickSearch.openInMain")}
                    </button>
                  </div>
                </header>
                {detailItem ? (
                  <ReanalyzeFeedback
                    entry={itemReanalyze.getEntry(detailItem.id)}
                    className="item-drawer-error"
                  />
                ) : null}

                <div className="quick-search-scroll-body quick-search-detail-body">
                  {detailItem ? (
                    <FormatContentViewer
                      item={detailItem}
                      runtime={bridge.info.runtime}
                      bridge={bridge}
                      onOpenItem={openInlineItem}
                      onItemUpdated={handleItemUpdated}
                      onJobsMutated={() => {
                        workspace.refreshCurrentSearch();
                        notifyLibraryMutatedAcrossWindows();
                      }}
                    />
                  ) : null}
                  <ItemDetailPanel
                    bridge={bridge}
                    runtime={bridge.info.runtime}
                    item={detailItem}
                    state={detailState}
                    error={detailError}
                    onRetry={() => {
                      if (detailItemId) {
                        openInlineItem(detailItemId);
                      }
                    }}
                    onOpenItem={openInlineItem}
                    onOpenUrl={(itemId) => void bridge.openItemUrl({ itemId })}
                    onItemUpdated={handleItemUpdated}
                  />
                </div>
              </div>
            ) : (
              <>
                {workspace.entityHits.length > 0 ? (
                  <div className="quick-search-entity-bar">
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
                  </div>
                ) : null}

                <div className="quick-search-toolbar">
                  <div className="search-toolbar-left">
                    {isAgentStage ? (
                      <div
                        className="search-split-tabs"
                        role="tablist"
                        aria-label={t("quickSearch.splitMode.label")}
                      >
                        {SPLIT_MODES.map((tab) => (
                          <button
                            key={tab.id}
                            type="button"
                            role="tab"
                            aria-selected={workspace.resultSplit === tab.id}
                            className={`search-split-tab${
                              workspace.resultSplit === tab.id ? " is-active" : ""
                            }`}
                            onClick={() => workspace.setResultSplit(tab.id)}
                          >
                            {t(tab.labelKey)}
                          </button>
                        ))}
                      </div>
                    ) : (
                      <span className="search-hit-summary" aria-live="polite">
                        {workspace.liveLoading
                          ? t("quickSearch.summary.loading")
                          : tPlural("quickSearch.summary.hits", workspace.totalHits)}
                      </span>
                    )}
                  </div>

                  <div className="quick-search-toolbar-right">
                    {showLocalSection ? (
                      <div
                        className="view-mode-switcher"
                        role="group"
                        aria-label={t("quickSearch.viewMode.label")}
                      >
                        {VIEW_MODES.map((mode) => (
                          <button
                            key={mode.id}
                            type="button"
                            className={`view-mode-btn${
                              workspace.viewMode === mode.id ? " is-active" : ""
                            }`}
                            aria-pressed={workspace.viewMode === mode.id}
                            onClick={() => workspace.setViewMode(mode.id)}
                          >
                            {t(mode.labelKey)}
                          </button>
                        ))}
                      </div>
                    ) : null}
                    <button
                      type="button"
                      className="ghost-button compact-btn quick-search-handoff-btn"
                      title={t("quickSearch.openInMainTitle")}
                      onClick={() => handleHandoffToMain()}
                    >
                      {t("quickSearch.openInMain")}
                    </button>
                  </div>
                </div>

                <div className="quick-search-scroll-body">
                  {!isAgentStage && workspace.query.trim() ? (
                    <div className="agent-cta-banner quick-search-agent-cta">
                      <div className="agent-cta-copy">
                        <span className="agent-sparkle" aria-hidden="true">
                          ✦
                        </span>
                        <span>
                          {t("quickSearch.agentCta.prefix")}{" "}
                          <strong>Enter</strong>{" "}
                          {tPlural(
                            "quickSearch.agentCta.suffix",
                            workspace.totalHits,
                          )}
                        </span>
                      </div>
                      <button
                        type="button"
                        className="primary-button compact-btn"
                        onClick={() => void workspace.submitToAgent()}
                      >
                        {t("quickSearch.agentCta.button")}
                      </button>
                    </div>
                  ) : null}

                  {showAgentSection ? (
                    <AgentRecommendSection
                      agent={workspace.agent}
                      runtime={bridge.info.runtime}
                      surface="quick-search"
                      restoringHistory={workspace.restoringHistory}
                      restoreError={workspace.restoreError}
                      onOpenItem={openInlineItem}
                      onOpenUrl={(itemId) => void bridge.openItemUrl({ itemId })}
                      onReanalyze={itemReanalyze.reanalyze}
                      reanalyzeStates={itemReanalyze.entries}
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
                      aria-label={t("quickSearch.localResults.label")}
                    >
                      {isAgentStage ? (
                        <header className="local-results-heading">
                          <h3>
                            {tPlural(
                              "quickSearch.localResults.heading",
                              workspace.totalHits,
                            )}
                          </h3>
                          <span>{t("quickSearch.localResults.subtitle")}</span>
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
                        selectedItemId={detailItemId}
                        containerRef={resultsRef}
                        activeHitId={workspace.activeHitId}
                        onActiveHitChange={workspace.setActiveHitId}
                        onFocusInput={() => focusSearchInput(false)}
                        onSelectHit={handleSelectHit}
                        onOpenDetails={handleSelectHit}
                        onOpenLinkedItem={openInlineItem}
                        onFolderExpanded={handleFolderExpanded}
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
                        onReanalyze={itemReanalyze.reanalyze}
                        reanalyzeStates={itemReanalyze.entries}
                      />
                    </section>
                  ) : null}
                </div>

                <footer className="quick-search-footer">
                  <span>
                    <kbd>Enter</kbd> {t("quickSearch.footer.askAgent")}
                  </span>
                  <span>
                    <kbd>{submitShortcutLabel()}</kbd>{" "}
                    {t("quickSearch.footer.save")}
                  </span>
                  <span>
                    <kbd>Esc</kbd> {t("quickSearch.footer.close")}
                  </span>
                  {bridge.info.runtime === "mock" ? (
                    <span className="quick-search-mock-tag">
                      {t("quickSearch.footer.mockTag")}
                    </span>
                  ) : null}
                </footer>
              </>
            )}
          </section>
        ) : null}
      </div>
    </div>
  );
}
