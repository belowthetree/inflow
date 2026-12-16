import { useState } from "react";
import type { BridgeRuntime, LibraryItem } from "../bridge/types";
import {
  FOLDER_KIND_LABELS,
  formatLabel,
  ITEM_TYPE_LABELS,
} from "../bridge/types";
import { describeError } from "../bridge/DesktopBridge";
import { displayCategory, displayTag, useI18n } from "../i18n";
import { formatAssetSize } from "../lib/assetUrl";
import { formatShortDate, makeSnippet } from "../lib/format";
import { safeHostname, safeHttpUrl } from "../lib/textLinks";
import { EmptyState } from "./EmptyState";
import { ErrorNotice } from "./ErrorNotice";
import { LinkedWebpagesList } from "./presenters/LinkedWebpagesList";
import {
  FolderCompositionBar,
  formatPathTail,
} from "./presenters/formatRegistry";
import { ReanalyzeButton, ReanalyzeFeedback } from "./ReanalyzeButton";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../hooks/useItemReanalyze";
import type { ListState } from "../hooks/useLibrary";

interface ItemListProps {
  items: LibraryItem[];
  selectedId: string | null;
  listState: ListState;
  loadedOnce: boolean;
  listError: string | null;
  query: string;
  runtime?: BridgeRuntime;
  onSelect: (id: string) => void;
  /** 打开子网页等关联条目（省略时回退为 `onSelect`）。 */
  onOpenItem?: (id: string) => void;
  /** 直接在浏览器中打开网页条目或子项链接。 */
  onOpenUrl?: (itemId: string, url: string) => void;
  /** 删除条目；失败时抛出真实错误，由卡片内联展示。 */
  onDelete: (id: string) => Promise<void>;
  /** 手动触发单个条目重新分析。 */
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
  onClearSearch: () => void;
  onRetry: () => void;
  /** 分类视图里“该类别没有条目”的诚实空态；缺省沿用信息库空态。 */
  emptyTitle?: string;
  emptyDescription?: string;
}

