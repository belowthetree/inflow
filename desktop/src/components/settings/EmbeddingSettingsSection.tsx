import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import type {
  EmbeddingModelInfo,
  EmbeddingSettingsInput,
  EmbeddingVectorStatus,
} from "../../bridge/types";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import {
  displayEmbeddingModel,
  dynamicLabelMap,
  sortEmbeddingModelsForLocale,
  t as translate,
  tPlural as translatePlural,
  useI18n,
} from "../../i18n";
import { isMacOS } from "../../lib/platform";
import { ErrorNotice } from "../ErrorNotice";

const PROVIDER_LABELS: Record<string, string> = dynamicLabelMap({
  local_hashing: "settings.embedding.provider.localHashing",
  builtin_onnx: "settings.embedding.provider.builtinOnnx",
  openai_compatible: "settings.embedding.provider.openaiCompatible",
  ollama: "provider.kind.ollama",
});

const VECTOR_STATUS_LABELS: Record<string, string> = dynamicLabelMap({
  ready: "settings.embedding.vectorStatus.ready",
  building: "settings.embedding.vectorStatus.building",
  failed: "jobStatus.failed",
  empty: "settings.embedding.vectorStatus.empty",
  disabled: "settings.embedding.vectorStatus.disabled",
});

/** 内置 ONNX 的推理设备选项；文案与核心 `EmbeddingDevice` 的两种取值一一对应。 */
function getDeviceOptions(macos: boolean): {
  value: "auto" | "cpu";
  label: string;
  hint: string;
}[] {
  if (macos) {
    return [
      {
        value: "auto",
        label: translate("settings.embedding.device.autoMacLabel"),
        hint: translate("settings.embedding.device.autoMacHint"),
      },
      {
        value: "cpu",
        label: translate("settings.embedding.device.cpuLabel"),
        hint: translate("settings.embedding.device.cpuMacHint"),
      },
    ];
  }
  return [
    {
      value: "auto",
      label: translate("settings.embedding.device.autoLabel"),
      hint: translate("settings.embedding.device.autoHint"),
    },
    {
      value: "cpu",
      label: translate("settings.embedding.device.cpuLabel"),
      hint: translate("settings.embedding.device.cpuHint"),
    },
  ];
}

/**
 * 运行设备文案：`activeDevice` 只可能是 `gpu` / `cpu` / `null`（尚未加载）。
 * 契约之外的值原样透出，不猜测也不改写。
 */
