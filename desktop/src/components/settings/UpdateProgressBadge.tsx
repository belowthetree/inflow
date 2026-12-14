import {
  formatUpdaterBytes,
  type AppUpdaterController,
} from "../../hooks/useAppUpdater";

interface UpdateProgressBadgeProps {
  updater: AppUpdaterController;
  onOpen: () => void;
}

/**
 * 主窗口右上角的更新下载与待安装胶囊（与向量模型进度胶囊共用 `.app-progress-anchor`）。
 * 设置弹窗关闭后依然可见，点击后直达「设置 → 常规」。
 */
export function UpdateProgressBadge({
  updater,
  onOpen,
}: UpdateProgressBadgeProps) {
  const status = updater.status;
  if (!status) {
    return null;
  }

  const active =
    status.state === "downloading" ||
    status.state === "verifying" ||
    status.state === "ready_to_install";
  if (!active) {
    return null;
  }

  const percent =
    status.state === "ready_to_install"
      ? 100
      : status.totalBytes > 0
        ? Math.min(
            100,
            Math.max(0, (status.downloadedBytes / status.totalBytes) * 100),
          )
        : 0;

  const label =
    status.state === "ready_to_install"
      ? `更新就绪 v${status.release?.version ?? ""}`
      : status.state === "verifying"
        ? "正在校验更新"
        : `正在下载 v${status.release?.version ?? ""}`;

  const detail =
    status.state === "ready_to_install"
      ? "点击前往常规设置重启安装"
      : status.totalBytes > 0
        ? `${formatUpdaterBytes(status.downloadedBytes)} / ${formatUpdaterBytes(status.totalBytes)}`
        : "连接 GitHub 发布资产…";

  return (
    <button
      type="button"
      className="app-progress-badge"
      data-testid="update-progress-badge"
      onClick={onOpen}
      aria-label={`${label}，${detail}`}
      title={`${label}：${detail}`}
    >
      <span className="app-progress-top">
        <span className="app-progress-label">
          <span className="app-progress-dot" aria-hidden="true" />
          {label}
        </span>
        <strong>
          {status.state === "ready_to_install"
            ? "就绪"
            : status.totalBytes > 0
              ? `${Math.round(percent)}%`
              : "…"}
        </strong>
      </span>
      <progress max={100} value={percent} aria-label="应用更新进度" />
      <small>{detail}</small>
    </button>
  );
}
