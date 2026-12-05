import type { BridgeRuntime, HybridSearchHit } from "../../bridge/types";
import { formatLabel, ITEM_TYPE_LABELS } from "../../bridge/types";
import { buildAssetPreviewUrl, formatAssetSize } from "../../lib/assetUrl";
import { formatDateTime } from "../../lib/format";

export type PresenterKind =
  | "secret"
  | "image"
  | "audio"
  | "video"
  | "pdf"
  | "excel"
  | "json"
  | "markdown"
  | "webpage"
  | "document"
  | "note";

export type PresenterIconTone = "red" | "green" | "blue" | "neutral";

export interface FormatPresenterMeta {
  kind: PresenterKind;
  badge: string;
  /** SVG 路径数据（24×24 viewBox，描边风格，颜色由容器 color 决定） */
  iconPath: string;
  /** 图标块色相（规范 §2.5）：红=敏感、绿=媒体、蓝=结构化、中性=默认 */
  tone: PresenterIconTone;
  accentClass: string;
}

/**
 * 格式图标：实心色块 + 白色（或中性）描边图形（规范 §2.5）。
 * 颜色映射严格按规范 §2.5：PDF/密码=红，音频/表格=绿，图片/Markdown/文本=蓝；
 * 未列出的格式（视频/JSON/网页/文档/笔记）用中性块——彩色只出现在品牌标、
 * 格式图标、缩略图与状态点四处。
 */
export function PresenterIcon({
  meta,
  className,
}: {
  meta: FormatPresenterMeta;
  className?: string;
}) {
  return (
    <svg
      className={className}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.8}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d={meta.iconPath} />
    </svg>
  );
}

const PRESENTER_META: Record<PresenterKind, FormatPresenterMeta> = {
  secret: {
    kind: "secret",
    badge: "本地加密",
    iconPath: "M7 10.5V7.5a5 5 0 0 1 10 0v3M5.5 10.5h13v9.5h-13zM12 14v2.5",
    tone: "red",
    accentClass: "fmt-secret",
  },
  image: {
    kind: "image",
    badge: "图片",
    iconPath:
      "M4.5 5.5h15v13h-15zM4.5 15.5l4.2-4.2 3 3 3.8-4.8 4 6M9.2 8.3a1.4 1.4 0 1 1 0 2.8 1.4 1.4 0 0 1 0-2.8",
    tone: "blue",
    accentClass: "fmt-image",
  },
  audio: {
    kind: "audio",
    badge: "音频",
    iconPath: "M4 10v4M8 7.5v9M12 4.5v15M16 7.5v9M20 10v4",
    tone: "green",
    accentClass: "fmt-audio",
  },
  video: {
    kind: "video",
    badge: "视频",
    iconPath: "M9 6.2l9.2 5.8L9 17.8z",
    tone: "neutral",
    accentClass: "fmt-video",
  },
  pdf: {
    kind: "pdf",
    badge: "PDF",
    iconPath: "M6.5 3.5h8l3.5 3.5v13.5h-11.5zM14.5 3.5V7h3.5M9.5 12.5h5M9.5 16h5",
    tone: "red",
    accentClass: "fmt-pdf",
  },
  excel: {
    kind: "excel",
    badge: "表格",
    iconPath: "M4.5 5.5h15v13h-15zM4.5 10.5h15M9.5 5.5v13M14.5 5.5v13",
    tone: "green",
    accentClass: "fmt-excel",
  },
  json: {
    kind: "json",
    badge: "JSON",
    iconPath:
      "M9.5 4.5C8.1 4.5 8.1 6 8.1 7.4c0 1.3-.7 2.1-1.9 2.1v1c1.2 0 1.9.8 1.9 2.1 0 1.4 0 2.9 1.4 2.9M14.5 4.5c1.4 0 1.4 1.5 1.4 2.9 0 1.3.7 2.1 1.9 2.1v1c-1.2 0-1.9.8-1.9 2.1 0 1.4 0 2.9-1.4 2.9",
    tone: "neutral",
    accentClass: "fmt-json",
  },
  markdown: {
    kind: "markdown",
    badge: "Markdown",
    iconPath: "M4 16.5v-9l4 4 4-4v9M16.8 7.5v6.8M14.3 11.8l2.5 2.5 2.5-2.5",
    tone: "blue",
    accentClass: "fmt-markdown",
  },
  webpage: {
    kind: "webpage",
    badge: "网页",
    iconPath:
      "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17M3.5 12h17M12 3.5c-2.3 2.4-2.3 14.1 0 17M12 3.5c2.3 2.4 2.3 14.1 0 17",
    tone: "neutral",
    accentClass: "fmt-webpage",
  },
  document: {
    kind: "document",
    badge: "文档",
    iconPath: "M6.5 3.5h8l3.5 3.5v13.5h-11.5zM14.5 3.5V7h3.5M9.5 12.5h5M9.5 16h5",
    tone: "neutral",
    accentClass: "fmt-document",
  },
  note: {
    kind: "note",
    badge: "笔记",
    iconPath: "M5 19l.9-3.3L15.6 6l2.4 2.4L8.3 18.1 5 19zM13.6 8l2.4 2.4",
    tone: "neutral",
    accentClass: "fmt-note",
  },
};

