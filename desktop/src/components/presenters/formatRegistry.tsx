import type { KeyboardEvent, MouseEvent } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  BridgeRuntime,
  FolderFormatBreakdownDto,
  HybridSearchHit,
} from "../../bridge/types";
import type {
  ItemReanalyzeEntry,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../../hooks/useItemReanalyze";
import {
  displayCategory,
  displayTag,
  formatNumberForLocale,
  t as translate,
  useI18n,
} from "../../i18n";
import { ItemQuickActions } from "../ItemQuickActions";
import { ReanalyzeButton, ReanalyzeFeedback } from "../ReanalyzeButton";
import {
  FOLDER_FAMILY_LABELS,
  FOLDER_KIND_LABELS,
  formatLabel,
  ITEM_TYPE_LABELS,
} from "../../bridge/types";
import {
  buildAssetPreviewUrl,
  buildSnapshotPreviewUrl,
  formatAssetSize,
} from "../../lib/assetUrl";
import { formatDateTime } from "../../lib/format";
import { LinkedWebpagesList } from "./LinkedWebpagesList";

export type PresenterKind =
  | "secret"
  | "folder"
  | "email"
  | "model3d"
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
 * 格式图标：中性平底块 + 克制低饱和彩色线性图形（规范 §2.5）。
 * 色相映射：PDF/密码=红，音频/表格=绿，图片/Markdown/文件夹/3D=蓝；
 * 未列出的格式（视频/JSON/网页/文档/笔记）用中性灰——彩色仅以细线点缀形式呈现。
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
      strokeWidth={1.65}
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
    get badge() {
      return translate("presenter.badge.secret");
    },
    iconPath: "M7 10.5V7.5a5 5 0 0 1 10 0v3M5.5 10.5h13v9.5h-13zM12 14v2.5",
    tone: "red",
    accentClass: "fmt-secret",
  },
  folder: {
    kind: "folder",
    get badge() {
      return translate("type.folder");
    },
    iconPath:
      "M3.5 6.8a2 2 0 0 1 2-2h4.1l1.9 2h7a2 2 0 0 1 2 2v8.4a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z",
    tone: "blue",
    accentClass: "fmt-folder",
  },
  model3d: {
    kind: "model3d",
    get badge() {
      return translate("type.model_3d");
    },
    iconPath:
      "M12 3.2L4.5 7.5v9l7.5 4.3 7.5-4.3v-9zM12 12l7.5-4.5M12 12L4.5 7.5M12 12v8.8",
    tone: "blue",
    accentClass: "fmt-model3d",
  },
  image: {
    kind: "image",
    get badge() {
      return translate("type.image");
    },
    iconPath:
      "M4.5 5.5h15v13h-15zM4.5 15.5l4.2-4.2 3 3 3.8-4.8 4 6M9.2 8.3a1.4 1.4 0 1 1 0 2.8 1.4 1.4 0 0 1 0-2.8",
    tone: "blue",
    accentClass: "fmt-image",
  },
  audio: {
    kind: "audio",
    get badge() {
      return translate("type.audio");
    },
    iconPath: "M4 10v4M8 7.5v9M12 4.5v15M16 7.5v9M20 10v4",
    tone: "green",
    accentClass: "fmt-audio",
  },
  video: {
    kind: "video",
    get badge() {
      return translate("type.video");
    },
    iconPath: "M9 6.2l9.2 5.8L9 17.8z",
    tone: "neutral",
    accentClass: "fmt-video",
  },
  pdf: {
    kind: "pdf",
    get badge() {
      return translate("format.pdf");
    },
    iconPath: "M6.5 3.5h8l3.5 3.5v13.5h-11.5zM14.5 3.5V7h3.5M9.5 12.5h5M9.5 16h5",
    tone: "red",
    accentClass: "fmt-pdf",
  },
  excel: {
    kind: "excel",
    get badge() {
      return translate("presenter.badge.table");
    },
    iconPath: "M4.5 5.5h15v13h-15zM4.5 10.5h15M9.5 5.5v13M14.5 5.5v13",
    tone: "green",
    accentClass: "fmt-excel",
  },
  json: {
    kind: "json",
    get badge() {
      return translate("format.json");
    },
    iconPath:
      "M9.5 4.5C8.1 4.5 8.1 6 8.1 7.4c0 1.3-.7 2.1-1.9 2.1v1c1.2 0 1.9.8 1.9 2.1 0 1.4 0 2.9 1.4 2.9M14.5 4.5c1.4 0 1.4 1.5 1.4 2.9 0 1.3.7 2.1 1.9 2.1v1c-1.2 0-1.9.8-1.9 2.1 0 1.4 0 2.9-1.4 2.9",
    tone: "neutral",
    accentClass: "fmt-json",
  },
  markdown: {
    kind: "markdown",
    get badge() {
      return translate("format.markdown");
    },
    iconPath: "M4 16.5v-9l4 4 4-4v9M16.8 7.5v6.8M14.3 11.8l2.5 2.5 2.5-2.5",
    tone: "blue",
    accentClass: "fmt-markdown",
  },
  webpage: {
    kind: "webpage",
    get badge() {
      return translate("type.webpage");
    },
    iconPath:
      "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17M3.5 12h17M12 3.5c-2.3 2.4-2.3 14.1 0 17M12 3.5c2.3 2.4 2.3 14.1 0 17",
    tone: "neutral",
    accentClass: "fmt-webpage",
  },
  email: {
    kind: "email",
    get badge() {
      return translate("type.email");
    },
    iconPath: "M3.5 6.5h17v11h-17zM4 7l8 6 8-6",
    tone: "blue",
    accentClass: "fmt-email",
  },
  document: {
    kind: "document",
    get badge() {
      return translate("type.document");
    },
    iconPath: "M6.5 3.5h8l3.5 3.5v13.5h-11.5zM14.5 3.5V7h3.5M9.5 12.5h5M9.5 16h5",
    tone: "neutral",
    accentClass: "fmt-document",
  },
  note: {
    kind: "note",
    get badge() {
      return translate("type.note");
    },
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
  const format = input.format?.toLowerCase();
  const primary = input.primaryType?.toLowerCase();
  if (
    format === "folder" ||
    primary === "folder" ||
    input.sourceKind?.toLowerCase() === "folder"
  ) {
    return "folder";
  }
  if (primary === "email") {
    return "email";
  }
  if (primary === "webpage" || input.sourceKind?.toLowerCase() === "url") {
    return "webpage";
  }
  const preview = input.previewKind?.toLowerCase();
  if (preview === "model3d" || format === "model_3d" || primary === "model_3d") {
    return "model3d";
  }
  if (preview === "image" || preview === "audio" || preview === "video" || preview === "pdf") {
    return preview;
  }
  if (format === "image" || format === "audio" || format === "video" || format === "pdf") {
    return format;
  }
  if (format === "excel") return "excel";
  if (format === "json") return "json";
  if (format === "markdown") return "markdown";
  if (format === "word" || format === "ppt") return "document";
  if (primary === "image") return "image";
  if (primary === "audio") return "audio";
  if (primary === "video") return "video";
  if (primary === "document" || primary === "file") return "document";
  return "note";
}

