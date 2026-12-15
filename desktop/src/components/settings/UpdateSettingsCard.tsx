import { useEffect, useState } from "react";
import type { InstallKind } from "../../bridge/types";
import {
  formatUpdaterBytes,
  type AppUpdaterController,
} from "../../hooks/useAppUpdater";
import { isMacOS } from "../../lib/platform";

interface UpdateSettingsCardProps {
  updater: AppUpdaterController;
  agentBusy?: boolean;
  mock?: boolean;
}

function installKindLabel(kind: InstallKind): string {
  switch (kind) {
    case "nsis":
      return "NSIS 安装版";
    case "msi":
      return "MSI 安装版";
    case "portable":
      return "便携版";
    case "macos_app":
      return "macOS 应用版";
    case "dev":
      return "开发调试模式";
  }
}

function formatTimestamp(iso: string | null): string {
  if (!iso) {
    return "尚未检查";
  }
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) {
    return iso;
  }
  return dt.toLocaleString("zh-CN", {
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

  const badgeText = (() => {
    switch (state) {
      case "checking":
        return "检查中…";
      case "up_to_date":
        return "已是最新";
      case "available":
        return release ? `有新版本 v${release.version}` : "有新版本";
      case "downloading":
        return "下载中";
      case "verifying":
        return "校验与解压中";
      case "ready_to_install":
        return "准备重启更新";
      case "installing":
        return "正在启动安装…";
      case "error":
        return "更新异常";
      default:
        return mock ? "预览模式" : "就绪";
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

  return (
    <div className="updater-card" data-testid="updater-settings-card">
      <div className="updater-card-header">
        <div className="updater-card-title">
          <strong>版本与更新</strong>
          <div className="updater-meta-line">
            <span data-testid="updater-current-version">
              当前版本 v{currentVersion}
            </span>
            <span className="updater-kind-pill" data-testid="updater-install-kind">
              {installKindLabel(installKind)}
            </span>
            <span>上次检查：{formatTimestamp(settings?.lastCheckedAt ?? status?.lastCheckedAt ?? null)}</span>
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
          <strong>启动时自动检查更新</strong>
          <span>每日后台对比 GitHub 已签名更新清单，不主动打断工作流</span>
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
          <strong>更新渠道</strong>
          <span>
            {channel === "prerelease"
              ? isMacOS()
                ? "预发布版包含较新特性（macOS 预发布提供应用内更新与 DMG 安装包）"
                : "预发布版包含较新特性（Windows 预发布仅分发 NSIS 与便携包）"
              : "正式版仅接收经过完整验证的稳定发行版本"}
          </span>
        </div>
        <div
          className="updater-segmented"
          role="group"
          aria-label="更新渠道"
        >
          <button
            type="button"
            data-testid="updater-channel-stable"
            aria-pressed={channel === "stable"}
            disabled={updater.saving || updater.checking || isDownloading}
            onClick={() => void updater.setChannel("stable")}
          >
            正式版
          </button>
          <button
            type="button"
            data-testid="updater-channel-prerelease"
            aria-pressed={channel === "prerelease"}
            disabled={updater.saving || updater.checking || isDownloading}
            onClick={() => void updater.setChannel("prerelease")}
          >
            预发布版
          </button>
        </div>
      </div>

      {settings?.skippedVersion ? (
        <div className="updater-meta-line">
          <span>已忽略版本：v{settings.skippedVersion}</span>
          <button
            type="button"
            className="ghost-button"
            disabled={updater.saving}
            onClick={() => void updater.updateSettings({ skippedVersion: null })}
          >
            取消忽略
          </button>
        </div>
      ) : null}

      {release ? (
        <div className="updater-release-box" data-testid="updater-release-box">
          <div className="updater-release-head">
            <span className="updater-release-version">
              发现新版本 v{release.version}
              {release.channel === "prerelease" ? (
                <span className="updater-prerelease-pill">预发布</span>
              ) : null}
              {isSkipped ? (
                <span className="updater-kind-pill">已忽略</span>
              ) : null}
            </span>
            <span className="updater-release-meta">
              {release.sizeBytes > 0
                ? `安装包 ${formatUpdaterBytes(release.sizeBytes)} · `
                : ""}
              发布于 {formatTimestamp(release.publishedAt)}
            </span>
          </div>

          <pre className="updater-notes" data-testid="updater-release-notes">
            {release.notes}
          </pre>

          {release.unsupportedReason ? (
            <p className="updater-notice-warn" data-testid="updater-unsupported-reason">
              {release.unsupportedReason}
            </p>
          ) : null}

          {isDownloading && status ? (
            <div className="updater-progress-row" data-testid="updater-download-progress">
              <progress
                max={100}
                value={percent}
                aria-label="更新包下载进度"
              />
              <div className="updater-progress-stats">
                <span>
                  {state === "verifying"
                    ? "正在校验签名与 SHA-256 / 准备文件…"
                    : `已下载 ${formatUpdaterBytes(status.downloadedBytes)} / ${formatUpdaterBytes(status.totalBytes)}`}
                </span>
                <strong>{Math.round(percent)}%</strong>
              </div>
            </div>
          ) : null}

          {confirmAgentRestart ? (
            <div className="updater-agent-confirm" data-testid="updater-agent-confirm">
              <span>当前有 Agent 对话正在运行，重启安装将中断本次回复，是否继续？</span>
              <div className="updater-actions">
                <button
                  type="button"
                  className="primary-button"
                  onClick={handleRestartClick}
                >
                  确认重启并更新
                </button>
                <button
                  type="button"
                  className="ghost-button"
                  onClick={() => setConfirmAgentRestart(false)}
                >
                  稍后更新
                </button>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}

      {updater.error ? (
        <p className="field-error" role="alert" data-testid="updater-error">
          {updater.error}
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
          {updater.checking ? "检查中…" : "立即检查更新"}
        </button>

        {release && release.canInstallInApp && state === "available" ? (
          <button
            type="button"
            className="primary-button"
            data-testid="updater-download-btn"
            onClick={() => void updater.startDownload()}
          >
            下载更新
          </button>
        ) : null}

        {state === "error" && release?.canInstallInApp ? (
          <button
            type="button"
            className="primary-button"
            data-testid="updater-retry-download-btn"
            onClick={() => void updater.startDownload()}
          >
            重试下载
          </button>
        ) : null}

        {state === "downloading" ? (
          <button
            type="button"
            className="ghost-button"
            data-testid="updater-cancel-btn"
            onClick={() => void updater.cancelDownload()}
          >
            取消下载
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
            {updater.installing ? "正在退出并安装…" : "立即重启并更新"}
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
            忽略此版本
          </button>
        ) : null}

        <button
          type="button"
          className="ghost-button"
          data-testid="updater-open-github"
          onClick={() => void updater.openReleasePage()}
        >
          在 GitHub 查看
        </button>
      </div>

      <details className="updater-mirror-details">
        <summary>下载网络加速（可选 GitHub HTTPS 镜像前缀）</summary>
        <div className="updater-mirror-body">
          <div className="updater-mirror-row">
            <input
              type="url"
              data-testid="updater-mirror-input"
              value={mirrorDraft}
              onChange={(event) => setMirrorDraft(event.target.value)}
              placeholder="例如 https://mirror.example.com（留空则直连 GitHub）"
              aria-label="GitHub 下载镜像前缀"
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
              应用
            </button>
          </div>
          <span className="settings-hint">
            镜像仅加速传输链路，客户端始终强制验证内置 Ed25519 公钥签名与包体 SHA-256。
          </span>
        </div>
      </details>
    </div>
  );
}
