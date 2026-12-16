import {
  formatUpdaterBytes,
  type AppUpdaterController,
} from "../../hooks/useAppUpdater";
import { useI18n } from "../../i18n";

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
  const { t } = useI18n();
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
      ? t("settings.update.badge.readyVersion", {
          version: status.release?.version ?? "",
        })
      : status.state === "verifying"
        ? t("settings.update.badge.verifying")
        : t("settings.update.badge.downloadingVersion", {
            version: status.release?.version ?? "",
          });

  const detail =
    status.state === "ready_to_install"
      ? t("settings.update.badge.readyDetail")
      : status.totalBytes > 0
        ? `${formatUpdaterBytes(status.downloadedBytes)} / ${formatUpdaterBytes(status.totalBytes)}`
        : t("settings.update.badge.connecting");

  return (
    <button
      type="button"
      className="app-progress-badge"
      data-testid="update-progress-badge"
      onClick={onOpen}
      aria-label={t("settings.update.badge.ariaLabel", { label, detail })}
      title={t("settings.update.badge.title", { label, detail })}
    >
      <span className="app-progress-top">
        <span className="app-progress-label">
          <span className="app-progress-dot" aria-hidden="true" />
          {label}
        </span>
        <strong>
          {status.state === "ready_to_install"
            ? t("settings.update.badge.readyShort")
            : status.totalBytes > 0
              ? `${Math.round(percent)}%`
              : "…"}
        </strong>
      </span>
      <progress
        max={100}
        value={percent}
        aria-label={t("settings.update.badge.progressAria")}
      />
      <small>{detail}</small>
    </button>
  );
}
