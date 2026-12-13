import { useState } from "react";
import type { BridgeRuntime, LibraryItem } from "../bridge/types";
import {
  FOLDER_KIND_LABELS,
  formatLabel,
  ITEM_TYPE_LABELS,
} from "../bridge/types";
import { describeError } from "../bridge/DesktopBridge";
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
        message: describeError(error, "删除失败，请稍后重试。"),
      });
    } finally {
      setDeletingId(null);
    }
  };

  if (listState === "error" && items.length === 0) {
    return (
      <div className="list-state">
        <ErrorNotice
          message={listError ?? "无法读取信息库，请稍后重试。"}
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
        title="没有匹配的条目"
        description={`没有找到包含“${query}”的信息，换个关键词试试。`}
        action={{ label: "清除搜索", onClick: onClearSearch }}
      />
    ) : (
      <EmptyState
        title={emptyTitle ?? "信息库还是空的"}
        description={
          emptyDescription ??
          "在上方收入第一条文字，开始建立你的信息库。"
        }
      />
    );
  }

  return (
    <div className="item-list-region">
      {listState === "loading" ? (
        <p className="list-progress" role="status">
          正在搜索…
        </p>
      ) : null}

      <ul className="item-list" aria-label="条目列表">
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
                aria-label={`${ITEM_TYPE_LABELS[item.primaryType]}：${item.title}`}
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
                        aria-label="含密码"
                        title="含密码"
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
                        {folderSummary.totalFiles} 文件 ·{" "}
                        {folderSummary.totalDirs} 目录 ·{" "}
                        {formatAssetSize(folderSummary.totalBytes)}
                      </span>
                    ) : (
                      <span className="item-card-folder-analyzing">
                        <span
                          className="folder-status-dot is-analyzing"
                          aria-hidden="true"
                        />
                        目录分析中…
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
                      <span className="item-card-category">{item.category}</span>
                    ) : null}
                    {itemFormat ? (
                      <span className="item-card-format">{itemFormat}</span>
                    ) : null}
                  </span>
                ) : null}
                {item.tags.length > 0 ? (
                  <span className="item-card-tags">
                    {item.tags.map((tag) => (
                      <span key={tag}>#{tag}</span>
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
                      aria-label={`打开网页：${item.title}`}
                      onClick={() => onOpenUrl(item.id, webpageUrl)}
                    >
                      打开网页 ↗
                    </button>
                  ) : (
                    <a
                      href={webpageUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="item-card-jump"
                      aria-label={`打开网页：${item.title}`}
                    >
                      打开网页 ↗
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
                aria-label={`删除条目：${item.title}`}
                aria-expanded={confirming}
                aria-controls={confirming ? confirmId : undefined}
                title="删除条目"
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
                  <p className="item-delete-question">确认删除该条目？</p>
                  <div className="item-delete-actions">
                    <button
                      type="button"
                      className="text-button"
                      disabled={pending}
                      onClick={() => cancelConfirm(item.id)}
                    >
                      取消
                    </button>
                    <button
                      type="button"
                      className="text-button is-danger"
                      aria-label={`确认删除：${item.title}`}
                      disabled={pending}
                      onClick={() => void confirmDelete(item.id)}
                    >
                      {pending ? "删除中…" : "确认删除"}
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
  return (
    <div className="list-skeleton" role="status" aria-live="polite">
      <span className="sr-only">
        {searching ? "正在搜索信息…" : "正在读取信息库…"}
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
