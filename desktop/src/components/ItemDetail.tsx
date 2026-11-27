import type { LibraryItem } from "../bridge/types";
import {
  formatLabel,
  ITEM_TYPE_LABELS,
  SAVE_MODE_LABELS,
  SECURITY_LEVEL_LABELS,
} from "../bridge/types";
import type { DetailState } from "../hooks/useLibrary";
import { formatDateTime } from "../lib/format";
import { ErrorNotice } from "./ErrorNotice";

interface ItemDetailProps {
  item: LibraryItem | null;
  state: DetailState;
  error: string | null;
  onRetry: () => void;
}

const SOURCE_KIND_LABELS = {
  text: "手动输入",
  url: "网页链接",
  file: "本地文件",
} as const;

export function ItemDetail({ item, state, error, onRetry }: ItemDetailProps) {
  if (state === "idle") {
    return (
      <div className="detail-placeholder">
        <div className="detail-placeholder-mark" aria-hidden="true">
          IW
        </div>
        <h2>选择一条信息</h2>
        <p>从左侧列表打开条目，查看正文、来源和处理信息。</p>
      </div>
    );
  }

  if (state === "loading") {
    return (
      <div className="detail-loading" role="status" aria-live="polite">
        <span className="sr-only">正在读取条目详情…</span>
        <span className="skeleton-line skeleton-line-short" aria-hidden="true" />
        <span
          className="skeleton-line skeleton-line-title"
          aria-hidden="true"
        />
        <span className="skeleton-line" aria-hidden="true" />
        <span className="skeleton-line" aria-hidden="true" />
        <span
          className="skeleton-line skeleton-line-medium"
          aria-hidden="true"
        />
      </div>
    );
  }

  if (state === "error" || !item) {
    return (
      <div className="detail-state">
        <ErrorNotice
          message={error ?? "无法读取条目详情。"}
          onRetry={onRetry}
        />
      </div>
    );
  }

  const detailFormat = formatLabel(item.format);

  return (
    <article
      className="item-detail"
      aria-labelledby="detail-title"
      data-testid="item-detail"
    >
      <div className="detail-topline">
        <span className={`type-badge type-${item.primaryType}`}>
          {ITEM_TYPE_LABELS[item.primaryType]}
        </span>
        <span className="detail-revision">修订 {item.revision}</span>
      </div>

      <h2 id="detail-title">{item.title}</h2>

      <div className="detail-meta">
        <span>更新于 {formatDateTime(item.updatedAt)}</span>
        {item.category ? <span>{item.category}</span> : null}
        {detailFormat ? (
          <span className="detail-format">{detailFormat}</span>
        ) : null}
        <span>{SAVE_MODE_LABELS[item.saveMode]}</span>
        {item.securityLevel !== "normal" ? (
          <span className="detail-security">
            {SECURITY_LEVEL_LABELS[item.securityLevel]}
          </span>
        ) : null}
      </div>

      {item.tags.length > 0 ? (
        <ul className="tag-list" aria-label="标签">
          {item.tags.map((tag) => (
            <li key={tag}>#{tag}</li>
          ))}
        </ul>
      ) : null}

      <div className="detail-content">{item.content || "（无正文）"}</div>

      <section className="detail-section" aria-labelledby="detail-source">
        <h3 id="detail-source">来源</h3>
        <dl className="source-grid">
          <div>
            <dt>方式</dt>
            <dd>{SOURCE_KIND_LABELS[item.source.kind]}</dd>
          </div>
          <div>
            <dt>描述</dt>
            <dd>{item.source.label}</dd>
          </div>
          {item.source.kind === "url" && item.source.location ? (
            <div className="source-location">
              <dt>地址</dt>
              <dd>
                <code title={item.source.location}>{item.source.location}</code>
              </dd>
            </div>
          ) : null}
          {item.source.kind === "file" && item.source.location ? (
            <div className="source-location source-path">
              <dt>本机路径</dt>
              <dd>
                <details>
                  <summary>显示本机路径</summary>
                  <code title={item.source.location}>
                    {item.source.location}
                  </code>
                </details>
              </dd>
            </div>
          ) : null}
        </dl>
      </section>

      <footer className="detail-footer">
        <span>
          条目 ID <code>{item.id}</code>
        </span>
        <span>创建于 {formatDateTime(item.createdAt)}</span>
      </footer>
    </article>
  );
}
