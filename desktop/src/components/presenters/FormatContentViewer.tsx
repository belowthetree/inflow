import { useEffect, useMemo, useState } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type { AgentCitation, LibraryItem, BridgeRuntime } from "../../bridge/types";
import { formatDateTimeForLocale, formatNumberForLocale, useI18n } from "../../i18n";
import {
  buildAssetPreviewUrl,
  buildSnapshotPreviewUrl,
  formatAssetSize,
} from "../../lib/assetUrl";
import { isMacOS } from "../../lib/platform";
import { FolderContentViewer } from "./FolderContentViewer";
import { getPresenterMeta, PresenterIcon } from "./formatRegistry";
import { SafeMarkdown } from "./SafeMarkdown";

/** macOS WKWebView 内嵌 Blob PDF 预览大小上限（32 MB），超出时改为系统默认程序预览。 */
const MACOS_INLINE_PDF_MAX_BYTES = 32 * 1024 * 1024;

type MacosPdfPreviewState =
  | { status: "idle"; blobUrl: null }
  | { status: "loading"; blobUrl: null }
  | { status: "ready"; blobUrl: string }
  | { status: "too_large"; blobUrl: null }
  | { status: "error"; blobUrl: null };

export interface FormatContentViewerProps {
  item: LibraryItem;
  runtime: BridgeRuntime;
  bridge?: DesktopBridge;
  onOpenItem?: (itemId: string) => void;
  onItemUpdated?: (item: LibraryItem) => void;
  onJobsMutated?: () => void;
}

function tryParseJson(content: string): { ok: true; value: unknown } | { ok: false } {
  const trimmed = content.trim();
  if (!trimmed || (!trimmed.startsWith("{") && !trimmed.startsWith("["))) {
    return { ok: false };
  }
  try {
    return { ok: true, value: JSON.parse(trimmed) };
  } catch {
    return { ok: false };
  }
}

function parseTabularLines(content: string): string[][] | null {
  const lines = content
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  if (lines.length < 2) {
    return null;
  }
  const delimiter = lines[0].includes("\t")
    ? "\t"
    : lines[0].includes(",")
      ? ","
      : null;
  if (!delimiter) {
    return null;
  }
  const rows = lines.slice(0, 80).map((line) =>
    line.split(delimiter).map((cell) => cell.trim().replace(/^"|"$/g, "")),
  );
  if (rows[0].length < 2) {
    return null;
  }
  return rows;
}