export function ItemList({
  items,
  selectedId,
  listState,
  loadedOnce,
  listError,
  query,
  runtime = "mock",
  onSelect,
  onOpenItem,
  onOpenUrl,
  onDelete,
  onReanalyze,
  reanalyzeStates,
  onClearSearch,
  onRetry,
  emptyTitle,
  emptyDescription,
}: ItemListProps) {
  const { t, tPlural, locale } = useI18n();
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  // 同一时刻最多一张卡片处于确认态；pending 期间不允许再发起删除。
  const [confirmingId, setConfirmingId] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [deleteError, setDeleteError] = useState<{
    id: string;
    message: string;
  } | null>(null);

  const toggleConfirm = (id: string) => {
    setDeleteError(null);
    setConfirmingId((current) => (current === id ? null : id));
  };

  const cancelConfirm = (id: string) => {
    setDeleteError(null);
    setConfirmingId((current) => (current === id ? null : current));
  };

  const confirmDelete = async (id: string) => {
    if (deletingId !== null) {
      return;
    }
    setDeletingId(id);
    setDeleteError(null);
    try {
      // 成功后的列表刷新由父层负责，卡片会随 items 更新而消失。
      await onDelete(id);
      setConfirmingId((current) => (current === id ? null : current));
    } catch (error) {
      setDeleteError({
        id,
        message: describeError(error, t("lib.item.deleteError")),
      });
    } finally {
      setDeletingId(null);
    }
  };

  if (listState === "error" && items.length === 0) {
    return (
      <div className="list-state">
        <ErrorNotice
          message={listError ?? t("lib.item.loadError")}
          onRetry={onRetry}
        />
      </div>
    );
  }

  if (!loadedOnce || (listState === "loading" && items.length === 0)) {
    return <ListSkeleton searching={loadedOnce} />;
  }

  if (items.length === 0) {
    return query ? (
      <EmptyState
        title={t("lib.item.noMatchTitle")}
        description={t("lib.item.noMatchDesc", { query })}
        action={{ label: t("lib.search.clear"), onClick: onClearSearch }}
      />
    ) : (
      <EmptyState
        title={emptyTitle ?? t("lib.item.emptyTitle")}
        description={emptyDescription ?? t("lib.item.emptyDesc")}
      />
    );
  }

  return (
    <div className="item-list-region">
      {listState === "loading" ? (
        <p className="list-progress" role="status">
          {t("lib.item.searching")}
        </p>
      ) : null}

      <ul className="item-list" aria-label={t("lib.item.listAria")}>
        {items.map((item) => {
          const selected = item.id === selectedId;
          const confirming = confirmingId === item.id;
          const pending = deletingId === item.id;
          const errorMessage =
            deleteError?.id === item.id ? deleteError.message : null;
          const confirmId = `item-delete-confirm-${item.id}`;
          const itemFormat = formatLabel(item.format);
          const isFolder =
            item.primaryType === "folder" ||
            item.format === "folder" ||
            item.source.kind === "folder";
          const folderSummary = isFolder ? item.folderSummary ?? null : null;
          const folderKindLabel = folderSummary
            ? (FOLDER_KIND_LABELS[folderSummary.folderKind] ??
              folderSummary.folderKind)
            : null;
          const folderPathTail = isFolder
            ? formatPathTail(item.source.location)
            : null;
          const snippetText = isFolder
            ? folderSummary?.overview || makeSnippet(item.content)
            : item.primaryType === "webpage" && !item.hasSecret
              ? item.summary?.trim() ||
                makeSnippet(item.content) ||
                item.source.location ||
                ""
              : makeSnippet(item.content);
          const webpageUrl =
            item.primaryType === "webpage" && !item.hasSecret
              ? safeHttpUrl(item.source.location)
              : null;
          const webpageHost = webpageUrl ? safeHostname(webpageUrl) : null;
          const reanalyzeEntry = reanalyze.getEntry(item.id);
          return (
            <li
              key={item.id}
              className={`item-card${selected ? " item-card-selected" : ""}${confirming ? " item-card-confirming" : ""}${reanalyze.trigger ? " has-reanalyze" : ""}`}
            >
              <button
                type="button"
                className="item-card-open"
                onClick={() => onSelect(item.id)}
                aria-pressed={selected}
                aria-label={t("lib.item.openAria", {
                  type: ITEM_TYPE_LABELS[item.primaryType],
                  title: item.title,
                })}
              >
                <span className="item-card-top">
                  <span className={`type-badge type-${item.primaryType}`}>
                    {ITEM_TYPE_LABELS[item.primaryType]}
                  </span>
                  <span className="item-card-top-meta">
                    {item.hasSecret ? (
                      <span
                        className="item-card-secret"
                        role="img"
                        aria-label={t("lib.item.hasSecret")}
                        title={t("lib.item.hasSecret")}
                      >
                        <svg
                          viewBox="0 0 16 16"
                          width="11"
                          height="11"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="1.4"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          aria-hidden="true"
                        >
                          <rect x="3.5" y="7" width="9" height="6.5" rx="1.5" />
                          <path d="M5.5 7V5.2a2.5 2.5 0 0 1 5 0V7" />
                        </svg>
                      </span>
                    ) : null}
                    <time dateTime={item.updatedAt}>
                      {formatShortDate(item.updatedAt)}
                    </time>
                  </span>
                </span>
                <span className="item-card-title">{item.title}</span>
                {webpageHost ? (
                  <span className="item-card-domain" title={webpageUrl ?? undefined}>
                    {webpageHost}
                  </span>
                ) : null}
                {isFolder ? (
                  <span className="item-card-folder-row">
                    {folderSummary ? (
                      <span className="item-card-folder-scale">
                        {folderKindLabel ? `${folderKindLabel} · ` : ""}
                        {tPlural("lib.item.fileCount", folderSummary.totalFiles)}{" "}
                        ·{" "}
                        {tPlural("lib.item.dirCount", folderSummary.totalDirs)}{" "}
                        · {formatAssetSize(folderSummary.totalBytes)}
                      </span>
                    ) : (
                      <span className="item-card-folder-analyzing">
                        <span
                          className="folder-status-dot is-analyzing"
                          aria-hidden="true"
                        />
                        {t("lib.item.folderAnalyzing")}
                      </span>
                    )}
                    {folderPathTail ? (
                      <span
                        className="item-card-folder-path"
                        title={item.source.location ?? undefined}
                      >
                        {folderPathTail}
                      </span>
                    ) : null}
                  </span>
                ) : null}
                <span className="item-card-snippet">{snippetText}</span>
                {folderSummary ? (
                  <FolderCompositionBar
                    breakdown={folderSummary.formatBreakdown}
                  />
                ) : null}
                {item.category || itemFormat ? (
                  <span className="item-card-meta">
                    {item.category ? (
                      <span className="item-card-category">
                        {displayCategory(item.category, locale)}
                      </span>
                    ) : null}
                    {itemFormat ? (
                      <span className="item-card-format">{itemFormat}</span>
                    ) : null}
                  </span>
                ) : null}
                {item.tags.length > 0 ? (
                  <span className="item-card-tags">
                    {item.tags.map((tag) => (
                      <span key={tag}>#{displayTag(tag, locale)}</span>
                    ))}
                  </span>
                ) : null}
              </button>

              {!item.hasSecret &&
              item.linkedWebpages &&
              item.linkedWebpages.length > 0 ? (
                <LinkedWebpagesList
                  links={item.linkedWebpages}
                  runtime={runtime}
                  variant="card"
                  onOpenItem={onOpenItem ?? onSelect}
                  onOpenUrl={onOpenUrl}
                />
              ) : null}

              {webpageUrl ? (
                <div className="item-card-actions">
                  {onOpenUrl ? (
                    <button
                      type="button"
                      className="item-card-jump"
                      aria-label={t("lib.item.openWebpageAria", {
                        title: item.title,
                      })}
                      onClick={() => onOpenUrl(item.id, webpageUrl)}
                    >
                      {t("lib.item.openWebpage")}
                    </button>
                  ) : (
                    <a
                      href={webpageUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="item-card-jump"
                      aria-label={t("lib.item.openWebpageAria", {
                        title: item.title,
                      })}
                    >
                      {t("lib.item.openWebpage")}
                    </a>
                  )}
                </div>
              ) : null}

              {reanalyze.trigger ? (
                <ReanalyzeButton
                  itemTitle={item.title}
                  entry={reanalyzeEntry}
                  variant="icon"
                  className="item-reanalyze-trigger"
                  disabled={deletingId === item.id}
                  onClick={() => reanalyze.trigger?.(item.id)}
                />
              ) : null}

              <button
                type="button"
                className="item-delete-trigger"
                aria-label={t("lib.item.deleteAria", { title: item.title })}
                aria-expanded={confirming}
                aria-controls={confirming ? confirmId : undefined}
                title={t("lib.item.deleteTitle")}
                disabled={deletingId !== null}
                onClick={() => toggleConfirm(item.id)}
              >
                <svg
                  viewBox="0 0 16 16"
                  width="13"
                  height="13"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.5 8h6l.5-8M6.75 7v3.5M9.25 7v3.5" />
                </svg>
              </button>

              <ReanalyzeFeedback entry={reanalyzeEntry} showSuccess />

              {confirming ? (
                <div className="item-delete-confirm" id={confirmId}>
                  <p className="item-delete-question">
                    {t("lib.item.deleteQuestion")}
                  </p>
                  <div className="item-delete-actions">
                    <button
                      type="button"
                      className="text-button"
                      disabled={pending}
                      onClick={() => cancelConfirm(item.id)}
                    >
                      {t("lib.cancel")}
                    </button>
                    <button
                      type="button"
                      className="text-button is-danger"
                      aria-label={t("lib.item.confirmDeleteAria", {
                        title: item.title,
                      })}
                      disabled={pending}
                      onClick={() => void confirmDelete(item.id)}
                    >
                      {t(
                        pending ? "lib.delete.deleting" : "lib.delete.confirm",
                      )}
                    </button>
                  </div>
                  {errorMessage ? (
                    <p className="item-delete-error" role="alert">
                      {errorMessage}
                    </p>
                  ) : null}
                </div>
              ) : null}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

function ListSkeleton({ searching }: { searching: boolean }) {
  const { t } = useI18n();
  return (
    <div className="list-skeleton" role="status" aria-live="polite">
      <span className="sr-only">
        {t(
          searching
            ? "lib.item.skeletonSearching"
            : "lib.item.skeletonLoading",
        )}
      </span>
      {[0, 1, 2].map((index) => (
        <div className="skeleton-card" key={index} aria-hidden="true">
          <span className="skeleton-line skeleton-line-short" />
          <span className="skeleton-line skeleton-line-title" />
          <span className="skeleton-line" />
          <span className="skeleton-line skeleton-line-medium" />
        </div>
      ))}
    </div>
  );
}