/** 压缩展示本机路径尾部（例如 `E:\Project\InfoWorld` → `…\Project\信息流`）。 */
export function formatPathTail(rawPath?: string | null): string | null {
  if (!rawPath) return null;
  const trimmed = rawPath.trim();
  if (!trimmed) return null;
  const sep = trimmed.includes("\\") ? "\\" : "/";
  const parts = trimmed.split(/[\\/]+/).filter(Boolean);
  if (parts.length <= 2) {
    return trimmed;
  }
  return `…${sep}${parts.slice(-2).join(sep)}`;
}

/**
 * 目录文件类型家族 → 规范三色映射（严禁琥珀/黄/紫/青）。
 * 蓝=代码/图片，绿=数据/音视频，红=PDF，中性=文档/压缩包/其他。
 */
export function folderFamilyTone(family: string): PresenterIconTone {
  switch (family) {
    case "code":
    case "image":
    case "model3d":
      return "blue";
    case "data":
    case "media":
      return "green";
    case "pdf":
      return "red";
    default:
      return "neutral";
  }
}

export function FolderCompositionBar({
  breakdown,
  activeFamily,
  onSelectFamily,
}: {
  breakdown: FolderFormatBreakdownDto[];
  activeFamily?: string | null;
  onSelectFamily?: (family: string) => void;
}) {
  const { t, tPlural } = useI18n();
  const nonEmpty = breakdown.filter((item) => item.fileCount > 0 && item.ratio > 0);
  if (nonEmpty.length === 0) {
    return null;
  }
  return (
    <div
      className={`folder-comp-bar${onSelectFamily ? " is-interactive" : ""}`}
      role={onSelectFamily ? "group" : undefined}
      aria-label={t("presenter.folder.compositionAria")}
    >
      {nonEmpty.slice(0, 6).map((segment) => {
        const pct = Math.max(4, Math.round(segment.ratio * 100));
        const label = FOLDER_FAMILY_LABELS[segment.family] ?? segment.family;
        const tone = folderFamilyTone(segment.family);
        const selected = activeFamily === segment.family;
        const title = tPlural(
          "presenter.folder.compositionSegment",
          segment.fileCount,
          { label, percent: Math.round(segment.ratio * 100) },
        );
        if (onSelectFamily) {
          return (
            <button
              key={segment.family}
              type="button"
              className={`folder-comp-seg tone-${tone}${selected ? " is-selected" : ""}`}
              style={{ flexGrow: Math.max(1, pct) }}
              title={title}
              aria-label={title}
              aria-pressed={selected}
              onClick={() => onSelectFamily(segment.family)}
            />
          );
        }
        return (
          <span
            key={segment.family}
            className={`folder-comp-seg tone-${tone}`}
            style={{ flexGrow: Math.max(1, pct) }}
            title={title}
          />
        );
      })}
    </div>
  );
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
    return { label: translate("presenter.channel.hybrid"), tone: "hybrid" };
  }
  if (hasVec) {
    if (typeof hit.vectorSimilarity === "number") {
      const percent = Math.round(
        Math.max(0, Math.min(1, hit.vectorSimilarity)) * 100,
      );
      return {
        label: translate("presenter.channel.vectorWithScore", { percent }),
        tone: "vector",
      };
    }
    return { label: translate("presenter.channel.vector"), tone: "vector" };
  }
  return { label: translate("presenter.channel.fts"), tone: "fts" };
}