function safeHostname(url?: string): string | null {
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

function JsonNode({
  name,
  value,
  depth = 0,
}: {
  name?: string;
  value: unknown;
  depth?: number;
}) {
  const { tPlural } = useI18n();
  const [open, setOpen] = useState(depth < 2);

  if (value === null || typeof value !== "object") {
    const typeClass =
      value === null
        ? "json-null"
        : typeof value === "string"
          ? "json-string"
          : typeof value === "number"
            ? "json-number"
            : "json-bool";
    return (
      <div className="json-leaf">
        {name !== undefined ? <span className="json-key">{name}: </span> : null}
        <span className={typeClass}>
          {typeof value === "string" ? `"${value}"` : String(value)}
        </span>
      </div>
    );
  }

  const isArray = Array.isArray(value);
  const entries = isArray
    ? value.map((item, idx) => [String(idx), item] as const)
    : Object.entries(value as Record<string, unknown>);

  return (
    <div className="json-branch">
      <button
        type="button"
        className="json-toggle"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
      >
        <span className="json-caret" aria-hidden="true">
          {open ? "▾" : "▸"}
        </span>
        {name !== undefined ? <span className="json-key">{name}: </span> : null}
        <span className="json-meta">
          {isArray ? `Array(${entries.length})` : `Object(${entries.length})`}
        </span>
      </button>
      {open ? (
        <div className="json-children">
          {entries.slice(0, 100).map(([k, v]) => (
            <JsonNode key={k} name={k} value={v} depth={depth + 1} />
          ))}
          {entries.length > 100 ? (
            <div className="json-meta">
              {tPlural("presenter.viewer.json.collapsed", entries.length - 100)}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

/**
 * 判断条目是否具备由 `FormatContentViewer` 接管的富文本/专属正文视图。
 * 供 `LibraryPage` 分栏与 `ItemDetailModal` 共用，避免正文重复渲染两份。
 */
export function hasRichBodyViewer(item: LibraryItem): boolean {
  if (item.hasSecret) {
    return false;
  }
  const format = item.format?.toLowerCase() ?? "";
  return (
    item.primaryType === "email" ||
    Boolean(item.digestMeta) ||
    item.primaryType === "webpage" ||
    (item.primaryType !== "image" && item.source.kind === "url") ||
    (format === "markdown" && item.content.trim().length > 0)
  );
}

/**
 * 多格式受控预览器：根据 `hasSecret`、`assetPreview.previewKind`、`format`
 * 与 `primaryType` 提供专属展示视图。
 *
 * 安全不变量：
 * - 密码条目（`hasSecret=true`）绝不渲染明文，只展示保险箱提示；
 * - 本机资产仅经 `buildAssetPreviewUrl`（`inflow-asset://`）读取，且绝不注入未转义 HTML。
 */
export function FormatContentViewer({
  item,
  runtime,
  bridge,
  onOpenItem,
  onItemUpdated,
  onJobsMutated,
}: FormatContentViewerProps) {
  const { t, tPlural, locale } = useI18n();
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [webpageLightboxIndex, setWebpageLightboxIndex] = useState<number | null>(
    null,
  );
  const [copyState, setCopyState] = useState<
    "idle" | "unavailable" | "copied" | "failed"
  >("idle");
  const [pdfMode, setPdfMode] = useState<"text" | "embed">("text");
  const [pdfPreviewState, setPdfPreviewState] = useState<MacosPdfPreviewState>({
    status: "idle",
    blobUrl: null,
  });
  const [pdfOpenError, setPdfOpenError] = useState<string | null>(null);
  const [modelViewRole, setModelViewRole] = useState<"primary" | "contact_sheet">("primary");
  const [rawMode, setRawMode] = useState(false);

  const isWebpageItem =
    !item.hasSecret &&
    (item.primaryType === "webpage" ||
      (item.primaryType !== "image" && item.source.kind === "url"));
  const webpageGallery = useMemo(() => {
    if (!isWebpageItem) {
      return [];
    }
    if (item.mediaAssets && item.mediaAssets.length > 0) {
      return item.mediaAssets.filter((entry) => entry.previewKind === "image");
    }
    if (item.assetPreview && item.assetPreview.previewKind === "image") {
      return [item.assetPreview];
    }
    return [];
  }, [isWebpageItem, item.assetPreview, item.mediaAssets]);

  useEffect(() => {
    setPdfMode("text");
    setPdfOpenError(null);
    setModelViewRole("primary");
    setLightboxOpen(false);
    setWebpageLightboxIndex(null);
    setCopyState("idle");
  }, [item.id]);

  useEffect(() => {
    if (!lightboxOpen && webpageLightboxIndex === null) {
      return;
    }
    const handleKey = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) {
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setLightboxOpen(false);
        setWebpageLightboxIndex(null);
        return;
      }
      if (webpageLightboxIndex !== null && webpageGallery.length > 1) {
        if (event.key === "ArrowLeft") {
          event.preventDefault();
          event.stopPropagation();
          setWebpageLightboxIndex((current) =>
            current === null
              ? 0
              : (current - 1 + webpageGallery.length) % webpageGallery.length,
          );
        } else if (event.key === "ArrowRight") {
          event.preventDefault();
          event.stopPropagation();
          setWebpageLightboxIndex((current) =>
            current === null ? 0 : (current + 1) % webpageGallery.length,
          );
        }
      }
    };
    window.addEventListener("keydown", handleKey, true);
    return () => {
      window.removeEventListener("keydown", handleKey, true);
    };
  }, [lightboxOpen, webpageGallery.length, webpageLightboxIndex]);

  const asset = item.assetPreview;
  const previewKind = asset?.previewKind;
  const format = item.format?.toLowerCase() ?? "";
  const macos = isMacOS();
  const isPdfAsset = Boolean(!item.hasSecret && asset && previewKind === "pdf");
  const pdfUrl = isPdfAsset
    ? buildAssetPreviewUrl(runtime, item.id, asset!.assetId)
    : null;

  useEffect(() => {
    if (
      !macos ||
      !isPdfAsset ||
      pdfMode !== "embed" ||
      runtime !== "tauri" ||
      !pdfUrl
    ) {
      setPdfPreviewState({ status: "idle", blobUrl: null });
      return;
    }
    if ((asset?.sizeBytes ?? 0) > MACOS_INLINE_PDF_MAX_BYTES) {
      setPdfPreviewState({ status: "too_large", blobUrl: null });
      return;
    }

    const controller = new AbortController();
    let createdUrl: string | null = null;
    let active = true;
    setPdfPreviewState({ status: "loading", blobUrl: null });

    void fetch(pdfUrl, { signal: controller.signal })
      .then((response) => {
        if (!response.ok) {
          throw new Error(`HTTP ${response.status}`);
        }
        return response.blob();
      })
      .then((blob) => {
        if (!active) {
          return;
        }
        const pdfBlob =
          blob.type === "application/pdf"
            ? blob
            : new Blob([blob], { type: "application/pdf" });
        createdUrl = URL.createObjectURL(pdfBlob);
        setPdfPreviewState({ status: "ready", blobUrl: createdUrl });
      })
      .catch(() => {
        if (active && !controller.signal.aborted) {
          setPdfPreviewState({ status: "error", blobUrl: null });
        }
      });

    return () => {
      active = false;
      controller.abort();
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [asset?.sizeBytes, isPdfAsset, macos, pdfMode, pdfUrl, runtime]);

  const handleOpenPdfWithDefaultApp = () => {
    if (!bridge) {
      return;
    }
    setPdfOpenError(null);
    void bridge.openItemWithDefaultApp({ itemId: item.id }).catch((err) => {
      setPdfOpenError(
        err instanceof Error && err.message
          ? err.message
          : t("presenter.viewer.pdf.openError"),
      );
    });
  };

  const parsedJson = useMemo(() => {
    if (format === "json" || item.content.trim().startsWith("{") || item.content.trim().startsWith("[")) {
      return tryParseJson(item.content);
    }
    return { ok: false as const };
  }, [format, item.content]);

  const parsedTable = useMemo(() => {
    if (format === "excel") {
      return parseTabularLines(item.content);
    }
    return null;
  }, [format, item.content]);

  // 1. 密码保险箱条目：仅提示安全隔离状态，解密由 ItemDetail 的 SecretSection 独占负责。
  if (item.hasSecret) {
    return (
      <section
        className="format-viewer format-viewer-secret"
        aria-label={t("presenter.viewer.secret.aria")}
      >
        <div className="format-secret-banner">
          <span className="format-secret-icon" aria-hidden="true">
            <PresenterIcon meta={getPresenterMeta("secret")} />
          </span>
          <div>
            <strong>{t("presenter.viewer.secret.title")}</strong>
            <p>{t("presenter.viewer.secret.body")}</p>
          </div>
        </div>
      </section>
    );
  }

  // 1.5. 文件夹专属查看器：本机路径健康态、代表性图片预览、规模分析报告与懒加载目录树。
  if (
    bridge &&
    (item.primaryType === "folder" ||
      format === "folder" ||
      item.source.kind === "folder")
  ) {
    return (
      <FolderContentViewer
        bridge={bridge}
        item={item}
        runtime={runtime}
        onOpenItem={onOpenItem}
        onItemUpdated={onItemUpdated}
        onJobsMutated={onJobsMutated}
      />
    );
  }

  // 1.6. 邮件专属查看器：结构化信封元信息 + 拦截远程图片的安全 Markdown 正文 + 附件清单。
  if (item.primaryType === "email") {
    const meta = item.emailMeta;
    const renderSkippedBadge = (reason: string) => {
      switch (reason) {
        case "policy_ignore":
          return t("presenter.viewer.email.attachmentSkipped.policy_ignore");
        case "inline_skipped":
          return t("presenter.viewer.email.attachmentSkipped.inline_skipped");
        case "too_large":
          return t("presenter.viewer.email.attachmentSkipped.too_large");
        case "unsupported_type":
          return t("presenter.viewer.email.attachmentSkipped.unsupported_type");
        case "count_limit":
          return t("presenter.viewer.email.attachmentSkipped.count_limit");
        default:
          return reason;
      }
    };
    return (
      <section
        className="format-viewer format-viewer-email"
        aria-label={t("presenter.viewer.email.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.email.badge")}
          </span>
          {meta?.mailbox ? (
            <span className="format-domain-chip">
              {t("presenter.viewer.email.mailbox", { mailbox: meta.mailbox })}
            </span>
          ) : null}
          {meta?.subscriptionName ? (
            <span className="format-domain-chip">
              {t("presenter.viewer.email.subscription", {
                name: meta.subscriptionName,
              })}
            </span>
          ) : null}
        </div>

        {meta &&
        (meta.from ||
          meta.to.length > 0 ||
          meta.cc.length > 0 ||
          meta.date) ? (
          <dl className="format-email-headers" data-testid="email-headers">
            {meta.from ? (
              <div className="format-email-header-row">
                <dt>{t("presenter.viewer.email.from")}</dt>
                <dd>{meta.from}</dd>
              </div>
            ) : null}
            {meta.to.length > 0 ? (
              <div className="format-email-header-row">
                <dt>{t("presenter.viewer.email.to")}</dt>
                <dd>{meta.to.join(", ")}</dd>
              </div>
            ) : null}
            {meta.cc.length > 0 ? (
              <div className="format-email-header-row">
                <dt>{t("presenter.viewer.email.cc")}</dt>
                <dd>{meta.cc.join(", ")}</dd>
              </div>
            ) : null}
            {meta.date ? (
              <div className="format-email-header-row">
                <dt>{t("presenter.viewer.email.date")}</dt>
                <dd>{formatDateTimeForLocale(meta.date, locale, meta.date)}</dd>
              </div>
            ) : null}
          </dl>
        ) : null}

        <p className="format-email-privacy-note">
          {t("presenter.viewer.email.remoteImagesBlocked")}
        </p>

        {item.content.trim() ? (
          <SafeMarkdown text={item.content} />
        ) : (
          <p className="format-email-empty">
            {t("presenter.viewer.email.emptyBody")}
          </p>
        )}

        {meta && meta.attachments.length > 0 ? (
          <div className="format-email-attachments" data-testid="email-attachments">
            <h4>
              {t("presenter.viewer.email.attachmentsTitle", {
                count: meta.attachments.length,
              })}
            </h4>
            <ul className="format-email-attachment-list">
              {meta.attachments.map((att, idx) => (
                <li
                  key={`${att.filename}-${idx}`}
                  className="format-email-attachment-row"
                >
                  <div className="format-email-attachment-info">
                    <span className="format-email-attachment-name">
                      {att.filename}
                    </span>
                    <span className="format-email-attachment-meta">
                      {att.mimeType} · {formatAssetSize(att.sizeBytes)}
                    </span>
                  </div>
                  {att.savedItemId && onOpenItem ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      onClick={() => onOpenItem(att.savedItemId!)}
                    >
                      {t("presenter.viewer.email.openAttachment")}
                    </button>
                  ) : att.skippedReason ? (
                    <span className="format-email-attachment-status">
                      {renderSkippedBadge(att.skippedReason)}
                    </span>
                  ) : null}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </section>
    );
  }

  // 1.7. 定期订阅简报：展示简报元信息、点击可跳转的可信引用与溯源清单。
  if (item.digestMeta) {
    const digestMeta = item.digestMeta;
    const digestCitations: AgentCitation[] = digestMeta.citations.map((c) => ({
      index: c.index,
      itemId: c.itemId,
      documentId: "",
      chunkId: "",
      title: c.title,
      sourceLocator: c.sourceUrl ?? null,
      snippet: c.subscriptionName,
    }));
    const cadenceLabel =
      digestMeta.cadence === "weekly"
        ? t("presenter.viewer.digest.cadence.weekly")
        : t("presenter.viewer.digest.cadence.daily");
    const modeLabel =
      digestMeta.generationMode === "llm"
        ? digestMeta.modelId
          ? t("presenter.viewer.digest.mode.llm", { model: digestMeta.modelId })
          : t("presenter.viewer.digest.mode.llmNoModel")
        : t("presenter.viewer.digest.mode.localExtractive");
    const windowStartLabel = formatDateTimeForLocale(
      digestMeta.windowStartAt,
      locale,
      digestMeta.windowStartAt,
    );
    const windowEndLabel = formatDateTimeForLocale(
      digestMeta.windowEndAt,
      locale,
      digestMeta.windowEndAt,
    );

    return (
      <section
        className="format-viewer format-viewer-digest"
        aria-label={t("presenter.viewer.digest.aria")}
      >
        <div className="format-digest-header">
          <div className="format-digest-badges">
            <span className="format-viewer-badge">
              {t("presenter.viewer.digest.badge")}
            </span>
            <span className="pill">{digestMeta.digestName}</span>
            <span className="pill">{cadenceLabel}</span>
            <span className="pill">{modeLabel}</span>
          </div>
          <p className="format-digest-meta-line">
            <span>
              {t("presenter.viewer.digest.window", {
                start: windowStartLabel,
                end: windowEndLabel,
              })}
            </span>
            {" · "}
            <span>
              {t("presenter.viewer.digest.counts", {
                sources: formatNumberForLocale(
                  digestMeta.sourceItemCount,
                  locale,
                ),
                cited: formatNumberForLocale(digestMeta.citedItemCount, locale),
              })}
            </span>
          </p>
          {digestMeta.excludedPrivateCount > 0 ? (
            <p className="format-digest-privacy-pill" role="note">
              {t("presenter.viewer.digest.excludedPrivate", {
                count: formatNumberForLocale(
                  digestMeta.excludedPrivateCount,
                  locale,
                ),
              })}
            </p>
          ) : null}
        </div>

        <div className="format-digest-body">
          <SafeMarkdown
            text={item.content}
            citations={digestCitations}
            onOpenCitation={onOpenItem}
          />
        </div>

        {digestMeta.citations.length > 0 ? (
          <div className="format-digest-sources">
            <h4>{t("presenter.viewer.digest.sourcesHeading")}</h4>
            <ul className="format-digest-sources-list">
              {digestMeta.citations.map((citation) => (
                <li
                  key={`${citation.index}-${citation.itemId}`}
                  className="format-digest-source-item"
                >
                  <div className="format-digest-source-info">
                    <span className="format-digest-source-title">
                      [{citation.index}] {citation.title}
                    </span>
                    <span className="format-digest-source-sub">
                      {citation.subscriptionName}
                      {citation.publishedAt
                        ? ` · ${formatDateTimeForLocale(citation.publishedAt, locale, citation.publishedAt)}`
                        : ""}
                    </span>
                  </div>
                  {onOpenItem ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      onClick={() => onOpenItem(citation.itemId)}
                    >
                      {t("presenter.viewer.digest.openSource")}
                    </button>
                  ) : null}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </section>
    );
  }

  // 1.8. 3D 模型专属查看器：离屏渲染快照画布（主视角 / 四视图切换 + Lightbox）与 4 格拓扑指标。
  const isModel3d =
    previewKind === "model3d" ||
    format === "model_3d" ||
    item.primaryType === "model_3d" ||
    Boolean(item.modelSummary && item.snapshotPreview);
  if (isModel3d) {
    const snapshots = item.snapshots ?? (item.snapshotPreview ? [item.snapshotPreview] : []);
    const primarySnap =
      snapshots.find((snap) => snap.role === "primary") ?? item.snapshotPreview ?? snapshots[0] ?? null;
    const sheetSnap = snapshots.find((snap) => snap.role === "contact_sheet") ?? null;
    const activeSnap =
      modelViewRole === "contact_sheet" && sheetSnap ? sheetSnap : primarySnap;
    const snapshotUrl = activeSnap
      ? buildSnapshotPreviewUrl(runtime, item.id, activeSnap.snapshotId, {
          label: item.title,
        })
      : null;
    const summary = item.modelSummary ?? null;
    const dimsText = summary?.dimensions
      ? `${summary.dimensions[0]} × ${summary.dimensions[1]} × ${summary.dimensions[2]} m`
      : "—";

    return (
      <section
        className="format-viewer format-viewer-model3d"
        aria-label={t("presenter.viewer.model3d.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {summary?.modelFormat || t("type.model_3d")}
          </span>
          {asset ? (
            <span className="format-viewer-meta">
              {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
            </span>
          ) : null}
          {sheetSnap ? (
            <div
              className="format-mode-pills"
              role="group"
              aria-label={t("presenter.viewer.model3d.viewsAria")}
            >
              <button
                type="button"
                className={`format-pill${modelViewRole === "primary" ? " is-active" : ""}`}
                onClick={() => setModelViewRole("primary")}
              >
                {t("presenter.viewer.model3d.primaryView")}
              </button>
              <button
                type="button"
                className={`format-pill${modelViewRole === "contact_sheet" ? " is-active" : ""}`}
                onClick={() => setModelViewRole("contact_sheet")}
              >
                {t("presenter.viewer.model3d.contactSheet")}
              </button>
            </div>
          ) : null}
          {snapshotUrl ? (
            <button
              type="button"
              className="ghost-button compact-btn"
              onClick={() => setLightboxOpen(true)}
            >
              {t("presenter.viewer.zoomIn")}
            </button>
          ) : null}
        </div>

        {snapshotUrl && activeSnap ? (
          <button
            type="button"
            className="format-image-stage format-model3d-stage"
            onClick={() => setLightboxOpen(true)}
            aria-label={t("presenter.viewer.model3d.zoomAria")}
          >
            <img
              src={snapshotUrl}
              alt={t("presenter.viewer.model3d.snapshotAlt", { title: item.title })}
              className="format-image-preview format-model3d-preview"
              loading="lazy"
            />
          </button>
        ) : (
          <div className="model3d-stage-empty">
            <span className="model3d-empty-icon" aria-hidden="true">
              <PresenterIcon meta={getPresenterMeta("model3d")} />
            </span>
            <p>{t("presenter.viewer.model3d.empty")}</p>
          </div>
        )}

        {summary ? (
          <div
            className="model3d-metrics-grid"
            aria-label={t("presenter.viewer.model3d.metricsAria")}
          >
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">
                {t("presenter.viewer.model3d.topology")}
              </span>
              <strong>
                {tPlural("presenter.model3d.faces", summary.triangleCount, {
                  formatted: formatNumberForLocale(summary.triangleCount, locale),
                })}
              </strong>
              <span className="model3d-metric-sub">
                {tPlural("presenter.model3d.meshes", summary.meshCount)} ·{" "}
                {tPlural("presenter.model3d.vertices", summary.vertexCount, {
                  formatted: formatNumberForLocale(summary.vertexCount, locale),
                })}
              </span>
            </div>
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">
                {t("presenter.viewer.model3d.materialsHeading")}
              </span>
              <strong>
                {tPlural("presenter.model3d.materials", summary.materialCount)}
              </strong>
              <span className="model3d-metric-sub">
                {tPlural(
                  "presenter.viewer.model3d.embeddedTextures",
                  summary.textureCount,
                  {
                    embedded: summary.embeddedTextureCount,
                    total: summary.textureCount,
                  },
                )}
              </span>
            </div>
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">
                {t("presenter.viewer.model3d.rigHeading")}
              </span>
              <strong>
                {tPlural("presenter.viewer.model3d.animations", summary.animationCount)}
              </strong>
              <span className="model3d-metric-sub">
                {tPlural("presenter.viewer.model3d.boneNodes", summary.boneCount)}
              </span>
            </div>
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">
                {t("presenter.viewer.model3d.bounds")}
              </span>
              <strong>{dimsText}</strong>
              <span className="model3d-metric-sub">
                {summary.generator ||
                  summary.renderer ||
                  t("presenter.viewer.model3d.yupNormalized")}
              </span>
            </div>
          </div>
        ) : null}

        {lightboxOpen && snapshotUrl ? (
          <div
            className="format-lightbox-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={t("presenter.viewer.model3d.lightboxAria", {
              title: item.title,
            })}
            onClick={() => setLightboxOpen(false)}
          >
            <div
              className="format-lightbox-content"
              onClick={(event) => event.stopPropagation()}
            >
              <div className="format-lightbox-bar">
                <strong>
                  {item.title} ·{" "}
                  {modelViewRole === "contact_sheet"
                    ? t("presenter.viewer.model3d.contactSheetSnapshot")
                    : t("presenter.viewer.model3d.primarySnapshot")}
                </strong>
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => setLightboxOpen(false)}
                >
                  {t("presenter.action.close")}
                </button>
              </div>
              <img src={snapshotUrl} alt={item.title} className="format-lightbox-img" />
            </div>
          </div>
        ) : null}
      </section>
    );
  }

  // 1.7. 网页快照预览：必须在单一图片资产分支之前，以免有封面图的网页退化为纯图片查看器。
  if (isWebpageItem) {
    const safeUrl = safeHttpUrl(item.source.location);
    const domain = safeHostname(safeUrl ?? item.source.location);
    const summaryText = item.summary?.trim() ?? "";
    const activeLightboxAsset =
      webpageLightboxIndex !== null
        ? (webpageGallery[webpageLightboxIndex] ?? null)
        : null;

    const handleCopyUrl = async () => {
      if (!safeUrl) return;
      const clipboard = navigator.clipboard;
      if (!clipboard || typeof clipboard.writeText !== "function") {
        setCopyState("unavailable");
        return;
      }
      try {
        await clipboard.writeText(safeUrl);
        setCopyState("copied");
      } catch {
        setCopyState("failed");
      }
    };
    const copyHint =
      copyState === "copied"
        ? t("presenter.viewer.webpage.linkCopied")
        : copyState === "unavailable"
          ? t("presenter.viewer.webpage.clipboardUnavailable")
          : copyState === "failed"
            ? t("presenter.viewer.webpage.copyFailed")
            : null;
    const activeLightboxName = activeLightboxAsset
      ? activeLightboxAsset.originalName || item.title
      : "";

    return (
      <section
        className="format-viewer format-viewer-webpage"
        aria-label={t("presenter.viewer.webpage.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.webpage.badge")}
          </span>
          {domain ? (
            <span className="format-domain-chip" title={safeUrl ?? undefined}>
              {domain}
            </span>
          ) : null}
          <div className="format-webpage-actions">
            {safeUrl ? (
              bridge ? (
                <button
                  type="button"
                  className="primary-button primary-button-small"
                  onClick={() => void bridge.openItemUrl({ itemId: item.id })}
                >
                  {t("presenter.viewer.webpage.openOriginal")}
                </button>
              ) : (
                <a
                  href={safeUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="primary-button primary-button-small"
                >
                  {t("presenter.viewer.webpage.openOriginal")}
                </a>
              )
            ) : null}
            {safeUrl ? (
              <button
                type="button"
                className="ghost-button compact-btn"
                onClick={() => void handleCopyUrl()}
              >
                {t("presenter.viewer.webpage.copyLink")}
              </button>
            ) : null}
            {copyHint ? (
              <span className="format-copy-hint" role="status">
                {copyHint}
              </span>
            ) : null}
          </div>
        </div>

        {summaryText ? (
          <div
            className="format-webpage-summary"
            aria-label={t("presenter.viewer.webpage.summaryAria")}
          >
            <span className="format-webpage-summary-label">
              {t("presenter.viewer.webpage.summaryLabel")}
            </span>
            <p>{summaryText}</p>
          </div>
        ) : null}

        {webpageGallery.length > 0 ? (
          <div
            className="format-webpage-gallery"
            aria-label={t("presenter.viewer.webpage.galleryAria")}
          >
            {webpageGallery.map((img, index) => {
              const thumbSrc = buildAssetPreviewUrl(
                runtime,
                item.id,
                img.assetId,
                { thumb: true, label: img.originalName || item.title },
              );
              return (
                <button
                  key={img.assetId}
                  type="button"
                  className="format-webpage-thumb"
                  aria-label={t("presenter.viewer.webpage.viewImageAria", {
                    index: index + 1,
                    name: img.originalName || item.title,
                  })}
                  onClick={() => setWebpageLightboxIndex(index)}
                >
                  <img
                    src={thumbSrc}
                    alt={img.originalName || item.title}
                    loading="lazy"
                  />
                </button>
              );
            })}
          </div>
        ) : null}

        {item.content.trim() ? (
          <SafeMarkdown text={item.content} />
        ) : (
          <p className="format-mock-media-note">
            {t("presenter.viewer.webpage.emptyBody")}
          </p>
        )}

        {activeLightboxAsset && webpageLightboxIndex !== null ? (
          <div
            className="format-lightbox-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={t("presenter.viewer.webpage.lightboxAria", {
              name: activeLightboxName,
            })}
            onClick={() => setWebpageLightboxIndex(null)}
          >
            <div
              className="format-lightbox-content"
              onClick={(event) => event.stopPropagation()}
            >
              <div className="format-lightbox-bar">
                <strong>
                  {webpageGallery.length > 1
                    ? t("presenter.viewer.webpage.lightboxTitleWithCount", {
                        name: activeLightboxName,
                        current: webpageLightboxIndex + 1,
                        total: webpageGallery.length,
                      })
                    : activeLightboxName}
                </strong>
                <div className="format-lightbox-controls">
                  {webpageGallery.length > 1 ? (
                    <>
                      <button
                        type="button"
                        className="ghost-button compact-btn"
                        aria-label={t("presenter.viewer.webpage.prevImageAria")}
                        onClick={() =>
                          setWebpageLightboxIndex(
                            (webpageLightboxIndex - 1 + webpageGallery.length) %
                              webpageGallery.length,
                          )
                        }
                      >
                        {t("presenter.viewer.webpage.prevImage")}
                      </button>
                      <button
                        type="button"
                        className="ghost-button compact-btn"
                        aria-label={t("presenter.viewer.webpage.nextImageAria")}
                        onClick={() =>
                          setWebpageLightboxIndex(
                            (webpageLightboxIndex + 1) % webpageGallery.length,
                          )
                        }
                      >
                        {t("presenter.viewer.webpage.nextImage")}
                      </button>
                    </>
                  ) : null}
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    onClick={() => setWebpageLightboxIndex(null)}
                  >
                    {t("presenter.action.close")}
                  </button>
                </div>
              </div>
              <img
                src={buildAssetPreviewUrl(
                  runtime,
                  item.id,
                  activeLightboxAsset.assetId,
                  { label: activeLightboxAsset.originalName || item.title },
                )}
                alt={activeLightboxAsset.originalName || item.title}
                className="format-lightbox-img"
              />
            </div>
          </div>
        ) : null}
      </section>
    );
  }

  // 2. 图片资产预览 + Lightbox
  if (asset && previewKind === "image") {
    const previewUrl = buildAssetPreviewUrl(runtime, item.id, asset.assetId, {
      label: asset.originalName || item.title,
    });
    return (
      <section
        className="format-viewer format-viewer-media"
        aria-label={t("presenter.viewer.image.preview")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.image.badge")}
          </span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setLightboxOpen(true)}
          >
            {t("presenter.viewer.zoomIn")}
          </button>
        </div>
        <button
          type="button"
          className="format-image-stage"
          onClick={() => setLightboxOpen(true)}
          aria-label={t("presenter.viewer.image.zoomAria")}
        >
          <img
            src={previewUrl}
            alt={item.title}
            className="format-image-preview"
            loading="lazy"
          />
        </button>
        {lightboxOpen ? (
          <div
            className="format-lightbox-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={t("presenter.viewer.image.lightboxAria", {
              name: item.title,
            })}
            onClick={() => setLightboxOpen(false)}
          >
            <div
              className="format-lightbox-content"
              onClick={(event) => event.stopPropagation()}
            >
              <div className="format-lightbox-bar">
                <strong>{asset.originalName || item.title}</strong>
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => setLightboxOpen(false)}
                >
                  {t("presenter.action.close")}
                </button>
              </div>
              <img src={previewUrl} alt={item.title} className="format-lightbox-img" />
            </div>
          </div>
        ) : null}
      </section>
    );
  }

  // 3. 音频播放 + 转写
  if (asset && previewKind === "audio") {
    const mediaUrl = buildAssetPreviewUrl(runtime, item.id, asset.assetId);
    return (
      <section
        className="format-viewer format-viewer-media"
        aria-label={t("presenter.viewer.audio.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.audio.badge")}
          </span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
        </div>
        {runtime === "tauri" ? (
          <audio controls preload="metadata" src={mediaUrl} className="format-audio-player" />
        ) : (
          <p className="format-mock-media-note">
            {t("presenter.viewer.audio.mockNote")}
          </p>
        )}
      </section>
    );
  }

  // 4. 视频播放 + 转写
  if (asset && previewKind === "video") {
    const mediaUrl = buildAssetPreviewUrl(runtime, item.id, asset.assetId);
    return (
      <section
        className="format-viewer format-viewer-media"
        aria-label={t("presenter.viewer.video.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.video.badge")}
          </span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
        </div>
        {runtime === "tauri" ? (
          <video controls preload="metadata" src={mediaUrl} className="format-video-player" />
        ) : (
          <p className="format-mock-media-note">
            {t("presenter.viewer.video.mockNote")}
          </p>
        )}
      </section>
    );
  }

  // 5. PDF 资产双视图（解析正文 / 原件预览）
  if (asset && previewKind === "pdf" && pdfUrl) {
    return (
      <section
        className="format-viewer format-viewer-pdf"
        aria-label={t("presenter.viewer.pdf.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.pdf.badge")}
          </span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
          {runtime === "tauri" ? (
            <div
              className="format-mode-pills"
              role="group"
              aria-label={t("presenter.viewer.pdf.modeAria")}
            >
              <button
                type="button"
                className={`format-pill${pdfMode === "text" ? " is-active" : ""}`}
                onClick={() => setPdfMode("text")}
              >
                {t("presenter.viewer.pdf.parsedText")}
              </button>
              <button
                type="button"
                className={`format-pill${pdfMode === "embed" ? " is-active" : ""}`}
                onClick={() => setPdfMode("embed")}
              >
                {t("presenter.viewer.pdf.originalPreview")}
              </button>
              {bridge ? (
                <button
                  type="button"
                  className="format-pill"
                  onClick={handleOpenPdfWithDefaultApp}
                >
                  {t("presenter.viewer.pdf.openDefault")}
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
        {pdfOpenError ? (
          <p className="field-error" role="alert">
            {pdfOpenError}
          </p>
        ) : null}
        {pdfMode === "embed" && runtime === "tauri" ? (
          macos ? (
            pdfPreviewState.status === "loading" ? (
              <p className="format-mock-media-note" role="status">
                {t("presenter.viewer.pdf.loading")}
              </p>
            ) : pdfPreviewState.status === "ready" ? (
              <object
                data={pdfPreviewState.blobUrl}
                type="application/pdf"
                className="format-pdf-frame"
                aria-label={asset.originalName || item.title}
              >
                <div className="format-pdf-fallback">
                  <p className="format-mock-media-note">
                    {t("presenter.viewer.pdf.embedUnsupported")}
                  </p>
                  {bridge ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      onClick={handleOpenPdfWithDefaultApp}
                    >
                      {t("presenter.viewer.pdf.previewDefault")}
                    </button>
                  ) : null}
                </div>
              </object>
            ) : (
              <div className="format-pdf-fallback">
                <p className="format-mock-media-note">
                  {pdfPreviewState.status === "too_large"
                    ? t("presenter.viewer.pdf.tooLarge")
                    : t("presenter.viewer.pdf.embedError")}
                </p>
                {bridge ? (
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    onClick={handleOpenPdfWithDefaultApp}
                  >
                    {t("presenter.viewer.pdf.previewDefault")}
                  </button>
                ) : null}
              </div>
            )
          ) : (
            <object
              data={pdfUrl}
              type="application/pdf"
              className="format-pdf-frame"
              aria-label={asset.originalName || item.title}
            >
              <p className="format-mock-media-note">
                {t("presenter.viewer.pdf.embedUnsupported")}
              </p>
            </object>
          )
        ) : null}
      </section>
    );
  }

  // 6. JSON 结构树视图
  if (parsedJson.ok) {
    return (
      <section
        className="format-viewer format-viewer-json"
        aria-label={t("presenter.viewer.json.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.json.badge")}
          </span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setRawMode((current) => !current)}
          >
            {rawMode
              ? t("presenter.viewer.json.treeView")
              : t("presenter.viewer.json.formattedRaw")}
          </button>
        </div>
        {rawMode ? (
          <pre className="format-code-pre">
            <code>{JSON.stringify(parsedJson.value, null, 2)}</code>
          </pre>
        ) : (
          <div className="json-tree-container">
            <JsonNode value={parsedJson.value} />
          </div>
        )}
      </section>
    );
  }

  // 7. Excel / 表格视图
  if (parsedTable) {
    const [header, ...bodyRows] = parsedTable;
    return (
      <section
        className="format-viewer format-viewer-table"
        aria-label={t("presenter.viewer.table.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.table.badge")}
          </span>
          <span className="format-viewer-meta">
            {tPlural("presenter.viewer.table.cols", header.length)} ·{" "}
            {tPlural("presenter.viewer.table.rows", bodyRows.length)}
          </span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setRawMode((current) => !current)}
          >
            {rawMode
              ? t("presenter.viewer.table.badge")
              : t("presenter.viewer.table.rawText")}
          </button>
        </div>
        {!rawMode ? (
          <div className="md-table-wrap">
            <table className="md-table">
              <thead>
                <tr>
                  {header.map((col, idx) => (
                    <th key={idx}>{col}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {bodyRows.map((row, rIdx) => (
                  <tr key={rIdx}>
                    {header.map((_, cIdx) => (
                      <td key={cIdx}>{row[cIdx] ?? ""}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : null}
      </section>
    );
  }

  // 8. Markdown 排版视图
  if (format === "markdown" && item.content.trim()) {
    return (
      <section
        className="format-viewer format-viewer-markdown"
        aria-label={t("presenter.viewer.markdown.aria")}
      >
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {t("presenter.viewer.markdown.badge")}
          </span>
        </div>
        <SafeMarkdown text={item.content} />
      </section>
    );
  }

  return null;
}
