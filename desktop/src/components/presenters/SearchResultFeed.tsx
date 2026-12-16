import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { FocusEvent, KeyboardEvent, RefObject } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type { BridgeRuntime, HybridSearchHit } from "../../bridge/types";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../../hooks/useItemReanalyze";
import type { ResultViewMode } from "../../hooks/useSearchWorkspace";
import { useI18n } from "../../i18n";
import {
  buildAssetPreviewUrl,
  buildSnapshotPreviewUrl,
} from "../../lib/assetUrl";
import { ErrorNotice } from "../ErrorNotice";
import { ReanalyzeButton, ReanalyzeFeedback } from "../ReanalyzeButton";
import { FolderHitChildren, folderChildrenRegionId } from "./FolderHitChildren";
import { HitPresenterCard, resolvePresenterKind } from "./formatRegistry";

export interface SearchResultFeedProps {
  hits: HybridSearchHit[];
  runtime: BridgeRuntime;
  viewMode: ResultViewMode;
  loading: boolean;
  error: string | null;
  degraded: boolean;
  degradedReason: string | null;
  query: string;
  selectedItemId: string | null;
  onSelectHit: (hit: HybridSearchHit) => void;
  onRetry: () => void;
  onAskAgent: () => void;
  /** 本地检索无结果时提供一键把当前查询收入信息库的兜底入口。 */
  onQuickCaptureQuery?: () => void;
  onFilterCategory: (category: string) => void;
  onFilterTag: (tag: string) => void;
  onClearFilters?: () => void;
  hasActiveFilters?: boolean;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
  /**
   * 桌面桥接：提供时文件夹结果卡的主按钮改为展开/收起匹配子项（在卡片下方向下展开），
   * 不再直接打开条目详情。省略时文件夹卡退化为普通卡。
   */
  bridge?: DesktopBridge;
  /** 所有结果卡「查看详情」按钮的回调；省略时回退到 `onSelectHit`。 */
  onOpenDetails?: (hit: HybridSearchHit) => void;
  /** 点击父卡内自动提取的子网页链接条目时回调。 */
  onOpenLinkedItem?: (itemId: string) => void;
  /** 文件夹卡展开匹配子项时回调（只应在展开时调用）；收起时不会调用。 */
  onFolderExpanded?: (hit: HybridSearchHit) => void;
  // 键盘导航（Tab 进入结果区、↑/↓ 切换游标）；全部可省略，省略时退化为原生焦点顺序。
  /** 结果区根容器 ref：外层据此把焦点移入当前游标结果。 */
  containerRef?: RefObject<HTMLDivElement | null>;
  /** 键盘游标；不在导航序列里时按「无游标」处理。 */
  activeHitId?: string | null;
  onActiveHitChange?: (itemId: string) => void;
  /** 结果区因刷新被清空、游标无处可落时，焦点回退到搜索框。 */
  onFocusInput?: () => void;
}

/**
 * 把焦点移入搜索结果区：优先当前键盘游标（roving tabindex 为 0 的导航按钮），否则第一条。
 * 返回是否成功移入焦点；无结果区或无结果时为 `false`，调用方据此保持原生 Tab 顺序。
 */
export function focusResultNavigation(root: HTMLElement | null): boolean {
  if (!root) {
    return false;
  }
  const nodes = Array.from(root.querySelectorAll<HTMLElement>("[data-hit-nav]"));
  const target = nodes.find((node) => node.tabIndex === 0) ?? nodes[0];
  if (!target) {
    return false;
  }
  target.focus();
  // jsdom 未实现 scrollIntoView，用可选调用兼容测试环境。
  target.scrollIntoView?.({ block: "nearest" });
  return true;
}

/**
 * 把焦点移到指定条目的结果卡主按钮（详情返回列表时用）；当前视图里没有这张卡时返回 false。
 */
export function focusHitCard(
  itemId: string,
  root: ParentNode | null = document,
): boolean {
  if (!root) {
    return false;
  }
  const target = Array.from(
    root.querySelectorAll<HTMLElement>("[data-hit-nav]"),
  ).find((node) => node.dataset.hitNav === itemId);
  if (!target) {
    return false;
  }
  target.focus();
  // jsdom 未实现 scrollIntoView，用可选调用兼容测试环境。
  target.scrollIntoView?.({ block: "nearest" });
  return true;
}

/**
 * 结果卡最终会走哪种呈现器（用于判断文件夹展开是否适用）。
 * `hasSecret` 优先级最高，与 `HitPresenterCard` 内保持一致。
 */