function safeHttpUrl(url?: string | null): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.toString();
    }
  } catch {
    return null;
  }
  return null;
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
  /**
   * roving tabindex 入口：传入时启用（`true` → `tabIndex=0`，`false` → `-1`）；
   * 不传表示不在键盘导航序列里，保持原生可聚焦。
   */
  active?: boolean;
  /**
   * 键盘游标是否停在这张卡上（选中态）：整卡常驻高亮并标记 `aria-current`。
   * 与 `active` 分开——没有游标时第一条仍是 Tab 入口，但不算选中。
   */
  cursor?: boolean;
  /** 主按钮获得焦点时回调（结果区据此同步键盘游标）。 */
  onFocusTrigger?: () => void;
  /**
   * 文件夹卡片是否已展开匹配子项：只在 `folderExpandable` 且卡片呈现为文件夹时
   * 用于主按钮的 `aria-expanded` 与展开/收起提示。
   */
  expanded?: boolean;
  /**
   * 提供时（且卡片呈现为文件夹）主按钮改为展开/收起匹配子项，而不是打开详情；
   * 未提供时文件夹卡片仍走 `onSelect`（例如没有桥接、无法查询子项）。
   */
  folderExpandable?: boolean;
  /** 文件夹展开区的 DOM id，展开时写入主按钮 `aria-controls`。 */
  childrenRegionId?: string;
  /** 文件夹主按钮展开/收起回调；仅在文件夹展开可用时被调用。 */
  onToggleExpand?: (hit: HybridSearchHit) => void;
  /** 「查看详情」按钮回调；省略时回退到 `onSelect`。 */
  onOpenDetails?: (hit: HybridSearchHit) => void;
  /** 点击父卡内子网页项的回调（传入子网页条目 ID）；省略时回退为 `bridge.openItemUrl`。 */
  onOpenLinkedItem?: (itemId: string) => void;
  onSelect: (hit: HybridSearchHit) => void;
  onFilterCategory?: (category: string) => void;
  onFilterTag?: (tag: string) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeEntry?: ItemReanalyzeEntry;
  /**
   * 桌面桥接：提供时启用右键快捷操作（密码复制、本机文件/文件夹打开与定位）；
   * 省略时卡片不拦截右键菜单。
   */
  bridge?: DesktopBridge;
  /**
   * 右键快捷操作面板是否已在这张卡上打开。由结果流统一持有，保证同一时刻只开一张。
   */
  quickActionsOpen?: boolean;
  /** 打开 / 关闭这张卡的快捷操作面板；关闭时由调用方负责把焦点还给卡片。 */
  onQuickActionsOpenChange?: (open: boolean) => void;
}

