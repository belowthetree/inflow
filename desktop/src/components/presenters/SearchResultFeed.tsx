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
}

/**
 * 多视图本地检索结果流：
 * - `auto`（智能混排）：若命中 ≥ 2 张视觉图片，自动聚类出顶部横向媒体带，下方按格式差异化卡片流展示；
 * - `list`（列表）：Google 风格高信息密度单列结果；
 * - `grid`（卡片网格）：双/三列响应式格式卡片；
 * - `gallery`（画廊）：视觉缩略图/封面墙。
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
}: SearchResultFeedProps) {
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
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
  const mediaStripIds = new Set(
    showAutoMediaStrip ? visualHits.slice(0, 8).map((hit) => hit.itemId) : [],
  );
  const feedHits = showAutoMediaStrip
    ? hits.filter((hit) => !mediaStripIds.has(hit.itemId))
    : hits;
  const effectiveVariant: "list" | "grid" | "gallery" =
    viewMode === "auto" ? "list" : viewMode;

  return (
    <div className="search-result-feed" data-view-mode={viewMode}>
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
            {visualHits.slice(0, 8).map((hit) => {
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
          {feedHits.map((hit) => (
            <HitPresenterCard
              key={hit.itemId}
              hit={hit}
              runtime={runtime}
              variant={effectiveVariant}
              selected={selectedItemId === hit.itemId}
              onSelect={onSelectHit}
              onFilterCategory={onFilterCategory}
              onFilterTag={onFilterTag}
              onReanalyze={reanalyze.trigger}
              reanalyzeEntry={reanalyze.getEntry(hit.itemId)}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}