function isFolderHit(hit: HybridSearchHit): boolean {
  return (
    resolvePresenterKind({
      hasSecret: hit.hasSecret,
      format: hit.format,
      primaryType: hit.primaryType,
      sourceKind: hit.sourceKind,
      previewKind: hit.assetPreview?.previewKind,
    }) === "folder"
  );
}

/**
 * 多视图本地检索结果流：
 * - `auto`（智能混排）：若命中 ≥ 2 张视觉图片，自动聚类出顶部横向媒体带，下方按格式差异化卡片流展示；
 * - `list`（列表）：Google 风格高信息密度单列结果；
 * - `grid`（卡片网格）：双/三列响应式格式卡片；
 * - `gallery`（画廊）：视觉缩略图/封面墙。
 *
 * 键盘导航：导航序列按 DOM 顺序（媒体带瓦片在前、结果卡在后），采用 roving tabindex，
 * 焦点在结果区内时 ↑/↓ 切换游标且到首末条停住（不循环）、Home/End 跳首末条，
 * Enter/Space 走按钮原生行为打开条目；游标卡常驻选中态（`is-active`）。
 * 文件夹卡展开后焦点落到第一个匹配子项，↑/↓ 在子项间移动，首项按 ↑ 回到卡片主按钮，
 * 在已展开的文件夹卡片上按 ↓ 重新进入第一个子项。
 */
