import { useEffect, useState } from "react";
import type { InstallKind } from "../../bridge/types";
import {
  formatUpdaterBytes,
  type AppUpdaterController,
} from "../../hooks/useAppUpdater";
import {
  formatUpdaterError,
  formatUpdaterUnsupported,
  useI18n,
} from "../../i18n";
import type { Locale, NoParamMessageKey } from "../../i18n";
import { isMacOS } from "../../lib/platform";

interface UpdateSettingsCardProps {
  updater: AppUpdaterController;
  agentBusy?: boolean;
  mock?: boolean;
}

const INSTALL_KIND_LABEL_KEYS: Record<InstallKind, NoParamMessageKey> = {
  nsis: "settings.update.installKind.nsis",
  msi: "settings.update.installKind.msi",
  portable: "settings.update.installKind.portable",
  macos_app: "settings.update.installKind.macosApp",
  dev: "settings.update.installKind.dev",
};

function formatTimestamp(
  iso: string | null,
  locale: Locale,
  neverLabel: string,
): string {
  if (!iso) {
    return neverLabel;
  }
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) {
    return iso;
  }
  return dt.toLocaleString(locale, {
    hour12: false,
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/**
 * 「常规」分区下的应用版本与 GitHub 自动更新卡片：
 * - 支持正式版（stable）与预发布版（prerelease）双渠道切换；
 * - 展示来自 CHANGELOG.md 的更新日志、Ed25519 验签状态、断点续传下载进度；
 * - 对 MSI 预发布缺包、开发模式与运行中 Agent 会话均给出安全边界提示。
 */
export function UpdateSettingsCard({
  updater,
  agentBusy = false,
  mock = false,
}: UpdateSettingsCardProps) {
  const { t, locale } = useI18n();
  const { settings, status } = updater;
  const [mirrorDraft, setMirrorDraft] = useState(settings?.mirrorPrefix ?? "");
  const [confirmAgentRestart, setConfirmAgentRestart] = useState(false);

  useEffect(() => {
    setMirrorDraft(settings?.mirrorPrefix ?? "");
  }, [settings?.mirrorPrefix]);

  useEffect(() => {
    if (!agentBusy || status?.state !== "ready_to_install") {
      setConfirmAgentRestart(false);
    }
  }, [agentBusy, status?.state]);

  const currentVersion = status?.currentVersion ?? "—";
  const installKind = status?.installKind ?? "dev";
  const channel = settings?.channel ?? status?.channel ?? "stable";
  const state = status?.state ?? "idle";
  const release = status?.release ?? null;

  const neverCheckedLabel = t("settings.update.neverChecked");
  const badgeText = (() => {
    switch (state) {
      case "checking":
        return t("settings.update.status.checking");
      case "up_to_date":
        return t("settings.update.status.upToDate");
      case "available":
        return release
          ? t("settings.update.status.availableVersion", {
              version: release.version,
            })
          : t("settings.update.status.available");
      case "downloading":
        return t("settings.update.status.downloading");
      case "verifying":
        return t("settings.update.status.verifying");
      case "ready_to_install":
        return t("settings.update.status.readyToInstall");
      case "installing":
        return t("settings.update.status.installing");
      case "error":
        return t("settings.update.status.error");
      default:
        return mock ? t("common.previewMode") : t("settings.update.status.idle");
    }
  })();

  const badgeAvailable =
    state === "up_to_date" || state === "ready_to_install";
  const isDownloading = state === "downloading" || state === "verifying";
  const percent =
    status && status.totalBytes > 0
      ? Math.min(
          100,
          Math.max(0, (status.downloadedBytes / status.totalBytes) * 100),
        )
      : 0;

  const isSkipped =
    Boolean(release) &&
    Boolean(settings?.skippedVersion) &&
    release?.version === settings?.skippedVersion;

  const handleRestartClick = () => {
    if (agentBusy && !confirmAgentRestart) {
      setConfirmAgentRestart(true);
      return;
    }
    setConfirmAgentRestart(false);
    void updater.installAndRestart();
  };

  const releaseNotes =
    release?.notesByLocale?.[locale]?.trim() || release?.notes || "";
  const unsupportedText = release
    ? formatUpdaterUnsupported(
        release.unsupportedCode,
        release.unsupportedReason,
        locale,
      )
    : null;
  const displayError =
    updater.error ??
    (status?.state === "error"
      ? formatUpdaterError(
          status.errorCode,
          status.errorStatus,
          status.errorMessage,
          locale,
        )
      : null);

  return (
    <div className="updater-card" data-testid="updater-settings-card">
      <div className="updater-card-header">
        <div className="updater-card-title">
          <strong>{t("settings.update.title")}</strong>
          <div className="updater-meta-line">
            <span data-testid="updater-current-version">
              {t("settings.update.currentVersion", { version: currentVersion })}
            </span>
            <span className="updater-kind-pill" data-testid="updater-install-kind">
              {t(INSTALL_KIND_LABEL_KEYS[installKind])}
            </span>
            <span>
              {t("settings.update.lastChecked", {
                time: formatTimestamp(
                  settings?.lastCheckedAt ?? status?.lastCheckedAt ?? null,
                  locale,
                  neverCheckedLabel,
                ),
              })}
            </span>
          </div>
        </div>
        <span
          className={`availability-badge${badgeAvailable ? " is-available" : ""}`}
          data-testid="updater-status-badge"
        >
          {badgeText}
        </span>
      </div>

      <label className="quick-search-toggle-row">
        <div>
          <strong>{t("settings.update.autoCheckTitle")}</strong>
          <span>{t("settings.update.autoCheckDesc")}</span>
        </div>
        <input
          type="checkbox"
          data-testid="updater-auto-check"
          checked={settings?.autoCheck ?? true}
          disabled={!settings || updater.saving || isDownloading}
          onChange={(event) =>
            void updater.updateSettings({ autoCheck: event.target.checked })
          }
        />
      </label>

      <div className="updater-channel-row">
        <div className="updater-channel-copy">
          <strong>{t("settings.update.channelTitle")}</strong>
          <span>
            {channel === "prerelease"
              ? isMacOS()
                ? t("settings.update.channelDescPrereleaseMacos")
                : t("settings.update.channelDescPrereleaseWindows")
              : t("settings.update.channelDescStable")}
          </span>
        </div>
        <div
          className="updater-segmented"
          role="group"
          aria-label={t("settings.update.channelTitle")}
        >
          <button
            type="button"
            data-testid="updater-channel-stable"
            aria-pressed={channel === "stable"}
            disabled={updater.saving || updater.checking || isDownloading}
            onClick={() => void updater.setChannel("stable")}
          >
            {t("settings.update.channelStable")}
          </button>
          <button
            type="button"
            data-testid="updater-channel-prerelease"
            aria-pressed={channel === "prerelease"}
            disabled={updater.saving || updater.checking || isDownloading}
            onClick={() => void updater.setChannel("prerelease")}
          >
            {t("settings.update.channelPrerelease")}
          </button>
        </div>
      </div>

      {settings?.skippedVersion ? (
        <div className="updater-meta-line">
          <span>
            {t("settings.update.skippedVersion", {
              version: settings.skippedVersion,
            })}
          </span>
          <button
            type="button"
            className="ghost-button"
            disabled={updater.saving}
            onClick={() => void updater.updateSettings({ skippedVersion: null })}
          >
            {t("settings.update.unskip")}
          </button>
        </div>
      ) : null}

      {release ? (
        <div className="updater-release-box" data-testid="updater-release-box">
          <div className="updater-release-head">
            <span className="updater-release-version">
              {t("settings.update.releaseFound", { version: release.version })}
              {release.channel === "prerelease" ? (
                <span className="updater-prerelease-pill">
                  {t("settings.update.prereleaseBadge")}
                </span>
              ) : null}
              {isSkipped ? (
                <span className="updater-kind-pill">
                  {t("settings.update.skippedBadge")}
                </span>
              ) : null}
            </span>
            <span className="updater-release-meta">
              {release.sizeBytes > 0
                ? t("settings.update.releaseMetaWithSize", {
                    size: formatUpdaterBytes(release.sizeBytes),
                    time: formatTimestamp(
                      release.publishedAt,
                      locale,
                      neverCheckedLabel,
                    ),
                  })
                : t("settings.update.releaseMeta", {
                    time: formatTimestamp(
                      release.publishedAt,
                      locale,
                      neverCheckedLabel,
                    ),
                  })}
            </span>
          </div>

          <pre className="updater-notes" data-testid="updater-release-notes">
            {releaseNotes}
          </pre>

          {unsupportedText ? (
            <p className="updater-notice-warn" data-testid="updater-unsupported-reason">
              {unsupportedText}
            </p>
          ) : null}

          {isDownloading && status ? (
            <div className="updater-progress-row" data-testid="updater-download-progress">
              <progress
                max={100}
                value={percent}
                aria-label={t("settings.update.downloadProgressAria")}
              />
              <div className="updater-progress-stats">
                <span>
                  {state === "verifying"
                    ? t("settings.update.verifyingDetail")
                    : t("settings.update.downloadedDetail", {
                        downloaded: formatUpdaterBytes(status.downloadedBytes),
                        total: formatUpdaterBytes(status.totalBytes),
                      })}
                </span>
                <strong>{Math.round(percent)}%</strong>
              </div>
            </div>
          ) : null}

          {confirmAgentRestart ? (
            <div className="updater-agent-confirm" data-testid="updater-agent-confirm">
              <span>{t("settings.update.agentConfirmPrompt")}</span>
              <div className="updater-actions">
                <button
                  type="button"
                  className="primary-button"
                  onClick={handleRestartClick}
                >
                  {t("settings.update.agentConfirmRestart")}
                </button>
                <button
                  type="button"
                  className="ghost-button"
                  onClick={() => setConfirmAgentRestart(false)}
                >
                  {t("settings.update.agentConfirmLater")}
                </button>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}

      {displayError ? (
        <p className="field-error" role="alert" data-testid="updater-error">
          {displayError}
        </p>
      ) : null}

      <div className="updater-actions">
        <button
          type="button"
          className="ghost-button"
          data-testid="updater-check-now"
          disabled={updater.checking || isDownloading || updater.installing}
          onClick={() => void updater.checkNow()}
        >
          {updater.checking
            ? t("settings.update.status.checking")
            : t("settings.update.checkNow")}
        </button>

        {release && release.canInstallInApp && state === "available" ? (
          <button
            type="button"
            className="primary-button"
            data-testid="updater-download-btn"
            onClick={() => void updater.startDownload()}
          >
            {t("settings.update.download")}
          </button>
        ) : null}

        {state === "error" && release?.canInstallInApp ? (
          <button
            type="button"
            className="primary-button"
            data-testid="updater-retry-download-btn"
            onClick={() => void updater.startDownload()}
          >
            {t("settings.update.retryDownload")}
          </button>
        ) : null}

        {state === "downloading" ? (
          <button
            type="button"
            className="ghost-button"
            data-testid="updater-cancel-btn"
            onClick={() => void updater.cancelDownload()}
          >
            {t("settings.update.cancelDownload")}
          </button>
        ) : null}

        {state === "ready_to_install" && !confirmAgentRestart ? (
          <button
            type="button"
            className="primary-button"
            data-testid="updater-install-btn"
            disabled={updater.installing}
            onClick={handleRestartClick}
          >
            {updater.installing
              ? t("settings.update.installingBtn")
              : t("settings.update.installAndRestart")}
          </button>
        ) : null}

        {release && state === "available" && !isSkipped ? (
          <button
            type="button"
            className="ghost-button"
            data-testid="updater-skip-btn"
            disabled={updater.saving}
            onClick={() => void updater.skipCurrentRelease()}
          >
            {t("settings.update.skipVersion")}
          </button>
        ) : null}

        <button
          type="button"
          className="ghost-button"
          data-testid="updater-open-github"
          onClick={() => void updater.openReleasePage()}
        >
          {t("settings.update.viewOnGithub")}
        </button>
      </div>

      <details className="updater-mirror-details">
        <summary>{t("settings.update.mirrorSummary")}</summary>
        <div className="updater-mirror-body">
          <div className="updater-mirror-row">
            <input
              type="url"
              data-testid="updater-mirror-input"
              value={mirrorDraft}
              onChange={(event) => setMirrorDraft(event.target.value)}
              placeholder={t("settings.update.mirrorPlaceholder")}
              aria-label={t("settings.update.mirrorAria")}
            />
            <button
              type="button"
              className="ghost-button"
              data-testid="updater-mirror-save"
              disabled={updater.saving || isDownloading}
              onClick={() =>
                void updater.updateSettings({
                  mirrorPrefix: mirrorDraft.trim() || null,
                })
              }
            >
              {t("settings.update.mirrorApply")}
            </button>
          </div>
          <span className="settings-hint">
            {t("settings.update.mirrorHint")}
          </span>
        </div>
      </details>
    </div>
  );
}
