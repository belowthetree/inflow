import { useEffect, useMemo, useState } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type { BridgeRuntime, LibraryItem } from "../../bridge/types";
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
            <div className="json-meta">… 其余 {entries.length - 100} 项已折叠</div>
          ) : null}
        </div>
      ) : null}
    </div>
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
  const [lightboxOpen, setLightboxOpen] = useState(false);
  const [webpageLightboxIndex, setWebpageLightboxIndex] = useState<number | null>(
    null,
  );
  const [copyHint, setCopyHint] = useState<string | null>(null);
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
    setCopyHint(null);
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
          : "无法使用系统默认程序打开该 PDF。",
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
      <section className="format-viewer format-viewer-secret" aria-label="密码保险箱条目">
        <div className="format-secret-banner">
          <span className="format-secret-icon" aria-hidden="true">
            <PresenterIcon meta={getPresenterMeta("secret")} />
          </span>
          <div>
            <strong>加密密码条目（本地隔离）</strong>
            <p>
              上方正文仅为可检索描述；密码明文封存在本机保险箱，请在下方密码区按需解密（30 秒自动隐藏）。
            </p>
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
      <section className="format-viewer format-viewer-model3d" aria-label="3D 模型快照预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">
            {summary?.modelFormat || "3D 模型"}
          </span>
          {asset ? (
            <span className="format-viewer-meta">
              {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
            </span>
          ) : null}
          {sheetSnap ? (
            <div className="format-mode-pills" role="group" aria-label="3D 快照视角">
              <button
                type="button"
                className={`format-pill${modelViewRole === "primary" ? " is-active" : ""}`}
                onClick={() => setModelViewRole("primary")}
              >
                主视角
              </button>
              <button
                type="button"
                className={`format-pill${modelViewRole === "contact_sheet" ? " is-active" : ""}`}
                onClick={() => setModelViewRole("contact_sheet")}
              >
                四视图
              </button>
            </div>
          ) : null}
          {snapshotUrl ? (
            <button
              type="button"
              className="ghost-button compact-btn"
              onClick={() => setLightboxOpen(true)}
            >
              放大查看
            </button>
          ) : null}
        </div>

        {snapshotUrl && activeSnap ? (
          <button
            type="button"
            className="format-image-stage format-model3d-stage"
            onClick={() => setLightboxOpen(true)}
            aria-label="点击放大查看 3D 模型快照"
          >
            <img
              src={snapshotUrl}
              alt={`${item.title} 3D 快照`}
              className="format-image-preview format-model3d-preview"
              loading="lazy"
            />
          </button>
        ) : (
          <div className="model3d-stage-empty">
            <span className="model3d-empty-icon" aria-hidden="true">
              <PresenterIcon meta={getPresenterMeta("model3d")} />
            </span>
            <p>
              暂未生成视觉快照；若已关闭 3D 快照渲染，可在「设置 → 数据与引擎 → 解析引擎」中重新开启。
            </p>
          </div>
        )}

        {summary ? (
          <div className="model3d-metrics-grid" aria-label="3D 模型核心指标">
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">拓扑规模</span>
              <strong>{summary.triangleCount.toLocaleString()} 面</strong>
              <span className="model3d-metric-sub">
                {summary.meshCount} 网格 · {summary.vertexCount.toLocaleString()} 顶点
              </span>
            </div>
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">材质贴图</span>
              <strong>{summary.materialCount} 材质</strong>
              <span className="model3d-metric-sub">
                {summary.embeddedTextureCount}/{summary.textureCount} 内嵌贴图
              </span>
            </div>
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">骨骼动画</span>
              <strong>{summary.animationCount} 动画</strong>
              <span className="model3d-metric-sub">{summary.boneCount} 骨骼节点</span>
            </div>
            <div className="model3d-metric-cell">
              <span className="model3d-metric-label">包围盒尺寸</span>
              <strong>{dimsText}</strong>
              <span className="model3d-metric-sub">
                {summary.generator || summary.renderer || "Y-up 归一化"}
              </span>
            </div>
          </div>
        ) : null}

        {lightboxOpen && snapshotUrl ? (
          <div
            className="format-lightbox-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={`3D 模型快照：${item.title}`}
            onClick={() => setLightboxOpen(false)}
          >
            <div
              className="format-lightbox-content"
              onClick={(event) => event.stopPropagation()}
            >
              <div className="format-lightbox-bar">
                <strong>
                  {item.title} · {modelViewRole === "contact_sheet" ? "四视图快照" : "主视角快照"}
                </strong>
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => setLightboxOpen(false)}
                >
                  关闭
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
        setCopyHint("无法访问剪贴板");
        return;
      }
      try {
        await clipboard.writeText(safeUrl);
        setCopyHint("已复制链接");
      } catch {
        setCopyHint("复制失败");
      }
    };

    return (
      <section className="format-viewer format-viewer-webpage" aria-label="网页快照预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">网页快照</span>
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
                  打开原网页 ↗
                </button>
              ) : (
                <a
                  href={safeUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="primary-button primary-button-small"
                >
                  打开原网页 ↗
                </a>
              )
            ) : null}
            {safeUrl ? (
              <button
                type="button"
                className="ghost-button compact-btn"
                onClick={() => void handleCopyUrl()}
              >
                复制链接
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
          <div className="format-webpage-summary" aria-label="网页摘要">
            <span className="format-webpage-summary-label">摘要</span>
            <p>{summaryText}</p>
          </div>
        ) : null}

        {webpageGallery.length > 0 ? (
          <div className="format-webpage-gallery" aria-label="抓取的网页图片">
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
                  aria-label={`查看图片 ${index + 1}：${img.originalName || item.title}`}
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
            网页正文正在后台抓取或暂无可提取正文，点击右上角「重新分析」可重新抓取。
          </p>
        )}

        {activeLightboxAsset && webpageLightboxIndex !== null ? (
          <div
            className="format-lightbox-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={`网页图片预览：${activeLightboxAsset.originalName || item.title}`}
            onClick={() => setWebpageLightboxIndex(null)}
          >
            <div
              className="format-lightbox-content"
              onClick={(event) => event.stopPropagation()}
            >
              <div className="format-lightbox-bar">
                <strong>
                  {activeLightboxAsset.originalName || item.title}
                  {webpageGallery.length > 1
                    ? `（${webpageLightboxIndex + 1} / ${webpageGallery.length}）`
                    : ""}
                </strong>
                <div className="format-lightbox-controls">
                  {webpageGallery.length > 1 ? (
                    <>
                      <button
                        type="button"
                        className="ghost-button compact-btn"
                        aria-label="上一张图片"
                        onClick={() =>
                          setWebpageLightboxIndex(
                            (webpageLightboxIndex - 1 + webpageGallery.length) %
                              webpageGallery.length,
                          )
                        }
                      >
                        上一张
                      </button>
                      <button
                        type="button"
                        className="ghost-button compact-btn"
                        aria-label="下一张图片"
                        onClick={() =>
                          setWebpageLightboxIndex(
                            (webpageLightboxIndex + 1) % webpageGallery.length,
                          )
                        }
                      >
                        下一张
                      </button>
                    </>
                  ) : null}
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    onClick={() => setWebpageLightboxIndex(null)}
                  >
                    关闭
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
      <section className="format-viewer format-viewer-media" aria-label="图片预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">图片资产</span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setLightboxOpen(true)}
          >
            放大查看
          </button>
        </div>
        <button
          type="button"
          className="format-image-stage"
          onClick={() => setLightboxOpen(true)}
          aria-label="点击放大查看图片"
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
            aria-label={`图片预览：${item.title}`}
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
                  关闭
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
      <section className="format-viewer format-viewer-media" aria-label="音频预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">音频资产</span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
        </div>
        {runtime === "tauri" ? (
          <audio controls preload="metadata" src={mediaUrl} className="format-audio-player" />
        ) : (
          <p className="format-mock-media-note">
            浏览器预览模式不读取本机音频文件；在桌面应用中可直接经受控协议播放。
          </p>
        )}
      </section>
    );
  }

  // 4. 视频播放 + 转写
  if (asset && previewKind === "video") {
    const mediaUrl = buildAssetPreviewUrl(runtime, item.id, asset.assetId);
    return (
      <section className="format-viewer format-viewer-media" aria-label="视频预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">视频资产</span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
        </div>
        {runtime === "tauri" ? (
          <video controls preload="metadata" src={mediaUrl} className="format-video-player" />
        ) : (
          <p className="format-mock-media-note">
            浏览器预览模式不读取本机视频文件；在桌面应用中支持 Range 分段流式播放。
          </p>
        )}
      </section>
    );
  }

  // 5. PDF 资产双视图（解析正文 / 原件预览）
  if (asset && previewKind === "pdf" && pdfUrl) {
    return (
      <section className="format-viewer format-viewer-pdf" aria-label="PDF 预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">PDF 文档</span>
          <span className="format-viewer-meta">
            {asset.originalName} · {formatAssetSize(asset.sizeBytes)}
          </span>
          {runtime === "tauri" ? (
            <div className="format-mode-pills" role="group" aria-label="PDF 视图模式">
              <button
                type="button"
                className={`format-pill${pdfMode === "text" ? " is-active" : ""}`}
                onClick={() => setPdfMode("text")}
              >
                解析文本
              </button>
              <button
                type="button"
                className={`format-pill${pdfMode === "embed" ? " is-active" : ""}`}
                onClick={() => setPdfMode("embed")}
              >
                原件预览
              </button>
              {bridge ? (
                <button
                  type="button"
                  className="format-pill"
                  onClick={handleOpenPdfWithDefaultApp}
                >
                  用默认程序打开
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
                正在加载 PDF 原件预览…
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
                    当前 WebView 无法内嵌 PDF，已保留下方解析文本视图。
                  </p>
                  {bridge ? (
                    <button
                      type="button"
                      className="ghost-button compact-btn"
                      onClick={handleOpenPdfWithDefaultApp}
                    >
                      用系统默认程序预览
                    </button>
                  ) : null}
                </div>
              </object>
            ) : (
              <div className="format-pdf-fallback">
                <p className="format-mock-media-note">
                  {pdfPreviewState.status === "too_large"
                    ? "该 PDF 体积超过 32 MB，为避免内存占用已跳过内嵌预览，可直接用系统「预览」程序打开，或查看下方解析文本。"
                    : "当前 WebView 无法直接内嵌该 PDF 原件，可用系统默认程序打开，或查看下方解析文本。"}
                </p>
                {bridge ? (
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    onClick={handleOpenPdfWithDefaultApp}
                  >
                    用系统默认程序预览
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
                当前 WebView 无法内嵌 PDF，已保留下方解析文本视图。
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
      <section className="format-viewer format-viewer-json" aria-label="JSON 结构视图">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">JSON 结构</span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setRawMode((current) => !current)}
          >
            {rawMode ? "树形视图" : "格式化原文"}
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
      <section className="format-viewer format-viewer-table" aria-label="表格数据视图">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">表格视图</span>
          <span className="format-viewer-meta">
            {header.length} 列 · {bodyRows.length} 行
          </span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setRawMode((current) => !current)}
          >
            {rawMode ? "表格视图" : "原始文本"}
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
      <section className="format-viewer format-viewer-markdown" aria-label="Markdown 排版预览">
        <div className="format-viewer-header">
          <span className="format-viewer-badge">Markdown 排版</span>
        </div>
        <SafeMarkdown text={item.content} />
      </section>
    );
  }

  return null;
}
