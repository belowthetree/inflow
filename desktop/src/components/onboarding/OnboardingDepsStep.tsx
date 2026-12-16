import { useState } from "react";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import type { ParsingSettingsController } from "../../hooks/useParsingSettings";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import {
  displayEmbeddingModel,
  displayWhisperProfileLabel,
  shouldSuggestAutoAsr,
  sortEmbeddingModelsForLocale,
  t as translate,
  useI18n,
} from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import { ErrorNotice } from "../ErrorNotice";

export interface OnboardingDepsStepProps {
  embedding: EmbeddingSettingsController;
  whisper: WhisperModelController;
  parsing?: Pick<ParsingSettingsController, "settings" | "saving" | "save">;
  mock: boolean;
  onRefresh: () => void;
}

function getProviderLabelKey(provider: string): NoParamMessageKey | null {
  switch (provider) {
    case "local_hashing":
      return "onboarding.deps.provider.local_hashing";
    case "builtin_onnx":
      return "onboarding.deps.provider.builtin_onnx";
    case "openai_compatible":
      return "onboarding.deps.provider.openai_compatible";
    case "ollama":
      return "provider.kind.ollama";
    default:
      return null;
  }
}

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
  parsing,
  mock,
  onRefresh,
}: OnboardingDepsStepProps) {
  const { t, locale } = useI18n();
  const [selectedProfile, setSelectedProfile] = useState("");
  const [asrAutoNotice, setAsrAutoNotice] = useState<string | null>(null);

  const embeddingPage = embedding.page;
  const selectedBuiltin =
    embeddingPage?.settings.provider === "builtin_onnx"
      ? embeddingPage.settings.model
      : embeddingPage?.models.activeModel;
  const embeddingProgress = embedding.progress;

  const whisperProfiles = whisper.status?.profiles ?? [];
  const activeProfileId = selectedProfile || whisperProfiles[0]?.id || "";
  const whisperProgress = whisper.progress;
  const showAsrNonZhHint =
    parsing !== undefined &&
    shouldSuggestAutoAsr(parsing.settings.asrLanguage, locale);

  const handleApplyAutoAsr = async () => {
    if (!parsing || parsing.saving) {
      return;
    }
    setAsrAutoNotice(null);
    try {
      await parsing.save({ ...parsing.settings, asrLanguage: "auto" });
      setAsrAutoNotice(translate("settings.parsing.asr.appliedAuto"));
    } catch {
      // 错误由上层 parsing hook 记录。
    }
  };

  return (
    <div className="onboarding-setup-stack">
      <div className="onboarding-setup-card">
        <div className="onboarding-setup-head">
          <div>
            <strong>{t("onboarding.deps.embedding.title")}</strong>
            <span>{t("onboarding.deps.embedding.subtitle")}</span>
          </div>
          {embeddingPage ? (
            <span
              className={`onboarding-status-badge${
                embeddingPage.settings.provider === "builtin_onnx"
                  ? " is-ready"
                  : ""
              }`}
            >
              {(() => {
                const key = getProviderLabelKey(embeddingPage.settings.provider);
                return key ? t(key) : embeddingPage.settings.provider;
              })()}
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
            {t("onboarding.deps.embedding.loading")}
          </p>
        ) : embeddingPage ? (
          <div className="onboarding-dep-list">
            {sortEmbeddingModelsForLocale(embeddingPage.models.models, locale).map(
              (entry) => {
                const isSelected = entry.selected || entry.id === selectedBuiltin;
                const isDownloading =
                  embedding.downloading && embeddingProgress?.modelId === entry.id;
                const displayed = displayEmbeddingModel(entry, locale);
                const percent =
                  isDownloading && embeddingProgress
                    ? calcPercent(
                        embeddingProgress.downloadedBytes,
                        embeddingProgress.totalBytes,
                      )
                    : 0;

                return (
                  <div
                    key={entry.id}
                    className={`onboarding-dep-item${isSelected ? " is-selected" : ""}`}
                    data-model-id={entry.id}
                  >
                    <div className="onboarding-dep-info">
                      <div className="onboarding-dep-title-row">
                        <strong>{displayed.name}</strong>
                        {displayed.badgeLabel ? (
                          <span className="onboarding-status-badge">
                            {displayed.badgeLabel}
                          </span>
                        ) : null}
                        <small>
                          {formatBytes(entry.downloadBytes)} · {displayed.languages}{" "}
                          ·{" "}
                          {t("onboarding.deps.embedding.dimensions", {
                            count: entry.dimensions,
                          })}
                        </small>
                      </div>
                      <p>{displayed.description}</p>
                    </div>

                    <div className="onboarding-dep-control">
                      {isDownloading && embeddingProgress ? (
                        <div className="onboarding-dep-progress">
                          <progress
                            max={100}
                            value={percent}
                            aria-label={t(
                              "onboarding.deps.embedding.progressLabel",
                              {
                                name: displayed.name,
                              },
                            )}
                          />
                        <div className="onboarding-dep-progress-row">
                          <span role="status">
                            {t("onboarding.deps.progress", {
                              done: formatBytes(
                                embeddingProgress.downloadedBytes,
                              ),
                              total: formatBytes(embeddingProgress.totalBytes),
                              percent: percent.toFixed(0),
                            })}
                          </span>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => void embedding.cancelDownload()}
                          >
                            {t("onboarding.deps.cancelDownload")}
                          </button>
                        </div>
                      </div>
                    ) : entry.installed && isSelected ? (
                      <span className="onboarding-status-badge is-ready">
                        {t("onboarding.deps.inUse")}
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
                        {t("onboarding.deps.useModel")}
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="primary-button compact-btn"
                        disabled={embedding.downloading || mock}
                        title={
                          mock ? t("onboarding.deps.mockDownloadTitle") : undefined
                        }
                        onClick={() => void embedding.download(entry.id)}
                      >
                        {t("onboarding.deps.downloadModel")}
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
            <strong>{t("onboarding.deps.whisper.title")}</strong>
            <span>{t("onboarding.deps.whisper.subtitle")}</span>
          </div>
          <span
            className={`onboarding-status-badge${whisper.status?.model ? " is-ready" : ""}`}
          >
            {whisper.status?.model
              ? t("onboarding.deps.whisper.installed", {
                  name: whisper.status.model.name,
                })
              : t("onboarding.deps.whisper.notInstalled")}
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
            {t("onboarding.deps.whisper.loading")}
          </p>
        ) : whisper.status ? (
          <div className="onboarding-whisper-row">
            <select
              aria-label={t("onboarding.deps.whisper.selectLabel")}
              value={activeProfileId}
              disabled={whisper.busy}
              onChange={(event) => setSelectedProfile(event.target.value)}
            >
              {whisperProfiles.map((profile) => (
                <option key={profile.id} value={profile.id}>
                  {displayWhisperProfileLabel(profile, locale)}
                </option>
              ))}
            </select>

            <div className="onboarding-whisper-actions">
              <button
                type="button"
                className="primary-button compact-btn"
                disabled={whisper.busy || mock || !activeProfileId}
                title={mock ? t("onboarding.deps.mockDownloadTitle") : undefined}
                onClick={() => void whisper.download(activeProfileId)}
              >
                {whisper.busy
                  ? t("onboarding.deps.downloading")
                  : t("onboarding.deps.downloadAndEnable")}
              </button>
              {whisper.busy ? (
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => void whisper.cancelDownload()}
                >
                  {t("onboarding.deps.cancelDownload")}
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
                aria-label={t("onboarding.deps.whisper.progressLabel")}
              />
            ) : null}
            <p className="onboarding-inline-hint" role="status">
              {t("onboarding.deps.downloaded", {
                done: formatBytes(whisperProgress.downloadedBytes),
                total: formatBytes(whisperProgress.totalBytes),
              })}
            </p>
          </div>
        ) : null}

        {showAsrNonZhHint ? (
          <div
            className="settings-inline-note"
            role="note"
            data-testid="onboarding-asr-non-zh-hint"
          >
            <span>{t("settings.parsing.asr.nonZhHint")}</span>
            <button
              type="button"
              className="text-button"
              disabled={parsing?.saving}
              onClick={() => void handleApplyAutoAsr()}
            >
              {t("settings.parsing.asr.applyAuto")}
            </button>
          </div>
        ) : asrAutoNotice ? (
          <p className="onboarding-feedback is-status" role="status">
            {asrAutoNotice}
          </p>
        ) : null}
      </div>

      {mock ? (
        <p className="onboarding-inline-hint" role="note">
          {t("onboarding.deps.mockHint")}
        </p>
      ) : null}
    </div>
  );
}
