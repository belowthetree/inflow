import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import { useI18n } from "../../i18n";

interface EmbeddingProgressBadgeProps {
  embedding: EmbeddingSettingsController;
  onOpen: () => void;
}

function downloadPercent(progress: {
  downloadedBytes: number;
  totalBytes: number;
}): number {
  if (progress.totalBytes <= 0) {
    return 0;
  }
  return Math.min(
    100,
    Math.max(0, (progress.downloadedBytes / progress.totalBytes) * 100),
  );
}

function rebuildPercent(progress: {
  completedChunks: number;
  totalChunks: number;
}): number {
  if (progress.totalChunks <= 0) {
    return 0;
  }
  return Math.min(
    100,
    Math.max(0, (progress.completedChunks / progress.totalChunks) * 100),
  );
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * 应用窗口右上角的常驻进度胶囊：下载与重建共用一处，点击打开设置的
 * 向量检索分区。它挂在 App 根节点而非设置弹窗里，因此设置关闭后下载/
 * 重建仍在进行时也可见，并且固定在窗口右上角、不随内容滚动。
 */
export function EmbeddingProgressBadge({
  embedding,
  onOpen,
}: EmbeddingProgressBadgeProps) {
  const { t, tPlural } = useI18n();
  const download = embedding.progress;
  const rebuild = embedding.rebuildProgress;
  const downloadActive = embedding.downloading || download?.active === true;
  const rebuildActive =
    !downloadActive && (embedding.rebuilding || rebuild?.active === true);

  if (!downloadActive && !rebuildActive) {
    return null;
  }

  const percent = downloadActive
    ? downloadPercent(
        download ?? { downloadedBytes: 0, totalBytes: 0 },
      )
    : rebuildPercent(rebuild ?? { completedChunks: 0, totalChunks: 0 });
  const total = downloadActive
    ? (download?.totalBytes ?? 0)
    : (rebuild?.totalChunks ?? 0);
  const completed = downloadActive
    ? (download?.downloadedBytes ?? 0)
    : (rebuild?.completedChunks ?? 0);
  const label = downloadActive
    ? t("settings.embedding.badge.download")
    : t("settings.embedding.badge.rebuild");
  const detail =
    total > 0
      ? downloadActive
        ? `${formatBytes(completed)} / ${formatBytes(total)}`
        : tPlural("settings.embedding.rebuild.chunksProgress", total, {
            completed,
          })
      : t("settings.embedding.badge.preparing");

  return (
    <button
      type="button"
      className="app-progress-badge"
      onClick={onOpen}
      aria-label={t("settings.embedding.badge.ariaLabel", {
        label,
        percent: Math.round(percent),
      })}
      title={t("settings.embedding.badge.title", { label, detail })}
    >
      <span className="app-progress-top">
        <span className="app-progress-label">
          <span className="app-progress-dot" aria-hidden="true" />
          {label}
        </span>
        <strong>{total > 0 ? `${Math.round(percent)}%` : "…"}</strong>
      </span>
      <progress
        max={100}
        value={percent}
        aria-label={t("settings.embedding.badge.progressAria", { label })}
      />
      <small>{detail}</small>
    </button>
  );
}
