import type { LibraryItem } from "../bridge/types";
import { ITEM_TYPE_LABELS } from "../bridge/types";
import { formatShortDate, makeSnippet } from "../lib/format";
import { EmptyState } from "./EmptyState";
import { ErrorNotice } from "./ErrorNotice";
import type { ListState } from "../hooks/useLibrary";

interface ItemListProps {
  items: LibraryItem[];
  selectedId: string | null;
  listState: ListState;
  loadedOnce: boolean;
  listError: string | null;
  query: string;
  onSelect: (id: string) => void;
  onClearSearch: () => void;
  onRetry: () => void;
}

export function ItemList({
  items,
  selectedId,
  listState,
  loadedOnce,
  listError,
  query,
  onSelect,
  onClearSearch,
  onRetry,
}: ItemListProps) {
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
        title="信息库还是空的"
        description="在上方收入第一条文字，开始建立你的信息库。"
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
          return (
            <li key={item.id}>
              <button
                type="button"
                className={`item-card${selected ? " item-card-selected" : ""}`}
                onClick={() => onSelect(item.id)}
                aria-pressed={selected}
                aria-label={`${ITEM_TYPE_LABELS[item.primaryType]}：${item.title}`}
              >
                <span className="item-card-top">
                  <span className={`type-badge type-${item.primaryType}`}>
                    {ITEM_TYPE_LABELS[item.primaryType]}
                  </span>
                  <time dateTime={item.updatedAt}>
                    {formatShortDate(item.updatedAt)}
                  </time>
                </span>
                <span className="item-card-title">{item.title}</span>
                <span className="item-card-snippet">
                  {makeSnippet(item.content)}
                </span>
                {item.tags.length > 0 ? (
                  <span className="item-card-tags">
                    {item.tags.map((tag) => (
                      <span key={tag}>#{tag}</span>
                    ))}
                  </span>
                ) : null}
              </button>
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