export function SearchResultFeed({
  hits,
  runtime,
  viewMode,
  loading,
  error,
  degraded,
  degradedReason,
  query,
  selectedItemId,
  onSelectHit,
  onRetry,
  onAskAgent,
  onQuickCaptureQuery,
  onFilterCategory,
  onFilterTag,
  onClearFilters,
  hasActiveFilters = false,
  onReanalyze,
  reanalyzeStates,
  bridge,
  onOpenDetails,
  onOpenLinkedItem,
  onFolderExpanded,
  containerRef,
  activeHitId = null,
  onActiveHitChange,
  onFocusInput,
}: SearchResultFeedProps) {
  const { t } = useI18n();
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const lastFocusedHitIdRef = useRef<string | null>(null);
  // 右键快捷操作：同一时刻只开一张卡的面板（结果流统一持有；换卡、点击外部或结果刷新即关闭）。
  const [quickActionsHitId, setQuickActionsHitId] = useState<string | null>(null);
  // 刚展开的文件夹：子项加载结束后把焦点移入第一个子项（只消费一次）。
  const pendingChildFocusRef = useRef<string | null>(null);
  // 单展开：记录展开的文件夹与当时的查询词；查询词一变即视为收起，避免把旧查询的子项
  // 渲染到新查询下（FolderHitChildren 自身也用请求序号丢弃迟到响应）。
  const [expandedFolder, setExpandedFolder] = useState<{
    itemId: string;
    query: string;
  } | null>(null);
  const expandedFolderId =
    expandedFolder !== null && expandedFolder.query === query
      ? expandedFolder.itemId
      : null;

  const setRootRef = useCallback(
    (node: HTMLDivElement | null) => {
      rootRef.current = node;
      if (containerRef) {
        containerRef.current = node;
      }
    },
    [containerRef],
  );

  const visualHits = hits.filter((hit) => {
    const kind = resolvePresenterKind({
      hasSecret: hit.hasSecret,
      format: hit.format,
      primaryType: hit.primaryType,
      sourceKind: hit.sourceKind,
      previewKind: hit.assetPreview?.previewKind,
    });
    if (kind === "image" && Boolean(hit.assetPreview?.assetId)) {
      return true;
    }
    return kind === "model3d" && Boolean(hit.snapshotPreview?.snapshotId);
  });
  const hasModelVisuals = visualHits.some((hit) =>
    Boolean(hit.snapshotPreview?.snapshotId),
  );

  // 智能混排模式下，2 张及以上图片或 3D 快照自动聚为视觉横向带
  const showAutoMediaStrip = viewMode === "auto" && visualHits.length >= 2;
  const mediaStripHits = showAutoMediaStrip ? visualHits.slice(0, 8) : [];
  const mediaStripIds = new Set(mediaStripHits.map((hit) => hit.itemId));
  const feedHits = showAutoMediaStrip
    ? hits.filter((hit) => !mediaStripIds.has(hit.itemId))
    : hits;
  const effectiveVariant: "list" | "grid" | "gallery" =
    viewMode === "auto" ? "list" : viewMode;
  // 面板只对结果卡开放；命中刷新后已不在结果里的面板视为关闭。
  const quickActionsOpenId =
    quickActionsHitId !== null &&
    feedHits.some((hit) => hit.itemId === quickActionsHitId)
      ? quickActionsHitId
      : null;

  // 键盘导航序列按 DOM 顺序：媒体带瓦片（左→右）在前，结果卡在后。
  const navIds = [...mediaStripHits, ...feedHits].map((hit) => hit.itemId);
  const navKey = navIds.join("\u0000");
  // 真实游标：只有用户进入结果区并选中过才有；没有游标时第一条只是 Tab 入口，不算选中。
  const cursorId =
    activeHitId && navIds.includes(activeHitId) ? activeHitId : null;
  const activeNavId = cursorId ?? navIds[0] ?? null;

  const focusNavTarget = useCallback(
    (root: HTMLElement, itemId: string | null) => {
      if (!itemId) {
        return false;
      }
      const target = Array.from(
        root.querySelectorAll<HTMLElement>("[data-hit-nav]"),
      ).find((node) => node.dataset.hitNav === itemId);
      if (!target) {
        return false;
      }
      target.focus();
      // jsdom 未实现 scrollIntoView，用可选调用兼容测试环境。
      target.scrollIntoView?.({ block: "nearest" });
      return true;
    },
    [],
  );

  // 关闭面板；焦点原本在面板里时把游标与焦点都交还这张卡的主按钮。
  const closeQuickActions = useCallback(
    (itemId: string, restoreFocus: boolean) => {
      setQuickActionsHitId((current) => (current === itemId ? null : current));
      const root = rootRef.current;
      if (!restoreFocus || !root) {
        return;
      }
      onActiveHitChange?.(itemId);
      focusNavTarget(root, itemId);
    },
    [focusNavTarget, onActiveHitChange],
  );

  // 面板打开期间：点击面板外部即关闭（卡片自身、另一张卡或面板外任何位置）。
  useEffect(() => {
    if (quickActionsOpenId === null) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      const target = event.target;
      if (
        target instanceof HTMLElement &&
        target.closest("[data-hit-quick-actions]") !== null
      ) {
        return;
      }
      const focusInsidePanel =
        document.activeElement instanceof HTMLElement &&
        document.activeElement.closest("[data-hit-quick-actions]") !== null;
      closeQuickActions(quickActionsOpenId, focusInsidePanel);
    };
    document.addEventListener("mousedown", handlePointerDown, true);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown, true);
    };
  }, [closeQuickActions, quickActionsOpenId]);

  // 子项加载结束后把焦点移入第一个子项：只在刚展开、且焦点仍停在卡片主按钮上时才落焦。
  const handleChildrenSettled = useCallback((region: HTMLElement | null) => {
    const pendingId = pendingChildFocusRef.current;
    if (pendingId === null) {
      return;
    }
    pendingChildFocusRef.current = null;
    const root = rootRef.current;
    const row =
      region?.querySelector<HTMLElement>("[data-folder-child]") ?? null;
    if (!root || !row) {
      // 空态/错误态没有子项可落焦：焦点留在卡片主按钮上。
      return;
    }
    const trigger = Array.from(
      root.querySelectorAll<HTMLElement>("[data-hit-nav]"),
    ).find((node) => node.dataset.hitNav === pendingId);
    // 加载期间用户已把焦点移到别处（搜索框、其他卡片）时不抢焦点。
    if (!trigger || document.activeElement !== trigger) {
      return;
    }
    row.focus();
    // jsdom 未实现 scrollIntoView，用可选调用兼容测试环境。
    row.scrollIntoView?.({ block: "nearest" });
  }, []);

  // 文件夹主按钮：同一张卡再次点击/Enter 收起；展开时只回调 onFolderExpanded，绝不调用 onSelectHit。
  const handleToggleFolder = useCallback(
    (hit: HybridSearchHit) => {
      const isOpen =
        expandedFolder?.itemId === hit.itemId &&
        expandedFolder?.query === query;
      if (isOpen) {
        setExpandedFolder(null);
        pendingChildFocusRef.current = null;
        return;
      }
      setExpandedFolder({ itemId: hit.itemId, query });
      // 展开后焦点移入子项：等子项加载结束（onSettled）再落焦。
      pendingChildFocusRef.current = hit.itemId;
      onFolderExpanded?.(hit);
    },
    [expandedFolder, onFolderExpanded, query],
  );

  // 文件夹从 hits 消失、查询词改变或桥接被移除时收起，避免留下指向过期数据的展开区。
  useEffect(() => {
    if (expandedFolder === null) {
      return;
    }
    const stillPresent =
      expandedFolder.query === query &&
      bridge !== undefined &&
      hits.some(
        (hit) => hit.itemId === expandedFolder.itemId && isFolderHit(hit),
      );
    if (!stillPresent) {
      setExpandedFolder(null);
      pendingChildFocusRef.current = null;
    }
  }, [bridge, expandedFolder, hits, query]);

  // 文件夹展开区内的方向键：↑/↓ 在子项间移动（不循环），首项按 ↑ 回到展开它的卡片主按钮；
  // 子项只承接焦点，不改变结果卡游标。
  const handleChildrenKeyDown = (
    event: KeyboardEvent<HTMLDivElement>,
    region: HTMLElement,
  ) => {
    const rows = Array.from(
      region.querySelectorAll<HTMLElement>("[data-folder-child]"),
    );
    if (rows.length === 0) {
      // 空态/错误态没有子项可聚焦：保持原生行为（例如「重试」按钮）。
      return;
    }
    const { key } = event;
    const target = event.target;
    const row =
      target instanceof HTMLElement
        ? target.closest("[data-folder-child]")
        : null;
    const currentIndex = row instanceof HTMLElement ? rows.indexOf(row) : -1;
    let next: HTMLElement | null = null;
    if (key === "ArrowDown") {
      next = currentIndex < 0 ? rows[0] : (rows[currentIndex + 1] ?? null);
    } else if (key === "ArrowUp") {
      if (currentIndex <= 0) {
        event.preventDefault();
        if (expandedFolderId !== null) {
          onActiveHitChange?.(expandedFolderId);
          focusNavTarget(event.currentTarget, expandedFolderId);
        }
        return;
      }
      next = rows[currentIndex - 1];
    } else if (key === "Home") {
      next = rows[0];
    } else {
      next = rows[rows.length - 1];
    }
    event.preventDefault();
    if (!next) {
      // 末项按 ↓ 停住：焦点不动。
      return;
    }
    next.focus();
    // jsdom 未实现 scrollIntoView，用可选调用兼容测试环境。
    next.scrollIntoView?.({ block: "nearest" });
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey) {
      return;
    }
    const target = event.target;
    // 焦点在右键快捷操作面板里：方向键归面板内部，不移动结果卡游标。
    if (
      target instanceof HTMLElement &&
      target.closest("[data-hit-quick-actions]") !== null
    ) {
      return;
    }
    const { key } = event;
    if (
      key !== "ArrowDown" &&
      key !== "ArrowUp" &&
      key !== "Home" &&
      key !== "End"
    ) {
      return;
    }
    const region =
      target instanceof HTMLElement
        ? target.closest("[data-folder-children]")
        : null;
    if (region instanceof HTMLElement) {
      // 焦点在文件夹展开区内：方向键归子项，不移动结果卡游标。
      handleChildrenKeyDown(event, region);
      return;
    }
    if (key === "ArrowDown" && expandedFolderId !== null) {
      const focusedNav =
        target instanceof HTMLElement
          ? target.closest<HTMLElement>("[data-hit-nav]")
          : null;
      const currentCardId = focusedNav?.dataset.hitNav ?? cursorId;
      if (currentCardId === expandedFolderId) {
        const expandedRegion = Array.from(
          event.currentTarget.querySelectorAll<HTMLElement>(
            "[data-folder-children]",
          ),
        ).find((node) => node.dataset.folderChildren === expandedFolderId);
        const firstChild =
          expandedRegion?.querySelector<HTMLElement>("[data-folder-child]") ??
          null;
        if (firstChild) {
          event.preventDefault();
          firstChild.focus();
          firstChild.scrollIntoView?.({ block: "nearest" });
          return;
        }
      }
    }
    if (navIds.length === 0) {
      return;
    }
    event.preventDefault();
    const currentIndex = cursorId !== null ? navIds.indexOf(cursorId) : -1;
    let nextIndex: number;
    if (key === "Home") {
      nextIndex = 0;
    } else if (key === "End") {
      nextIndex = navIds.length - 1;
    } else if (currentIndex < 0) {
      // 无游标：↓ 取首条、↑ 取末条。
      nextIndex = key === "ArrowDown" ? 0 : navIds.length - 1;
    } else {
      // 不循环：末条按 ↓ 停住、首条按 ↑ 停住。
      const delta = key === "ArrowDown" ? 1 : -1;
      nextIndex = Math.min(
        Math.max(currentIndex + delta, 0),
        navIds.length - 1,
      );
    }
    const nextId = navIds[nextIndex];
    if (nextId === cursorId) {
      // 边界停住：游标不动，也不重复聚焦。
      return;
    }
    onActiveHitChange?.(nextId);
    focusNavTarget(event.currentTarget, nextId);
  };

  const handleFocusCapture = (event: FocusEvent<HTMLDivElement>) => {
    const target = event.target;
    const nav =
      target instanceof HTMLElement ? target.closest("[data-hit-nav]") : null;
    if (nav instanceof HTMLElement) {
      lastFocusedHitIdRef.current = nav.dataset.hitNav ?? null;
      return;
    }
    // 焦点在右键快捷操作面板里：记下所属卡片，面板关闭时据此把焦点还给卡片主按钮。
    const quick =
      target instanceof HTMLElement
        ? target.closest("[data-hit-quick-actions]")
        : null;
    if (quick instanceof HTMLElement) {
      const card = quick.closest<HTMLElement>("[data-hit-card]");
      lastFocusedHitIdRef.current = card?.dataset.hitCard ?? null;
      return;
    }
    // 焦点在文件夹展开区内：记下所属卡片，展开区被卸载时据此恢复到卡片主按钮。
    const region =
      target instanceof HTMLElement
        ? target.closest("[data-folder-children]")
        : null;
    lastFocusedHitIdRef.current =
      region instanceof HTMLElement
        ? (region.dataset.folderChildren ?? null)
        : null;
  };

  // 结果刷新 / 视图切换让节点卸载、焦点落回 body 时，恢复到游标卡；无结果则回搜索框。
  useLayoutEffect(() => {
    const lastId = lastFocusedHitIdRef.current;
    if (lastId === null) {
      return;
    }
    const active = document.activeElement;
    if (active && active !== document.body) {
      // 焦点仍在结果区内，或用户已主动移到别处（搜索框、工具栏等），不抢。
      return;
    }
    const root = rootRef.current;
    const targetId = root && navIds.includes(lastId) ? lastId : activeNavId;
    if (!root || !focusNavTarget(root, targetId)) {
      onFocusInput?.();
    }
    // navKey 概括导航序列内容：序列不变时不重复执行；展开区卸载（expandedFolderId 变化）也重算一次。
  }, [navKey, viewMode, expandedFolderId]);

  if (error && hits.length === 0) {
    return (
      <div className="search-feed-state">
        <ErrorNotice message={error} onRetry={onRetry} />
      </div>
    );
  }

  if (loading && hits.length === 0) {
    return (
      <div className="search-feed-skeleton" role="status" aria-live="polite">
        <div className="skeleton-row" />
        <div className="skeleton-row" />
        <div className="skeleton-row short" />
      </div>
    );
  }

  if (hits.length === 0) {
    return (
      <div className="search-empty-card">
        <h3>{t("presenter.feed.emptyTitle", { query })}</h3>
        <p>{t("presenter.feed.emptyBody")}</p>
        <div className="search-empty-actions">
          {query.trim() ? (
            <button
              type="button"
              className="primary-button"
              onClick={onAskAgent}
            >
              {t("presenter.feed.askAgent")}
            </button>
          ) : null}
          {query.trim() && onQuickCaptureQuery ? (
            <button
              type="button"
              className="ghost-button"
              onClick={onQuickCaptureQuery}
            >
              {t("presenter.feed.quickCapture")}
            </button>
          ) : null}
          {hasActiveFilters && onClearFilters ? (
            <button
              type="button"
              className="ghost-button"
              onClick={onClearFilters}
            >
              {t("presenter.feed.clearFilters")}
            </button>
          ) : null}
        </div>
      </div>
    );
  }

  return (
    <div
      ref={setRootRef}
      className="search-result-feed"
      data-view-mode={viewMode}
      onKeyDown={handleKeyDown}
      onFocusCapture={handleFocusCapture}
    >
      {degraded ? (
        <p className="search-degraded-banner" role="status">
          {degradedReason
            ? t("presenter.feed.degradedWithReason", { reason: degradedReason })
            : t("presenter.feed.degraded")}
        </p>
      ) : null}

      {error ? (
        <div className="search-inline-error">
          <ErrorNotice compact message={error} onRetry={onRetry} />
        </div>
      ) : null}

      {showAutoMediaStrip ? (
        <section
          className="auto-media-strip"
          aria-label={t("presenter.feed.mediaStripAria")}
        >
          <div className="auto-media-strip-header">
            <strong>
              {hasModelVisuals
                ? t("presenter.feed.mediaStrip.visualPreviews", {
                    count: visualHits.length,
                  })
                : t("presenter.feed.mediaStrip.relatedImages", {
                    count: visualHits.length,
                  })}
            </strong>
          </div>
          <div className="auto-media-strip-row">
            {mediaStripHits.map((hit) => {
              const url = hit.snapshotPreview?.snapshotId
                ? buildSnapshotPreviewUrl(
                    runtime,
                    hit.itemId,
                    hit.snapshotPreview.snapshotId,
                    { thumb: true, label: hit.title },
                  )
                : buildAssetPreviewUrl(
                    runtime,
                    hit.itemId,
                    hit.assetPreview!.assetId,
                    { thumb: true, label: hit.title },
                  );
              const tileEntry = reanalyze.getEntry(hit.itemId);
              return (
                <div key={hit.itemId} className="auto-media-tile-wrap">
                  <button
                    type="button"
                    className={`auto-media-tile${hit.itemId === cursorId ? " is-active" : ""}`}
                    onClick={() => onSelectHit(hit)}
                    onFocus={() => onActiveHitChange?.(hit.itemId)}
                    tabIndex={hit.itemId === activeNavId ? 0 : -1}
                    data-hit-nav={hit.itemId}
                    aria-current={hit.itemId === cursorId ? "true" : undefined}
                    title={hit.title}
                  >
                    <img src={url} alt={hit.title} loading="lazy" />
                    <span>{hit.title}</span>
                  </button>
                  {reanalyze.trigger ? (
                    <ReanalyzeButton
                      itemTitle={hit.title}
                      entry={tileEntry}
                      variant="icon"
                      className="auto-media-reanalyze-btn"
                      onClick={() => reanalyze.trigger?.(hit.itemId)}
                    />
                  ) : null}
                  <ReanalyzeFeedback
                    entry={tileEntry}
                    showSuccess
                    className="auto-media-reanalyze-feedback"
                  />
                </div>
              );
            })}
          </div>
        </section>
      ) : null}

      {feedHits.length > 0 ? (
        <div className={`search-hits-layout is-${effectiveVariant}`}>
          {feedHits.map((hit) => {
            const isExpanded = hit.itemId === expandedFolderId;
            return (
              // 卡片与展开区包在同一个占位容器里：网格/画廊下展开区仍紧贴卡片下方，
              // 不会被打散成独立的网格单元，也不改变导航序列（data-hit-nav 只在主按钮上）。
              <div className="hit-card-wrap" key={hit.itemId}>
                <HitPresenterCard
                  hit={hit}
                  runtime={runtime}
                  variant={effectiveVariant}
                  selected={selectedItemId === hit.itemId}
                  active={hit.itemId === activeNavId}
                  cursor={hit.itemId === cursorId}
                  onFocusTrigger={() => onActiveHitChange?.(hit.itemId)}
                  expanded={isExpanded}
                  folderExpandable={bridge !== undefined}
                  childrenRegionId={folderChildrenRegionId(hit.itemId)}
                  onToggleExpand={bridge ? handleToggleFolder : undefined}
                  onOpenDetails={onOpenDetails ?? onSelectHit}
                  onOpenLinkedItem={onOpenLinkedItem}
                  onSelect={onSelectHit}
                  onFilterCategory={onFilterCategory}
                  onFilterTag={onFilterTag}
                  onReanalyze={reanalyze.trigger}
                  reanalyzeEntry={reanalyze.getEntry(hit.itemId)}
                  bridge={bridge}
                  quickActionsOpen={hit.itemId === quickActionsOpenId}
                  onQuickActionsOpenChange={(open) => {
                    if (open) {
                      onActiveHitChange?.(hit.itemId);
                      setQuickActionsHitId(hit.itemId);
                    } else {
                      closeQuickActions(hit.itemId, true);
                    }
                  }}
                />
                {isExpanded && bridge ? (
                  <FolderHitChildren
                    bridge={bridge}
                    hit={hit}
                    query={query}
                    regionId={folderChildrenRegionId(hit.itemId)}
                    onSettled={handleChildrenSettled}
                  />
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}
