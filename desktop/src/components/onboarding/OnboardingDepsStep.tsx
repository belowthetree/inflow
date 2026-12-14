import { useState } from "react";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { ErrorNotice } from "../ErrorNotice";

export interface OnboardingDepsStepProps {
  embedding: EmbeddingSettingsController;
  whisper: WhisperModelController;
  mock: boolean;
  onRefresh: () => void;
}

const PROVIDER_LABELS: Record<string, string> = {
  local_hashing: "内置哈希（离线兜底）",
  builtin_onnx: "应用内本地推理",
  openai_compatible: "OpenAI 兼容服务",
  ollama: "Ollama",
};

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function calcPercent(done: number, total: number): number {
  if (total <= 0) {
    return 0;
  }
  return Math.min(100, Math.max(0, (done / total) * 100));
}

/**
 * 初次使用向导第 3 页「依赖下载」交互卡片：
 * - 支持一键下载与启用内置 ONNX 语义向量模型；
 * - 支持选择与一键下载 whisper.cpp 本地语音转写模型；
 * - 全部操作复用主应用的 `embedding` / `whisper` 控制器，关掉向导或稍后再下都不影响使用。
 */
export function OnboardingDepsStep({
  embedding,
  whisper,
  mock,
  onRefresh,
}: OnboardingDepsStepProps) {
  const [selectedProfile, setSelectedProfile] = useState("");

  const embeddingPage = embedding.page;
  const selectedBuiltin =
    embeddingPage?.settings.provider === "builtin_onnx"
      ? embeddingPage.settings.model
      : embeddingPage?.models.activeModel;
  const embeddingProgress = embedding.progress;

  const whisperProfiles = whisper.status?.profiles ?? [];
  const activeProfileId = selectedProfile || whisperProfiles[0]?.id || "";
  const whisperProgress = whisper.progress;

  return (
    <div className="onboarding-setup-stack">
      <div className="onboarding-setup-card">
        <div className="onboarding-setup-head">
          <div>
            <strong>本地向量检索模型（ONNX）</strong>
            <span>用于本机离线语义搜索与关联推荐，下载后数据不出本机</span>
          </div>
          {embeddingPage ? (
            <span
              className={`onboarding-status-badge${
                embeddingPage.settings.provider === "builtin_onnx"
                  ? " is-ready"
                  : ""
              }`}
            >
              {PROVIDER_LABELS[embeddingPage.settings.provider] ??
                embeddingPage.settings.provider}
            </span>
          ) : null}
        </div>

        {embedding.error ? (
          <ErrorNotice compact message={embedding.error} onRetry={onRefresh} />
        ) : null}
        {embedding.notice ? (
          <p className="onboarding-feedback is-status" role="status">
            {embedding.notice}
          </p>
        ) : null}

        {embedding.state === "loading" && !embeddingPage ? (
          <p className="onboarding-inline-hint" role="status">
            正在读取向量模型目录…
          </p>
        ) : embeddingPage ? (
          <div className="onboarding-dep-list">
            {embeddingPage.models.models.map((entry) => {
              const isSelected = entry.selected || entry.id === selectedBuiltin;
              const isDownloading =
                embedding.downloading && embeddingProgress?.modelId === entry.id;
              const percent = isDownloading && embeddingProgress
                ? calcPercent(
                    embeddingProgress.downloadedBytes,
                    embeddingProgress.totalBytes,
                  )
                : 0;

              return (
                <div
                  key={entry.id}
                  className={`onboarding-dep-item${isSelected ? " is-selected" : ""}`}
                >
                  <div className="onboarding-dep-info">
                    <div className="onboarding-dep-title-row">
                      <strong>{entry.name}</strong>
                      <small>
                        {formatBytes(entry.downloadBytes)} · {entry.languages} ·{" "}
                        {entry.dimensions} 维
                      </small>
                    </div>
                    <p>{entry.description}</p>
                  </div>

                  <div className="onboarding-dep-control">
                    {isDownloading && embeddingProgress ? (
                      <div className="onboarding-dep-progress">
                        <progress
                          max={100}
                          value={percent}
                          aria-label={`${entry.name} 下载进度`}
                        />
                        <div className="onboarding-dep-progress-row">
                          <span role="status">
                            {formatBytes(embeddingProgress.downloadedBytes)} /{" "}
                            {formatBytes(embeddingProgress.totalBytes)}（
                            {percent.toFixed(0)}%）
                          </span>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => void embedding.cancelDownload()}
                          >
                            取消下载
                          </button>
                        </div>
                      </div>
                    ) : entry.installed && isSelected ? (
                      <span className="onboarding-status-badge is-ready">
                        使用中
                      </span>
                    ) : entry.installed ? (
                      <button
                        type="button"
                        className="ghost-button compact-btn"
                        disabled={embedding.saving || embedding.downloading}
                        onClick={() =>
                          void embedding.save({
                            provider: "builtin_onnx",
                            model: entry.id,
                            dimensions: entry.dimensions,
                          })
                        }
                      >
                        使用此模型
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="primary-button compact-btn"
                        disabled={embedding.downloading || mock}
                        title={mock ? "浏览器预览不支持下载模型" : undefined}
                        onClick={() => void embedding.download(entry.id)}
                      >
                        下载模型
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        ) : null}
      </div>

      <div className="onboarding-setup-card">
        <div className="onboarding-setup-head">
          <div>
            <strong>本地语音转写模型（whisper.cpp）</strong>
            <span>用于音频与视频自动语音转文字，可按需选择大小</span>
          </div>
          <span
            className={`onboarding-status-badge${whisper.status?.model ? " is-ready" : ""}`}
          >
            {whisper.status?.model
              ? `已安装：${whisper.status.model.name}`
              : "未安装（可选）"}
          </span>
        </div>

        {whisper.error ? (
          <ErrorNotice
            compact
            message={whisper.error}
            onRetry={whisper.refresh}
          />
        ) : null}
        {whisper.notice ? (
          <p className="onboarding-feedback is-status" role="status">
            {whisper.notice}
          </p>
        ) : null}

        {whisper.state === "loading" && !whisper.status ? (
          <p className="onboarding-inline-hint" role="status">
            正在读取语音模型目录…
          </p>
        ) : whisper.status ? (
          <div className="onboarding-whisper-row">
            <select
              aria-label="选择语音转写模型"
              value={activeProfileId}
              disabled={whisper.busy}
              onChange={(event) => setSelectedProfile(event.target.value)}
            >
              {whisperProfiles.map((profile) => (
                <option key={profile.id} value={profile.id}>
                  {profile.label}
                </option>
              ))}
            </select>

            <div className="onboarding-whisper-actions">
              <button
                type="button"
                className="primary-button compact-btn"
                disabled={whisper.busy || mock || !activeProfileId}
                title={mock ? "浏览器预览不支持下载模型" : undefined}
                onClick={() => void whisper.download(activeProfileId)}
              >
                {whisper.busy ? "下载中…" : "下载并启用"}
              </button>
              {whisper.busy ? (
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => void whisper.cancelDownload()}
                >
                  取消下载
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {whisperProgress?.active ? (
          <div className="onboarding-dep-progress">
            {whisperProgress.totalBytes > 0 ? (
              <progress
                max={100}
                value={calcPercent(
                  whisperProgress.downloadedBytes,
                  whisperProgress.totalBytes,
                )}
                aria-label="语音模型下载进度"
              />
            ) : null}
            <p className="onboarding-inline-hint" role="status">
              已下载 {formatBytes(whisperProgress.downloadedBytes)} /{" "}
              {formatBytes(whisperProgress.totalBytes)}
            </p>
          </div>
        ) : null}
      </div>

      {mock ? (
        <p className="onboarding-inline-hint" role="note">
          浏览器预览模式不支持下载真实模型文件；在桌面应用中点击「下载模型」即可自动下载并校验安装。
        </p>
      ) : null}
    </div>
  );
}
