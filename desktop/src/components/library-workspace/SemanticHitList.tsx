import type { HybridSearchHit } from "../../bridge/types";
import { ITEM_TYPE_LABELS } from "../../bridge/types";
import { displayCategory, displayTag, useI18n } from "../../i18n";
import { formatShortDate } from "../../lib/format";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../../hooks/useItemReanalyze";
import type { ListState } from "../../hooks/useLibrary";
import { EmptyState } from "../EmptyState";
import { ErrorNotice } from "../ErrorNotice";
import { ReanalyzeButton, ReanalyzeFeedback } from "../ReanalyzeButton";

interface SemanticHitListProps {
  /** 混合 / 语义检索的 chunk 级命中（按相关度排序，同一个条目可能出现多段）。 */
  hits: HybridSearchHit[];
  selectedId: string | null;
  listState: ListState;
  listError: string | null;
  onSelect: (itemId: string) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
  onRetry: () => void;
  onClearSearch: () => void;
}

/**
 * 命中里的 `primaryType` 是字符串（核心按索引投影返回），未知值原样显示，
 * 不猜成某个已知类型。
 */
function hitTypeLabel(hit: HybridSearchHit): string {
  return (
    (ITEM_TYPE_LABELS as Record<string, string | undefined>)[
      hit.primaryType
    ] ?? hit.primaryType
  );
}

/**
 * 检索命中列表：复用条目卡片的视觉（`.item-list` / `.item-card*`），但展示的
 * 是命中证据——匹配片段（原样，不二次截断）、相关度分数，以及命中所属条目的
 * 类型、时间、分类与标签。
 *
 * 命中不提供删除：删除属于条目本身的操作，只在关键词列表的卡片上出现；
 * 这里的整卡点击只做选中，详情由页面按 `itemId` 读取。
 */
export function SemanticHitList({
  hits,
  selectedId,
  listState,
  listError,
  onSelect,
  onReanalyze,
  reanalyzeStates,
  onRetry,
  onClearSearch,
}: SemanticHitListProps) {
  const { t, locale } = useI18n();
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  if (listState === "error" && hits.length === 0) {
    return (
      <div className="list-state">
        <ErrorNotice
          message={listError ?? t("lib.hits.error")}
          onRetry={onRetry}
        />
      </div>
    );
  }

  if (listState === "loading" && hits.length === 0) {
    return (
      <p className="list-progress" role="status">
        {t("lib.hits.loading")}
      </p>
    );
  }

  if (hits.length === 0) {
    return (
      <EmptyState
        title={t("lib.hits.emptyTitle")}
        description={t("lib.hits.emptyDesc")}
        action={{ label: t("lib.search.clear"), onClick: onClearSearch }}
      />
    );
  }

  return (
    <div className="item-list-region">
      {listState === "loading" ? (
        <p className="list-progress" role="status">
          {t("lib.hits.loading")}
        </p>
      ) : null}

      <ul className="item-list" aria-label={t("lib.hits.listAria")}>
        {hits.map((hit) => {
          const selected = hit.itemId === selectedId;
          const typeLabel = hitTypeLabel(hit);
          const reanalyzeEntry = reanalyze.getEntry(hit.itemId);
          return (
            <li
              key={hit.chunkId}
              className={`item-card${selected ? " item-card-selected" : ""}`}
            >
              <button
                type="button"
                className="item-card-open"
                onClick={() => onSelect(hit.itemId)}
                aria-pressed={selected}
                aria-label={t("lib.item.openAria", {
                  type: typeLabel,
                  title: hit.title,
                })}
              >
                <span className="item-card-top">
                  <span className={`type-badge type-${hit.primaryType}`}>
                    {typeLabel}
                  </span>
                  <time dateTime={hit.updatedAt}>
                    {formatShortDate(hit.updatedAt)}
                  </time>
                </span>
                <span className="item-card-title">{hit.title}</span>
                {/* 命中片段是检索证据：原样显示，不做二次截断。 */}
                <span className="item-card-snippet">{hit.snippet}</span>
                {hit.category ? (
                  <span className="item-card-meta">
                    <span className="item-card-category">
                      {displayCategory(hit.category, locale)}
                    </span>
                  </span>
                ) : null}
                {hit.tags.length > 0 ? (
                  <span className="item-card-tags">
                    {hit.tags.map((tag) => (
                      <span key={tag}>#{displayTag(tag, locale)}</span>
                    ))}
                  </span>
                ) : null}
                <span className="item-card-score">
                  {t("lib.hits.score", { score: hit.score.toFixed(3) })}
                </span>
              </button>
              {reanalyze.trigger ? (
                <ReanalyzeButton
                  itemTitle={hit.title}
                  entry={reanalyzeEntry}
                  variant="icon"
                  className="item-reanalyze-trigger is-sole-action"
                  onClick={() => reanalyze.trigger?.(hit.itemId)}
                />
              ) : null}
              <ReanalyzeFeedback entry={reanalyzeEntry} showSuccess />
            </li>
          );
        })}
      </ul>
    </div>
  );
}