/**
 * 根据条目属性决定最佳呈现器。
 *
 * 安全不变量：`hasSecret === true` 永远拥有最高优先级，走加密密码遮罩卡片。
 */
export function resolvePresenterKind(input: {
  hasSecret?: boolean;
  format?: string | null;
  primaryType?: string | null;
  sourceKind?: string | null;
  previewKind?: string | null;
}): PresenterKind {
  if (input.hasSecret) {
    return "secret";
  }
  const preview = input.previewKind?.toLowerCase();
  if (preview === "image" || preview === "audio" || preview === "video" || preview === "pdf") {
    return preview;
  }
  const format = input.format?.toLowerCase();
  if (format === "image" || format === "audio" || format === "video" || format === "pdf") {
    return format;
  }
  if (format === "excel") return "excel";
  if (format === "json") return "json";
  if (format === "markdown") return "markdown";
  if (format === "word" || format === "ppt") return "document";
  const primary = input.primaryType?.toLowerCase();
  if (primary === "webpage" || input.sourceKind === "url") return "webpage";
  if (primary === "image") return "image";
  if (primary === "audio") return "audio";
  if (primary === "video") return "video";
  if (primary === "document" || primary === "file") return "document";
  return "note";
}

export function getPresenterMeta(kind: PresenterKind, rawFormat?: string | null): FormatPresenterMeta {
  const base = PRESENTER_META[kind];
  if (kind === "document" && rawFormat) {
    const label = formatLabel(rawFormat);
    if (label) {
      return { ...base, badge: label };
    }
  }
  return base;
}

export function matchChannelLabel(hit: HybridSearchHit): {
  label: string;
  tone: "hybrid" | "vector" | "fts";
} {
  const hasFts = typeof hit.ftsRank === "number";
  const hasVec =
    typeof hit.vectorRank === "number" || typeof hit.vectorSimilarity === "number";
  if (hasFts && hasVec) {
    return { label: "文本 + 语义", tone: "hybrid" };
  }
  if (hasVec) {
    const pct =
      typeof hit.vectorSimilarity === "number"
        ? ` ${Math.round(Math.max(0, Math.min(1, hit.vectorSimilarity)) * 100)}%`
        : "";
    return { label: `语义相似${pct}`, tone: "vector" };
  }
  return { label: "文本命中", tone: "fts" };
}

function safeDomain(url?: string | null): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.hostname;
    }
  } catch {
    return null;
  }
  return null;
}

export interface HitPresenterCardProps {
  hit: HybridSearchHit;
  runtime: BridgeRuntime;
  variant: "list" | "grid" | "gallery";
  selected?: boolean;
  onSelect: (hit: HybridSearchHit) => void;
  onFilterCategory?: (category: string) => void;
  onFilterTag?: (tag: string) => void;
}