function runtimeDeviceLabel(activeDevice: string | null, macos: boolean): string {
  if (activeDevice === "gpu") {
    return macos ? "GPU" : translate("settings.embedding.device.runtimeGpuDirectml");
  }
  if (activeDevice === "cpu") {
    return macos ? translate("settings.embedding.device.runtimeCpuApple") : "CPU";
  }
  if (activeDevice === null) {
    return translate("settings.embedding.device.runtimeUnloaded");
  }
  return activeDevice;
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function formatPercent(progress: {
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

function vectorProblem(vector: EmbeddingVectorStatus): string | null {
  if (vector.usable && vector.pendingChunks === 0) {
    return null;
  }
  if (vector.pendingChunks > 0) {
    return translatePlural(
      "settings.embedding.vector.pending",
      vector.pendingChunks,
    );
  }
  return vector.lastError ?? translate("settings.embedding.vector.unusable");
}

interface EmbeddingSettingsSectionProps {
  /** 非活动分区不渲染 DOM（草稿仍保留在组件状态）。 */
  active: boolean;
  /** 嵌入合并页签时省略独立 tabpanel 角色与取消按钮。 */
  embedded?: boolean;
  controller: EmbeddingSettingsController;
  mock: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

export function EmbeddingSettingsSection({
  active,
  embedded = false,
  controller,
  mock,
  onRefresh,
  onClose,
}: EmbeddingSettingsSectionProps) {
  const { t, tPlural, locale } = useI18n();
  const page = controller.page;
  const [mode, setMode] = useState<"builtin" | "provider">("builtin");
  const [provider, setProvider] = useState<"ollama" | "openai_compatible">(
    "ollama",
  );
  const [model, setModel] = useState("");
  const [dimensions, setDimensions] = useState("1024");
  const [baseUrl, setBaseUrl] = useState("http://127.0.0.1:11434");
  const [apiKeyEnv, setApiKeyEnv] = useState("");
  const [draftError, setDraftError] = useState<string | null>(null);
  const providerFormRef = useRef<HTMLFormElement | null>(null);
  /** 用户主动切到外部提供商时置位：下一帧若表单在视野外就滚过去。 */
  const pendingFormScroll = useRef(false);

  useEffect(() => {
    if (!page) {
      return;
    }
    const current = page.settings.provider;
    if (current === "builtin_onnx" || current === "local_hashing") {
      setMode("builtin");
    } else {
      setMode("provider");
      setProvider(
        current === "openai_compatible" ? "openai_compatible" : "ollama",
      );
      setModel(page.settings.model);
      setDimensions(String(page.settings.dimensions));
      setBaseUrl(page.settings.baseUrl);
      setApiKeyEnv(page.settings.apiKeyEnv);
    }
  }, [page]);

  // 860×620 弹窗里切到外部提供商时，表单首行可能落在首屏之外：仅在需要时滚动。
  useEffect(() => {
    if (!active || mode !== "provider" || !pendingFormScroll.current) {
      return;
    }
    pendingFormScroll.current = false;
    const form = providerFormRef.current;
    if (!form) {
      return;
    }
    try {
      const field = form.querySelector<HTMLElement>(".settings-field");
      const scroller =
        form.closest<HTMLElement>(".settings-content") ?? form.parentElement;
      if (!field || !scroller || typeof field.scrollIntoView !== "function") {
        return;
      }
      const fieldRect = field.getBoundingClientRect();
      const scrollerRect = scroller.getBoundingClientRect();
      const hidden =
        fieldRect.top < scrollerRect.top ||
        fieldRect.bottom > scrollerRect.bottom - 56;
      if (hidden) {
        const target =
          form.querySelector<HTMLElement>(".settings-section-title") ?? form;
        target.scrollIntoView({ block: "start", behavior: "smooth" });
      }
    } catch {
      // 测试环境（jsdom）里 scrollIntoView 不可用，忽略即可。
    }
  }, [active, mode]);

  if (!active) {
    return null;
  }

  const containerProps = embedded
    ? {
        className: "settings-embedded-section embedding-settings-section",
      }
    : {
        id: "settings-panel-embedding",
        role: "tabpanel" as const,
        "aria-labelledby": "settings-tab-embedding",
        className: "settings-panel embedding-settings-section",
      };

  if (controller.state === "loading" || (!page && controller.state !== "error")) {
    return (
      <div {...containerProps}>
        <p className="settings-loading" role="status">
          {t("settings.embedding.loading")}
        </p>
      </div>
    );
  }

  if (!page) {
    return (
      <div {...containerProps}>
        <ErrorNotice
          message={controller.error ?? t("settings.embedding.loadError")}
          onRetry={onRefresh}
        />
      </div>
    );
  }

  const providerDirty =
    page.settings.provider !== provider ||
    model.trim() !== page.settings.model.trim() ||
    dimensions.trim() !== String(page.settings.dimensions) ||
    baseUrl.trim() !== page.settings.baseUrl.trim() ||
    apiKeyEnv.trim() !== page.settings.apiKeyEnv.trim();

  const handleProviderSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!providerDirty || controller.saving) {
      return;
    }
    setDraftError(null);
    const parsed = Number.parseInt(dimensions, 10);
    if (!Number.isFinite(parsed) || parsed < 16 || parsed > 8192) {
      setDraftError(t("settings.embedding.external.errorDimensions"));
      return;
    }
    if (!model.trim()) {
      setDraftError(t("settings.embedding.external.errorModel"));
      return;
    }
    if (provider === "openai_compatible" && !baseUrl.trim()) {
      setDraftError(t("settings.embedding.external.errorBaseUrl"));
      return;
    }
    const input: EmbeddingSettingsInput = {
      provider,
      model: model.trim(),
      dimensions: parsed,
      baseUrl: baseUrl.trim(),
      apiKeyEnv: apiKeyEnv.trim(),
    };
    try {
      await controller.save(input);
    } catch {
      // 错误已由 hook 写入 controller.error。
    }
  };

  const handleUseModel = async (entry: EmbeddingModelInfo) => {
    try {
      await controller.save({
        provider: "builtin_onnx",
        model: entry.id,
        dimensions: entry.dimensions,
      });
    } catch {
      // 错误已由 hook 写入 controller.error。
    }
  };

  const problem = vectorProblem(page.vector);
  const selectedBuiltin =
    page.settings.provider === "builtin_onnx"
      ? page.settings.model
      : page.models.activeModel;
  const progress = controller.progress;
  const macos = isMacOS();
  const deviceOptions = getDeviceOptions(macos);
  const device: "auto" | "cpu" =
    page.settings.device === "cpu" ? "cpu" : "auto";
  // 只有内置 ONNX 有推理设备：哈希是 CPU-only，外部提供商的硬件不在本机。
  const deviceLocked = page.settings.provider !== "builtin_onnx";
  const deviceDisabled =
    deviceLocked || controller.saving || controller.downloading;
  const runtimeDevice = runtimeDeviceLabel(page.runtime.activeDevice, macos);

  const handleDeviceChange = async (next: "auto" | "cpu") => {
    if (next === device) {
      return;
    }
    try {
      await controller.save({
        provider: "builtin_onnx",
        model: selectedBuiltin ?? page.settings.model,
        dimensions: page.settings.dimensions,
        device: next,
      });
      controller.setNotice(translate("settings.embedding.device.savedNotice"));
    } catch {
      // 错误已由 hook 写入 controller.error。
    }
  };

  return (
    <div {...containerProps}>
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.embedding.title")}</h3>
          <p>{t("settings.embedding.subtitle")}</p>
        </div>
      </div>

      {controller.error ? (
        <ErrorNotice compact message={controller.error} onRetry={onRefresh} />
      ) : null}
      {controller.notice ? (
        <p className="settings-success" role="status">
          {controller.notice}
        </p>
      ) : null}
      {mock ? (
        <p className="settings-hint">{t("settings.embedding.mockHint")}</p>
      ) : null}

      <fieldset className="settings-section embedding-mode">
        <legend className="settings-section-title">
          {t("settings.embedding.mode.legend")}
        </legend>
        <div className="embedding-mode-options">
          <label className="embedding-radio">
            <input
              type="radio"
              name="embedding-mode"
              value="builtin"
              checked={mode === "builtin"}
              onChange={() => {
                setMode("builtin");
                setDraftError(null);
                controller.setNotice(null);
              }}
            />
            <span>
              <strong>{t("settings.embedding.provider.builtinOnnx")}</strong>
              <small>{t("settings.embedding.mode.builtinHint")}</small>
            </span>
          </label>
          <label className="embedding-radio">
            <input
              type="radio"
              name="embedding-mode"
              value="provider"
              checked={mode === "provider"}
              onChange={() => {
                setMode("provider");
                setDraftError(null);
                controller.setNotice(null);
                pendingFormScroll.current = true;
              }}
            />
            <span>
              <strong>{t("settings.embedding.mode.providerLabel")}</strong>
              <small>{t("settings.embedding.mode.providerHint")}</small>
            </span>
          </label>
        </div>
      </fieldset>

      {mode === "builtin" ? (
        <section className="settings-section" aria-labelledby="builtin-models">
          <div className="settings-section-title">
            <h4 id="builtin-models">{t("settings.embedding.builtin.title")}</h4>
            <span className="settings-badge">
              {t("settings.embedding.builtin.current", {
                provider:
                  PROVIDER_LABELS[page.settings.provider] ??
                  page.settings.provider,
              })}
            </span>
          </div>
          <p className="settings-hint">{t("settings.embedding.builtin.hint")}</p>
          <div className="embedding-models">
            {sortEmbeddingModelsForLocale(page.models.models, locale).map(
              (entry) => {
                const selected = entry.selected || entry.id === selectedBuiltin;
                const isDownloading =
                  controller.downloading && progress?.modelId === entry.id;
                const displayed = displayEmbeddingModel(entry, locale);
                return (
                  <article
                    key={entry.id}
                    className={`embedding-model-card${selected ? " is-selected" : ""}`}
                    aria-label={displayed.name}
                  >
                    <header>
                      <div>
                        <h5>{displayed.name}</h5>
                        <p>{displayed.description}</p>
                      </div>
                      {displayed.badgeLabel || selected ? (
                        <div className="embedding-model-badges">
                          {displayed.badgeLabel ? (
                            <span
                              className={`settings-badge${
                                displayed.badge === "lightweight"
                                  ? " settings-badge-muted"
                                  : ""
                              }`}
                            >
                              {displayed.badgeLabel}
                            </span>
                          ) : null}
                          {selected ? (
                            <span className="settings-badge">
                              {t("settings.embedding.model.inUseBadge")}
                            </span>
                          ) : null}
                        </div>
                      ) : null}
                    </header>
                    <dl className="embedding-model-meta">
                      <div>
                        <dt>{t("settings.embedding.meta.dimensions")}</dt>
                        <dd>{entry.dimensions}</dd>
                      </div>
                      <div>
                        <dt>{t("settings.embedding.meta.context")}</dt>
                        <dd>{entry.maxTokens} tokens</dd>
                      </div>
                      <div>
                        <dt>{t("settings.embedding.meta.size")}</dt>
                        <dd>{formatBytes(entry.downloadBytes)}</dd>
                      </div>
                      <div>
                        <dt>{t("settings.embedding.meta.languages")}</dt>
                        <dd>{displayed.languages}</dd>
                      </div>
                      <div>
                        <dt>{t("settings.embedding.meta.license")}</dt>
                        <dd>
                          <a
                            href={entry.licenseUrl}
                            target="_blank"
                            rel="noreferrer"
                          >
                            {entry.license}
                          </a>
                        </dd>
                      </div>
                    </dl>
                    {isDownloading && progress ? (
                      <div className="embedding-progress">
                        <progress
                          max={100}
                          value={formatPercent(progress)}
                          aria-label={t(
                            "settings.embedding.download.progressAria",
                            {
                              name: displayed.name,
                            },
                          )}
                        />
                      <div className="embedding-progress-text">
                        <span>
                          {t("settings.embedding.download.bytesProgress", {
                            downloaded: formatBytes(progress.downloadedBytes),
                            total: formatBytes(progress.totalBytes),
                            percent: formatPercent(progress).toFixed(0),
                          })}
                        </span>
                        <span>
                          {progress.file ||
                            t("settings.embedding.download.preparing")}{" "}
                          · {progress.filesDone}/{progress.filesTotal}
                        </span>
                      </div>
                      <button
                        type="button"
                        className="text-button"
                        onClick={() => void controller.cancelDownload()}
                      >
                        {t("settings.embedding.download.cancel")}
                      </button>
                    </div>
                  ) : (
                    <footer className="embedding-model-actions">
                      {entry.installed ? (
                        <>
                          <button
                            type="button"
                            className="primary-button primary-button-small"
                            onClick={() => void handleUseModel(entry)}
                            disabled={
                              selected || controller.saving || controller.downloading
                            }
                          >
                            {selected
                              ? t("settings.embedding.model.inUseButton")
                              : t("settings.embedding.model.use")}
                          </button>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => void controller.verifyModel(entry.id)}
                          >
                            {t("settings.embedding.model.verify")}
                          </button>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => void controller.deleteModel(entry.id)}
                            disabled={
                              selected ||
                              controller.saving ||
                              controller.downloading
                            }
                            title={
                              selected
                                ? t("settings.embedding.model.deleteActiveTitle")
                                : undefined
                            }
                          >
                            {t("settings.embedding.model.delete")}
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          className="primary-button primary-button-small"
                          onClick={() => void controller.download(entry.id)}
                          disabled={controller.downloading || mock}
                          title={
                            mock
                              ? t("settings.embedding.model.downloadMockTitle")
                              : undefined
                          }
                        >
                          {t("settings.embedding.model.download")}
                        </button>
                      )}
                    </footer>
                  )}
                </article>
              );
            })}
          </div>
          <fieldset
            className="settings-section embedding-mode"
            disabled={deviceDisabled}
            aria-labelledby="embedding-device-title"
          >
            <legend className="settings-section-title">
              <h4 id="embedding-device-title">
                {t("settings.embedding.device.title")}
              </h4>
            </legend>
            <div className="embedding-mode-options">
              {deviceOptions.map((option) => (
                <label className="embedding-radio" key={option.value}>
                  <input
                    type="radio"
                    name="embedding-device"
                    value={option.value}
                    checked={device === option.value}
                    onChange={() => void handleDeviceChange(option.value)}
                  />
                  <span>
                    <strong>{option.label}</strong>
                    <small>{option.hint}</small>
                  </span>
                </label>
              ))}
            </div>
            {deviceLocked ? (
              <p className="settings-hint">
                {t("settings.embedding.device.lockedHint")}
              </p>
            ) : null}
            <p className="settings-hint" role="status">
              {page.runtime.fallbackReason
                ? t("settings.embedding.device.currentWithReason", {
                    device: runtimeDevice,
                    reason: page.runtime.fallbackReason,
                  })
                : t("settings.embedding.device.current", {
                    device: runtimeDevice,
                  })}
            </p>
          </fieldset>
        </section>
      ) : (
        <form
          className="settings-section"
          ref={providerFormRef}
          aria-labelledby="provider-embedding"
          noValidate
          onSubmit={handleProviderSubmit}
        >
          <div className="settings-section-title">
            <h4 id="provider-embedding">
              {t("settings.embedding.external.title")}
            </h4>
          </div>
          <p className="settings-hint">{t("settings.embedding.external.hint")}</p>
          <div className="settings-grid">
            <label className="settings-field">
              <span>{t("settings.embedding.external.providerLabel")}</span>
              <select
                value={provider}
                onChange={(event) => {
                  const next = event.target.value as
                    | "ollama"
                    | "openai_compatible";
                  setProvider(next);
                  setDimensions(next === "ollama" ? "1024" : "1536");
                  if (next === "ollama" && !baseUrl) {
                    setBaseUrl("http://127.0.0.1:11434");
                  }
                }}
                aria-label={t("settings.embedding.external.providerAria")}
              >
                <option value="ollama">
                  {t("settings.embedding.provider.ollamaLocal")}
                </option>
                <option value="openai_compatible">
                  {t("settings.embedding.provider.openaiCompatible")}
                </option>
              </select>
            </label>
            <label className="settings-field">
              <span>{t("settings.embedding.meta.model")}</span>
              <input
                value={model}
                onChange={(event) => setModel(event.target.value)}
                placeholder={provider === "ollama" ? "bge-m3" : "text-embedding-3-small"}
                aria-label={t("settings.embedding.external.modelAria")}
              />
            </label>
            <label className="settings-field">
              <span>{t("settings.embedding.meta.dimensions")}</span>
              <input
                type="number"
                min={16}
                max={8192}
                value={dimensions}
                onChange={(event) => setDimensions(event.target.value)}
                aria-label={t("settings.embedding.external.dimensionsAria")}
              />
            </label>
            <label className="settings-field settings-field-wide">
              <span>Base URL</span>
              <input
                value={baseUrl}
                onChange={(event) => setBaseUrl(event.target.value)}
                placeholder={
                  provider === "ollama"
                    ? "http://127.0.0.1:11434"
                    : "https://api.openai.com/v1"
                }
                aria-label={t("settings.embedding.external.baseUrlAria")}
              />
            </label>
            <label className="settings-field settings-field-wide">
              <span>{t("settings.embedding.external.apiKeyEnvLabel")}</span>
              <input
                value={apiKeyEnv}
                onChange={(event) => setApiKeyEnv(event.target.value)}
                placeholder={t("settings.embedding.external.apiKeyEnvPlaceholder")}
                aria-label={t("settings.embedding.external.apiKeyEnvAria")}
              />
            </label>
          </div>
          {draftError ? (
            <p className="field-error" role="alert">
              {draftError}
            </p>
          ) : null}
          <footer className="settings-actions">
            <button type="button" className="text-button" onClick={onRefresh}>
              {t("settings.embedding.external.reload")}
            </button>
            <div className="quick-buttons">
              {embedded ? null : (
                <button type="button" className="text-button" onClick={onClose}>
                  {t("settings.embedding.external.cancel")}
                </button>
              )}
              <button
                type="submit"
                className="primary-button primary-button-small"
                disabled={controller.saving || !providerDirty}
              >
                {controller.saving
                  ? t("settings.embedding.external.saving")
                  : embedded
                    ? t("settings.embedding.external.saveEmbedded")
                    : t("settings.embedding.external.save")}
              </button>
            </div>
          </footer>
        </form>
      )}

      <section className="settings-section" aria-labelledby="vector-status">
        <div className="settings-section-title">
          <h4 id="vector-status">{t("settings.embedding.vector.title")}</h4>
          <span className="settings-badge">
            {VECTOR_STATUS_LABELS[page.vector.status] ?? page.vector.status}
          </span>
        </div>
        <dl className="embedding-vector-meta">
          <div>
            <dt>{t("settings.embedding.vector.generation")}</dt>
            <dd>{page.vector.generation}</dd>
          </div>
          <div>
            <dt>{t("settings.embedding.vector.indexGeneration")}</dt>
            <dd>{page.vector.indexGeneration}</dd>
          </div>
          <div>
            <dt>{t("settings.embedding.vector.providerId")}</dt>
            <dd>{page.vector.providerId || "—"}</dd>
          </div>
          <div>
            <dt>{t("settings.embedding.meta.model")}</dt>
            <dd>{page.vector.model || "—"}</dd>
          </div>
          {page.settings.provider === "builtin_onnx" ? (
            <div>
              <dt>{t("settings.embedding.device.title")}</dt>
              <dd>{runtimeDevice}</dd>
            </div>
          ) : null}
          <div>
            <dt>{t("settings.embedding.meta.dimensions")}</dt>
            <dd>{page.vector.dimensions || "—"}</dd>
          </div>
          <div>
            <dt>{t("settings.embedding.vector.coverage")}</dt>
            <dd>
              {page.vector.chunkCount}/{page.vector.expectedChunkCount}
            </dd>
          </div>
        </dl>
        {problem ? (
          <p className="embedding-vector-warning" role="status">
            {problem}
          </p>
        ) : (
          <p className="settings-hint">
            {t("settings.embedding.vector.healthyHint")}
          </p>
        )}
        {controller.rebuilding ? (
          <div className="embedding-progress" role="status">
            <progress
              max={100}
              value={rebuildPercent(
                controller.rebuildProgress ?? {
                  active: true,
                  completedChunks: 0,
                  totalChunks: 0,
                },
              )}
              aria-label={t("settings.embedding.rebuild.progressAria")}
            />
            <div className="embedding-progress-text">
              <span>
                {controller.rebuildProgress?.totalChunks
                  ? tPlural(
                      "settings.embedding.rebuild.chunksProgress",
                      controller.rebuildProgress.totalChunks,
                      { completed: controller.rebuildProgress.completedChunks },
                    )
                  : t("settings.embedding.rebuild.counting")}
              </span>
              <span>
                {controller.rebuildProgress?.totalChunks
                  ? `${rebuildPercent(controller.rebuildProgress).toFixed(0)}%`
                  : ""}
              </span>
            </div>
          </div>
        ) : null}
        <footer className="embedding-vector-actions">
          <button
            type="button"
            className="text-button"
            onClick={onRefresh}
            disabled={controller.rebuilding}
          >
            {t("settings.embedding.rebuild.refresh")}
          </button>
          <button
            type="button"
            className="primary-button primary-button-small"
            onClick={() => void controller.rebuild()}
            disabled={controller.rebuilding || controller.downloading}
          >
            {controller.rebuilding
              ? t("settings.embedding.rebuild.rebuilding")
              : t("settings.embedding.rebuild.action")}
          </button>
        </footer>
      </section>
    </div>
  );
}
