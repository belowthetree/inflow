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
 * 焦点在结果区内时 ↑/↓ 循环切换游标、Home/End 跳首末条，Enter/Space 走按钮原生行为打开条目。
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
  onFilterCategory,
  onFilterTag,
  onClearFilters,
  hasActiveFilters = false,
  onReanalyze,
  reanalyzeStates,
  bridge,
  onOpenDetails,
  onFolderExpanded,
  containerRef,
  activeHitId = null,
  onActiveHitChange,
  onFocusInput,
}: SearchResultFeedProps) {
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const lastFocusedHitIdRef = useRef<string | null>(null);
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

  // 键盘导航序列按 DOM 顺序：媒体带瓦片（左→右）在前，结果卡在后。
  const navIds = [...mediaStripHits, ...feedHits].map((hit) => hit.itemId);
  const navKey = navIds.join("\u0000");
  const activeNavId =
    activeHitId && navIds.includes(activeHitId) ? activeHitId : (navIds[0] ?? null);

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

  // 文件夹主按钮：同一张卡再次点击/Enter 收起；展开时只回调 onFolderExpanded，绝不调用 onSelectHit。
  const handleToggleFolder = useCallback(
    (hit: HybridSearchHit) => {
      const isOpen =
        expandedFolder?.itemId === hit.itemId &&
        expandedFolder?.query === query;
      if (isOpen) {
        setExpandedFolder(null);
        return;
      }
      setExpandedFolder({ itemId: hit.itemId, query });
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
    }
  }, [bridge, expandedFolder, hits, query]);

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey) {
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
    if (navIds.length === 0) {
      return;
    }
    event.preventDefault();
    const currentIndex = activeHitId ? navIds.indexOf(activeHitId) : -1;
    let nextIndex: number;
    if (key === "Home") {
      nextIndex = 0;
    } else if (key === "End") {
      nextIndex = navIds.length - 1;
    } else {
      // 循环：末条按 ↓ 回首条，首条按 ↑ 去末条；无游标时 ↓ 取首条、↑ 取末条。
      const delta = key === "ArrowDown" ? 1 : -1;
      const base = currentIndex < 0 ? (delta > 0 ? -1 : 0) : currentIndex;
      nextIndex = (base + delta + navIds.length) % navIds.length;
    }
    const nextId = navIds[nextIndex];
    onActiveHitChange?.(nextId);
    focusNavTarget(event.currentTarget, nextId);
  };

  const handleFocusCapture = (event: FocusEvent<HTMLDivElement>) => {
    const target = event.target;
    const nav =
      target instanceof HTMLElement ? target.closest("[data-hit-nav]") : null;
    lastFocusedHitIdRef.current =
      nav instanceof HTMLElement ? (nav.dataset.hitNav ?? null) : null;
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
    // navKey 概括导航序列内容：序列不变时不重复执行。
  }, [navKey, viewMode]);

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
        <h3>本地索引暂未直接命中「{query}」</h3>
        <p>
          可以调整筛选条件，或直接按 Enter 让 Agent 结合上下文语义与关联叙事帮你拓展查找。
        </p>
        <div className="search-empty-actions">
          {query.trim() ? (
            <button
              type="button"
              className="primary-button"
              onClick={onAskAgent}
            >
              ✦ 交给 Agent 深度推荐
            </button>
          ) : null}
          {hasActiveFilters && onClearFilters ? (
            <button
              type="button"
              className="ghost-button"
              onClick={onClearFilters}
            >
              清空筛选条件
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
          向量检索通道已降级{degradedReason ? `（${degradedReason}）` : ""}，当前展示本地全文检索结果。
        </p>
      ) : null}

      {error ? (
        <div className="search-inline-error">
          <ErrorNotice compact message={error} onRetry={onRetry} />
        </div>
      ) : null}

      {showAutoMediaStrip ? (
        <section className="auto-media-strip" aria-label="视觉媒体聚类">
          <div className="auto-media-strip-header">
            <strong>
              {hasModelVisuals ? "视觉预览" : "相关图片"}（{visualHits.length}）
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
                    className="auto-media-tile"
                    onClick={() => onSelectHit(hit)}
                    onFocus={() => onActiveHitChange?.(hit.itemId)}
                    tabIndex={hit.itemId === activeNavId ? 0 : -1}
                    data-hit-nav={hit.itemId}
                    aria-current={hit.itemId === activeNavId ? "true" : undefined}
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
                  onFocusTrigger={() => onActiveHitChange?.(hit.itemId)}
                  expanded={isExpanded}
                  folderExpandable={bridge !== undefined}
                  childrenRegionId={folderChildrenRegionId(hit.itemId)}
                  onToggleExpand={bridge ? handleToggleFolder : undefined}
                  onOpenDetails={onOpenDetails ?? onSelectHit}
                  onSelect={onSelectHit}
                  onFilterCategory={onFilterCategory}
                  onFilterTag={onFilterTag}
                  onReanalyze={reanalyze.trigger}
                  reanalyzeEntry={reanalyze.getEntry(hit.itemId)}
                />
                {isExpanded && bridge ? (
                  <FolderHitChildren
                    bridge={bridge}
                    hit={hit}
                    query={query}
                    regionId={folderChildrenRegionId(hit.itemId)}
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