export function HitPresenterCard({
  hit,
  runtime,
  variant,
  selected = false,
  onSelect,
  onFilterCategory,
  onFilterTag,
}: HitPresenterCardProps) {
  const kind = resolvePresenterKind({
    hasSecret: hit.hasSecret,
    format: hit.format,
    primaryType: hit.primaryType,
    sourceKind: hit.sourceKind,
    previewKind: hit.assetPreview?.previewKind,
  });
  const meta = getPresenterMeta(kind, hit.format);
  const channel = matchChannelLabel(hit);
  const domain = safeDomain(hit.sourceUrl ?? hit.sourceLocator);
  const typeLabel =
    ITEM_TYPE_LABELS[hit.primaryType as keyof typeof ITEM_TYPE_LABELS] ??
    hit.primaryType;

  const hasThumb =
    kind === "image" && Boolean(hit.assetPreview?.assetId);
  const thumbUrl = hasThumb
    ? buildAssetPreviewUrl(runtime, hit.itemId, hit.assetPreview!.assetId, {
        thumb: true,
        label: hit.assetPreview?.originalName || hit.title,
      })
    : null;

  return (
    <article
      className={`hit-card is-${variant} ${meta.accentClass}${selected ? " is-selected" : ""}`}
      data-presenter-kind={kind}
    >
      <button
        type="button"
        className="hit-card-trigger"
        onClick={() => onSelect(hit)}
        aria-label={`${meta.badge}：${hit.title}`}
      >
        {variant !== "gallery" && !thumbUrl ? (
          <span className={`hit-format-icon tone-${meta.tone}`} aria-hidden="true">
            <PresenterIcon meta={meta} />
          </span>
        ) : null}
        {thumbUrl ? (
          <div className="hit-card-thumb">
            <img src={thumbUrl} alt={hit.title} loading="lazy" />
          </div>
        ) : variant === "gallery" ? (
          <div className={`hit-card-cover ${meta.accentClass}`}>
            <span className="hit-cover-icon" aria-hidden="true">
              <PresenterIcon meta={meta} />
            </span>
            <span className="hit-cover-badge">{meta.badge}</span>
            {hit.assetPreview ? (
              <span className="hit-cover-size">
                {formatAssetSize(hit.assetPreview.sizeBytes)}
              </span>
            ) : null}
          </div>
        ) : null}

        <div className="hit-card-body">
          <div className="hit-card-header">
            <span className={`hit-format-badge ${meta.accentClass}`}>
              {meta.badge}
            </span>
            <span className={`hit-channel-badge is-${channel.tone}`}>
              {channel.label}
            </span>
            {domain ? <span className="hit-domain">{domain}</span> : null}
            {!domain && hit.assetPreview ? (
              <span className="hit-domain">
                {hit.assetPreview.originalName} ·{" "}
                {formatAssetSize(hit.assetPreview.sizeBytes)}
              </span>
            ) : null}
            <span className="hit-time">{formatDateTime(hit.updatedAt)}</span>
          </div>

          <h3 className="hit-card-title">{hit.title}</h3>

          {kind === "secret" ? (
            <div className="hit-secret-mask">
              <span className="hit-secret-dots" aria-hidden="true">
                ••••••••••••
              </span>
              <span className="hit-secret-desc">
                {hit.snippet || "已加密密码条目，点击查看描述并按需本地解密。"}
              </span>
            </div>
          ) : (
            <p className="hit-card-snippet">
              {hit.snippet || `${typeLabel}条目，点击查看详情。`}
            </p>
          )}
        </div>
      </button>

      {(hit.category || hit.tags.length > 0) ? (
        <div className="hit-card-footer">
          {hit.category ? (
            <button
              type="button"
              className="hit-meta-chip is-category"
              onClick={() => onFilterCategory?.(hit.category!)}
            >
              {hit.category}
            </button>
          ) : null}
          {hit.tags.slice(0, 5).map((tag) => (
            <button
              key={tag}
              type="button"
              className="hit-meta-chip"
              onClick={() => onFilterTag?.(tag)}
            >
              #{tag}
            </button>
          ))}
        </div>
      ) : null}
    </article>
  );
}