export function HitPresenterCard({
  hit,
  runtime,
  variant,
  selected = false,
  active,
  cursor = false,
  onFocusTrigger,
  expanded = false,
  folderExpandable = false,
  childrenRegionId,
  onToggleExpand,
  onOpenDetails,
  onOpenLinkedItem,
  onSelect,
  onFilterCategory,
  onFilterTag,
  onReanalyze,
  reanalyzeEntry,
  bridge,
  quickActionsOpen = false,
  onQuickActionsOpenChange,
}: HitPresenterCardProps) {
  const { t, tPlural, locale } = useI18n();
  const resolvedReanalyze = useResolvedReanalyze(
    onReanalyze,
    reanalyzeEntry !== undefined ? { [hit.itemId]: reanalyzeEntry } : undefined,
  );
  const effectiveReanalyzeEntry =
    reanalyzeEntry ?? resolvedReanalyze.getEntry(hit.itemId);
  const kind = resolvePresenterKind({
    hasSecret: hit.hasSecret,
    format: hit.format,
    primaryType: hit.primaryType,
    sourceKind: hit.sourceKind,
    previewKind: hit.assetPreview?.previewKind,
  });
  // 文件夹展开只在结果流提供了回调（即有桥接可查询子项）时接管主按钮；
  // 其余情况（含没有桥接的测试/降级场景）文件夹主按钮仍走 onSelect。
  const isFolderExpandable =
    kind === "folder" &&
    folderExpandable &&
    onToggleExpand !== undefined;
  const isExpanded = isFolderExpandable && expanded;
  const meta = getPresenterMeta(kind, hit.format);
  const channel = matchChannelLabel(hit);
  const domain = safeDomain(hit.sourceUrl ?? hit.sourceLocator);
  const typeLabel =
    ITEM_TYPE_LABELS[hit.primaryType as keyof typeof ITEM_TYPE_LABELS] ??
    hit.primaryType;

  const hasAssetThumb =
    (kind === "image" ||
      (kind === "webpage" && hit.assetPreview?.previewKind === "image")) &&
    Boolean(hit.assetPreview?.assetId);
  const hasSnapshotThumb = Boolean(hit.snapshotPreview?.snapshotId);
  const thumbUrl = hasAssetThumb
    ? buildAssetPreviewUrl(runtime, hit.itemId, hit.assetPreview!.assetId, {
        thumb: true,
        label: hit.assetPreview?.originalName || hit.title,
      })
    : hasSnapshotThumb
      ? buildSnapshotPreviewUrl(
          runtime,
          hit.itemId,
          hit.snapshotPreview!.snapshotId,
          {
            thumb: true,
            label: hit.title,
          },
        )
      : null;
  const modelSummary = kind === "model3d" ? hit.modelSummary ?? null : null;
  const folderSummary = kind === "folder" ? hit.folderSummary ?? null : null;
  const folderKindLabel = folderSummary
    ? (FOLDER_KIND_LABELS[folderSummary.folderKind] ?? folderSummary.folderKind)
    : null;
  const folderPathTail =
    kind === "folder"
      ? formatPathTail(hit.sourceLocation ?? hit.sourceLocator)
      : null;
  const safeSourceUrl =
    kind === "webpage" ? safeHttpUrl(hit.sourceUrl ?? hit.sourceLocator) : null;
  const isWebpageUrl = kind === "webpage" && Boolean(safeSourceUrl);

  // 右键快捷操作：密码 → 复制；本机文件/文件夹（文件夹来源、文件来源或非网页受管资产）→ 打开、定位；
  // 网页条目 → 打开网页、复制链接。
  const hasSecret = hit.hasSecret;
  const isLocalPath =
    kind !== "webpage" &&
    hit.sourceKind !== "url" &&
    (kind === "folder" ||
      hit.sourceKind === "file" ||
      hit.sourceKind === "folder" ||
      Boolean(hit.assetPreview?.assetId));
  const quickActionsAvailable =
    bridge !== undefined && (hasSecret || isLocalPath || isWebpageUrl);
  const showQuickActions = quickActionsOpen && quickActionsAvailable;

  const handleContextMenu = (event: MouseEvent<HTMLElement>) => {
    if (!quickActionsAvailable) {
      // 没有可用快捷操作（纯文本、网页等）：保留系统右键菜单。
      return;
    }
    event.preventDefault();
    onQuickActionsOpenChange?.(true);
  };

  // 键盘 →：焦点落在这张卡上时打开快捷操作面板（面板弹出即把焦点移入第一个按钮）。
  const handleKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "ArrowRight") {
      return;
    }
    if (event.ctrlKey || event.metaKey || event.altKey) {
      return;
    }
    if (!quickActionsAvailable || showQuickActions) {
      // 没有可用操作，或面板已经开着：保持原生行为。
      return;
    }
    const target = event.target;
    if (
      target instanceof HTMLElement &&
      target.closest("[data-hit-quick-actions]") !== null
    ) {
      // 焦点已在面板里：方向键归面板内部，不重复打开。
      return;
    }
    event.preventDefault();
    onQuickActionsOpenChange?.(true);
  };

  return (
    <article
      className={`hit-card is-${variant} ${meta.accentClass}${selected ? " is-selected" : ""}${cursor ? " is-active" : ""}${showQuickActions ? " is-quick-open" : ""}${showQuickActions && isWebpageUrl ? " is-quick-wide" : ""}`}
      data-presenter-kind={kind}
      data-hit-card={hit.itemId}
      onContextMenu={handleContextMenu}
      onKeyDown={handleKeyDown}
    >
      <button
        type="button"
        className="hit-card-trigger"
        onClick={() =>
          isFolderExpandable ? onToggleExpand?.(hit) : onSelect(hit)
        }
        onFocus={onFocusTrigger}
        tabIndex={active === undefined ? undefined : active ? 0 : -1}
        data-hit-nav={hit.itemId}
        aria-current={cursor ? "true" : undefined}
        aria-expanded={isFolderExpandable ? isExpanded : undefined}
        aria-controls={
          isFolderExpandable && isExpanded ? childrenRegionId : undefined
        }
        aria-label={
          isFolderExpandable
            ? t(
                isExpanded
                  ? "presenter.card.ariaFolderCollapse"
                  : "presenter.card.ariaFolderExpand",
                { badge: meta.badge, title: hit.title },
              )
            : t("presenter.card.ariaOpen", {
                badge: meta.badge,
                title: hit.title,
              })
        }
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
            <span className="hit-cover-badge">
              {folderKindLabel ?? meta.badge}
            </span>
            {folderSummary ? (
              <span className="hit-cover-size">
                {tPlural("presenter.folder.filesAndSize", folderSummary.totalFiles, {
                  size: formatAssetSize(folderSummary.totalBytes),
                })}
              </span>
            ) : modelSummary ? (
              <span className="hit-cover-size">
                {tPlural("presenter.model3d.faces", modelSummary.triangleCount, {
                  formatted: formatNumberForLocale(modelSummary.triangleCount, locale),
                })}
                {modelSummary.materialCount > 0
                  ? ` · ${tPlural("presenter.model3d.materials", modelSummary.materialCount)}`
                  : ""}
              </span>
            ) : hit.assetPreview ? (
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
            {kind === "folder" ? (
              folderKindLabel ? (
                <span className="hit-folder-kind-badge">{folderKindLabel}</span>
              ) : (
                <span className="hit-folder-analyzing">
                  <span className="folder-status-dot is-analyzing" aria-hidden="true" />
                  {t("presenter.card.analyzing")}
                </span>
              )
            ) : null}
            {kind === "model3d" ? (
              modelSummary ? (
                <span className="hit-folder-kind-badge">
                  {modelSummary.modelFormat}
                  {modelSummary.triangleCount > 0
                    ? ` · ${tPlural("presenter.model3d.faces", modelSummary.triangleCount, {
                        formatted: formatNumberForLocale(
                          modelSummary.triangleCount,
                          locale,
                        ),
                      })}`
                    : modelSummary.boneCount > 0
                      ? ` · ${tPlural("presenter.model3d.bones", modelSummary.boneCount)}`
                      : ""}
                </span>
              ) : !hasSnapshotThumb ? (
                <span className="hit-folder-analyzing">
                  <span className="folder-status-dot is-analyzing" aria-hidden="true" />
                  {t("presenter.card.snapshotGenerating")}
                </span>
              ) : null
            ) : null}
            <span className={`hit-channel-badge is-${channel.tone}`}>
              {channel.label}
            </span>
            {domain ? <span className="hit-domain">{domain}</span> : null}
            {!domain && folderPathTail ? (
              <span
                className="hit-domain hit-folder-path"
                title={hit.sourceLocation ?? hit.sourceLocator ?? undefined}
              >
                {folderPathTail}
              </span>
            ) : null}
            {!domain && !folderPathTail && hit.assetPreview ? (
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
                {hit.snippet || t("presenter.card.secretFallback")}
              </span>
            </div>
          ) : (
            <>
              <p className="hit-card-snippet">
                {folderSummary?.overview ||
                  hit.snippet ||
                  (kind === "webpage" ? hit.summary?.trim() : null) ||
                  t("presenter.card.snippetFallback", { type: typeLabel })}
              </p>
              {kind === "webpage" &&
              hit.summary?.trim() &&
              hit.snippet.trim() &&
              hit.summary.trim() !== hit.snippet.trim() ? (
                <p className="hit-card-summary">{hit.summary.trim()}</p>
              ) : null}
            </>
          )}

          {kind === "folder" && folderSummary ? (
            <div className="hit-folder-metrics">
              <span className="hit-folder-scale">
                {t("presenter.folder.scaleSummary", {
                  files: tPlural("presenter.folder.filesCount", folderSummary.totalFiles),
                  dirs: tPlural("presenter.folder.dirsCount", folderSummary.totalDirs),
                  size: formatAssetSize(folderSummary.totalBytes),
                })}
              </span>
              <FolderCompositionBar breakdown={folderSummary.formatBreakdown} />
            </div>
          ) : null}
        </div>
      </button>

      {!hasSecret && hit.linkedWebpages && hit.linkedWebpages.length > 0 ? (
        <LinkedWebpagesList
          links={hit.linkedWebpages}
          runtime={runtime}
          variant="card"
          onOpenItem={onOpenLinkedItem}
          onOpenUrl={
            bridge
              ? (itemId) => void bridge.openItemUrl({ itemId })
              : undefined
          }
        />
      ) : null}

      {/* 详情按钮始终存在，与主按钮、标签、重新分析按钮是并列的交互元素（不嵌套 button）。 */}
      <div className="hit-card-footer">
        <div className="hit-card-footer-meta">
          {hit.category ? (
            <button
              type="button"
              className="hit-meta-chip is-category"
              onClick={() => onFilterCategory?.(hit.category!)}
            >
              {displayCategory(hit.category, locale)}
            </button>
          ) : null}
          {hit.tags.slice(0, 5).map((tag) => (
            <button
              key={tag}
              type="button"
              className="hit-meta-chip"
              onClick={() => onFilterTag?.(tag)}
            >
              #{displayTag(tag, locale)}
            </button>
          ))}
        </div>
        <div className="hit-card-footer-actions">
          {isWebpageUrl && safeSourceUrl ? (
            bridge ? (
              <button
                type="button"
                className="hit-jump-btn"
                aria-label={t("presenter.card.openOriginalWebpageAria", {
                  title: hit.title,
                })}
                onClick={() => void bridge.openItemUrl({ itemId: hit.itemId })}
              >
                {t("presenter.card.openWebpage")}
              </button>
            ) : (
              <a
                href={safeSourceUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="hit-jump-btn"
                aria-label={t("presenter.card.openOriginalWebpageAria", {
                  title: hit.title,
                })}
              >
                {t("presenter.card.openWebpage")}
              </a>
            )
          ) : null}
          <button
            type="button"
            className="hit-detail-btn"
            aria-label={t("presenter.card.viewDetailsAria", {
              title: hit.title,
            })}
            onClick={() => (onOpenDetails ?? onSelect)(hit)}
          >
            {t("presenter.card.viewDetails")}
          </button>
          {resolvedReanalyze.trigger ? (
            <ReanalyzeButton
              itemTitle={hit.title}
              entry={effectiveReanalyzeEntry}
              variant="pill"
              className="hit-reanalyze-btn"
              onClick={() => resolvedReanalyze.trigger?.(hit.itemId)}
            />
          ) : null}
        </div>
      </div>
      <ReanalyzeFeedback
        entry={effectiveReanalyzeEntry}
        className="hit-card-reanalyze-error"
      />

      {showQuickActions && bridge ? (
        <ItemQuickActions
          itemId={hit.itemId}
          title={hit.title}
          hasSecret={hasSecret}
          isLocalPath={isLocalPath}
          sourceUrl={isWebpageUrl ? safeSourceUrl : undefined}
          bridge={bridge}
          onClose={() => onQuickActionsOpenChange?.(false)}
        />
      ) : null}
    </article>
  );
}
