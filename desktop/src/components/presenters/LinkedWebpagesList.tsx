import { useState } from "react";
import type { BridgeRuntime, LinkedWebpageSummary } from "../../bridge/types";
import { useI18n } from "../../i18n";
import { buildAssetPreviewUrl } from "../../lib/assetUrl";
import { safeHostname, safeHttpUrl } from "../../lib/textLinks";

export interface LinkedWebpagesListProps {
  links: readonly LinkedWebpageSummary[];
  runtime?: BridgeRuntime;
  variant?: "card" | "compact" | "detail";
  maxVisible?: number;
  onOpenItem?: (itemId: string) => void;
  onOpenUrl?: (itemId: string, url: string) => void;
  onCopyUrl?: (url: string) => void;
}

/**
 * 渲染父笔记正文中自动提取并抓取的子网页项。
 *
 * 严格遵循无嵌套 `<button>` 规范：打开子项按钮与「打开 ↗ / 复制」动作作为兄弟节点并列，
 * 绝不加 `data-hit-nav`，确保父卡的键盘漫游序列不被打断。
 */
export function LinkedWebpagesList({
  links,
  runtime = "mock",
  variant = "card",
  maxVisible,
  onOpenItem,
  onOpenUrl,
  onCopyUrl,
}: LinkedWebpagesListProps) {
  const { t, tPlural } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const [copiedUrl, setCopiedUrl] = useState<string | null>(null);

  if (links.length === 0) {
    return null;
  }

  const limit = maxVisible ?? (variant === "detail" ? Infinity : 3);
  const visible = expanded ? links : links.slice(0, limit);
  const hiddenCount = Math.max(0, links.length - visible.length);
  const canToggle = links.length > limit;

  const handleCopy = async (url: string) => {
    if (onCopyUrl) {
      onCopyUrl(url);
      setCopiedUrl(url);
      return;
    }
    try {
      await navigator.clipboard?.writeText(url);
      setCopiedUrl(url);
    } catch {
      // 忽略剪贴板权限拒绝，避免打断阅读流。
    }
  };

  return (
    <div
      className={`linked-webpages is-${variant}`}
      aria-label={t("presenter.linkedWebpages.aria")}
    >
      <div className="linked-webpages-head">
        <span className="linked-webpages-label">
          {t("presenter.linkedWebpages.heading")}
        </span>
        <span className="linked-webpages-count">
          {tPlural("presenter.common.entryCount", links.length)}
        </span>
      </div>

      <ul className="linked-webpages-list">
        {visible.map((link) => {
          const safeUrl = safeHttpUrl(link.url);
          const host = safeHostname(safeUrl ?? link.url);
          const hasThumb =
            link.assetPreview?.previewKind === "image" &&
            Boolean(link.assetPreview?.assetId);
          const thumbUrl = hasThumb
            ? buildAssetPreviewUrl(
                runtime,
                link.itemId,
                link.assetPreview!.assetId,
                {
                  thumb: true,
                  label: link.assetPreview?.originalName || link.title,
                },
              )
            : null;
          const canOpenRow =
            onOpenItem !== undefined ||
            (onOpenUrl !== undefined && safeUrl !== null);
          const handleOpenRow = () => {
            if (onOpenItem) {
              onOpenItem(link.itemId);
            } else if (onOpenUrl && safeUrl) {
              onOpenUrl(link.itemId, safeUrl);
            }
          };

          return (
            <li
              key={link.itemId}
              className="linked-webpage-row"
              data-linked-webpage-id={link.itemId}
            >
              <button
                type="button"
                className="linked-webpage-open"
                disabled={!canOpenRow}
                onClick={handleOpenRow}
                aria-label={t("presenter.linkedWebpages.viewDetailAria", {
                  title: link.title,
                })}
              >
                {thumbUrl ? (
                  <img
                    className="linked-webpage-thumb"
                    src={thumbUrl}
                    alt=""
                    loading="lazy"
                  />
                ) : (
                  <span className="linked-webpage-icon" aria-hidden="true">
                    <svg
                      viewBox="0 0 16 16"
                      width="13"
                      height="13"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="1.4"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    >
                      <circle cx="8" cy="8" r="6" />
                      <path d="M2.5 8h11M8 2a9 9 0 0 1 0 12M8 2a9 9 0 0 0 0 12" />
                    </svg>
                  </span>
                )}
                <span className="linked-webpage-info">
                  <span className="linked-webpage-title-line">
                    <span className="linked-webpage-title">{link.title}</span>
                    {!link.fetched ? (
                      <span className="linked-webpage-status">
                        {t("presenter.linkedWebpages.fetching")}
                      </span>
                    ) : null}
                  </span>
                  <span className="linked-webpage-meta">
                    <span className="linked-webpage-host" title={safeUrl ?? link.url}>
                      {host}
                    </span>
                    {variant !== "compact" && link.summary?.trim() ? (
                      <span className="linked-webpage-summary">
                        {link.summary.trim()}
                      </span>
                    ) : null}
                  </span>
                </span>
              </button>

              <div className="linked-webpage-actions">
                {variant === "detail" && safeUrl ? (
                  <button
                    type="button"
                    className="linked-webpage-copy"
                    aria-label={t("presenter.linkedWebpages.copyAria", {
                      title: link.title,
                    })}
                    onClick={() => void handleCopy(safeUrl)}
                  >
                    {copiedUrl === safeUrl
                      ? t("presenter.action.copied")
                      : t("presenter.action.copy")}
                  </button>
                ) : null}
                {safeUrl ? (
                  onOpenUrl ? (
                    <button
                      type="button"
                      className="linked-webpage-jump"
                      aria-label={t("presenter.linkedWebpages.openAria", {
                        title: link.title,
                      })}
                      onClick={() => onOpenUrl(link.itemId, safeUrl)}
                    >
                      {t("presenter.linkedWebpages.open")}
                    </button>
                  ) : (
                    <a
                      href={safeUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="linked-webpage-jump"
                      aria-label={t("presenter.linkedWebpages.openAria", {
                        title: link.title,
                      })}
                    >
                      {t("presenter.linkedWebpages.open")}
                    </a>
                  )
                ) : null}
              </div>
            </li>
          );
        })}
      </ul>

      {canToggle ? (
        <button
          type="button"
          className="linked-webpages-toggle"
          aria-expanded={expanded}
          onClick={() => setExpanded((current) => !current)}
        >
          {expanded
            ? t("presenter.linkedWebpages.collapse")
            : tPlural("presenter.linkedWebpages.showMore", hiddenCount)}
        </button>
      ) : null}
    </div>
  );
}
