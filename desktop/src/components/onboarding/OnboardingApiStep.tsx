import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  ModelProviderKind,
  TestWebToolsResult,
  WebToolsSettings,
} from "../../bridge/types";
import {
  DEFAULT_MODEL_PRESET,
  DEFAULT_WEB_TOOLS_SETTINGS,
  MODEL_PROVIDER_PRESETS,
} from "../../bridge/types";
import {
  DEFAULT_REASONING_EFFORT,
  DEFAULT_VISION_ENABLED,
  nextProviderId,
  toDraft,
  toProviderInputs,
  uniqueModels,
} from "../../lib/providerRules";
import { secretStorageLabel } from "../../lib/platform";
import { t as translate, useI18n } from "../../i18n";
import type { ProviderDraft } from "../../lib/providerRules";
import type { ModelsController } from "../SettingsDialog";

export interface OnboardingApiStepProps {
  bridge: DesktopBridge;
  models: ModelsController;
  mock: boolean;
  onRefresh: () => void;
}

function findProviderForKind(
  providers: ModelsController["settings"]["providers"],
  activeProviderId: string,
  kind: ModelProviderKind,
) {
  return (
    providers.find((item) => item.id === activeProviderId && item.kind === kind) ??
    providers.find((item) => item.kind === kind) ??
    null
  );
}

/**
 * 初次使用向导第 2 页「API 设置」交互卡片：
 * - 支持选择内置提供商预设、填写 Base URL / 模型 / API Key（支持获取模型与测试连接）；
 * - 保存时保留已有提供商并按先写配置再写密钥顺序提交；
 * - 底部提供可折叠的 DeepSeek 联网抓取（可选）配置。
 */
export function OnboardingApiStep({
  bridge,
  models,
  mock,
  onRefresh,
}: OnboardingApiStepProps) {
  const { t, tPlural } = useI18n();
  const initialProvider =
    models.settings.providers.find(
      (item) => item.id === models.settings.activeProvider,
    ) ??
    models.settings.providers[0] ??
    null;
  const initialKind: ModelProviderKind =
    initialProvider?.kind ?? DEFAULT_MODEL_PRESET.kind;
  const initialPreset =
    MODEL_PROVIDER_PRESETS.find((item) => item.kind === initialKind) ??
    DEFAULT_MODEL_PRESET;

  const [selectedKind, setSelectedKind] =
    useState<ModelProviderKind>(initialKind);
  const [baseUrl, setBaseUrl] = useState(
    initialProvider?.baseUrl ?? initialPreset.baseUrl,
  );
  const [model, setModel] = useState(
    initialProvider?.model ?? initialPreset.model,
  );
  const [apiKeyEnv, setApiKeyEnv] = useState(
    initialProvider?.apiKeyEnv ?? initialPreset.apiKeyEnv,
  );
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [touched, setTouched] = useState(false);

  const [fetchingModels, setFetchingModels] = useState(false);
  const [fetchedModels, setFetchedModels] = useState<string[]>([]);
  const [fetchError, setFetchError] = useState<string | null>(null);

  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);

  const [savingModel, setSavingModel] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saveNotice, setSaveNotice] = useState<string | null>(null);

  // 可选折叠：DeepSeek 联网抓取配置
  const [webToolsOpen, setWebToolsOpen] = useState(false);
  const [webSettings, setWebSettings] = useState<WebToolsSettings | null>(null);
  const [webLoading, setWebLoading] = useState(false);
  const [webEnabled, setWebEnabled] = useState(
    DEFAULT_WEB_TOOLS_SETTINGS.enabled,
  );
  const [webBaseUrl, setWebBaseUrl] = useState(
    DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl,
  );
  const [webApiKey, setWebApiKey] = useState("");
  const [webSaving, setWebSaving] = useState(false);
  const [webTesting, setWebTesting] = useState(false);
  const [webError, setWebError] = useState<string | null>(null);
  const [webNotice, setWebNotice] = useState<string | null>(null);
  const [webTestResult, setWebTestResult] =
    useState<TestWebToolsResult | null>(null);

  const hydratedRef = useRef(false);
  const webLoadedRef = useRef(false);
  const webReqRef = useRef(0);
  const webExplicitToggleRef = useRef(false);

  const hydrateForKind = useCallback(
    (
      kind: ModelProviderKind,
      settings: ModelsController["settings"],
    ) => {
      const matched = findProviderForKind(
        settings.providers,
        settings.activeProvider,
        kind,
      );
      const preset =
        MODEL_PROVIDER_PRESETS.find((item) => item.kind === kind) ??
        DEFAULT_MODEL_PRESET;
      setSelectedKind(kind);
      setBaseUrl(matched ? matched.baseUrl : preset.baseUrl);
      setModel(matched ? matched.model : preset.model);
      setApiKeyEnv(matched ? matched.apiKeyEnv : preset.apiKeyEnv);
    },
    [],
  );

  // 当引导打开且服务端模型设置首次就绪时，按已有提供商同步初始表单（若用户尚未编辑）。
  useEffect(() => {
    if (
      models.providerState === "ready" &&
      !touched &&
      !hydratedRef.current
    ) {
      hydratedRef.current = true;
      const preferred =
        models.settings.providers.find(
          (item) => item.id === models.settings.activeProvider,
        ) ??
        models.settings.providers[0] ??
        null;
      if (preferred) {
        hydrateForKind(preferred.kind, models.settings);
      }
    }
  }, [hydrateForKind, models.providerState, models.settings, touched]);

  // 组件卸载时清空暂存密钥。
  useEffect(() => {
    return () => {
      setApiKeyDraft("");
      setWebApiKey("");
    };
  }, []);

  const existingMatched = findProviderForKind(
    models.settings.providers,
    models.settings.activeProvider,
    selectedKind,
  );

  const handleSelectKind = (kind: ModelProviderKind) => {
    setTouched(false);
    hydrateForKind(kind, models.settings);
    setApiKeyDraft("");
    setFetchedModels([]);
    setFetchError(null);
    setProbeResult(null);
    setSaveError(null);
    setSaveNotice(null);
  };

  const handleFetchModels = async () => {
    if (fetchingModels) {
      return;
    }
    const trimmedBase = baseUrl.trim().replace(/\/+$/, "");
    if (selectedKind !== "ollama" && !trimmedBase) {
      setFetchError(t("onboarding.api.error.baseUrlRequired"));
      return;
    }
    setFetchingModels(true);
    setFetchError(null);
    try {
      const result = await models.onListModels({
        providerId: existingMatched?.id,
        provider: selectedKind,
        baseUrl: trimmedBase,
        apiKeyEnv: apiKeyEnv.trim(),
        ...(apiKeyDraft.trim() ? { apiKey: apiKeyDraft.trim() } : {}),
      });
      setFetchedModels(result.models);
      if (result.models.length > 0 && !model.trim()) {
        setModel(result.models[0]!);
      }
    } catch (err) {
      setFetchError(describeError(err, t("onboarding.api.error.fetchModels")));
    } finally {
      setFetchingModels(false);
    }
  };

  const handleTestModel = async () => {
    if (probing) {
      return;
    }
    const trimmedModel = model.trim();
    const trimmedBase = baseUrl.trim().replace(/\/+$/, "");
    if (!trimmedModel) {
      setProbeResult({
        ok: false,
        message: t("onboarding.api.error.modelRequiredFirst"),
      });
      return;
    }
    if (selectedKind !== "ollama" && !trimmedBase) {
      setProbeResult({
        ok: false,
        message: t("onboarding.api.error.baseUrlRequired"),
      });
      return;
    }
    setProbing(true);
    setProbeResult(null);
    try {
      const probe = await models.onTestModel({
        providerId: existingMatched?.id,
        provider: selectedKind,
        model: trimmedModel,
        baseUrl: trimmedBase,
        apiKeyEnv: apiKeyEnv.trim(),
        reasoningEffort:
          existingMatched?.reasoningEffort ?? DEFAULT_REASONING_EFFORT,
        ...(apiKeyDraft.trim() ? { apiKey: apiKeyDraft.trim() } : {}),
      });
      setProbeResult({
        ok: true,
        message: probe.reply.trim()
          ? t("onboarding.api.probeSuccessReply", { reply: probe.reply.trim() })
          : t("onboarding.api.probeSuccess"),
      });
    } catch (err) {
      setProbeResult({
        ok: false,
        message: describeError(err, t("onboarding.api.error.probeFailed")),
      });
    } finally {
      setProbing(false);
    }
  };

  const handleSaveModel = async () => {
    if (savingModel || models.savingModel) {
      return;
    }
    const trimmedModel = model.trim();
    const trimmedBase = baseUrl.trim().replace(/\/+$/, "");
    if (!trimmedModel) {
      setSaveError(t("onboarding.api.error.modelRequired"));
      setSaveNotice(null);
      return;
    }
    if (selectedKind !== "ollama" && !trimmedBase) {
      setSaveError(t("onboarding.api.error.baseUrlRequiredNonOllama"));
      setSaveNotice(null);
      return;
    }

    const preset =
      MODEL_PROVIDER_PRESETS.find((item) => item.kind === selectedKind) ??
      DEFAULT_MODEL_PRESET;
    const existingDrafts = models.settings.providers.map(toDraft);

    let targetId: string;
    let nextDrafts: ProviderDraft[];
    if (existingMatched) {
      targetId = existingMatched.id;
      nextDrafts = existingDrafts.map((item) =>
        item.id === targetId
          ? {
              ...item,
              model: trimmedModel,
              enabledModels: uniqueModels([
                ...item.enabledModels,
                trimmedModel,
              ]),
              baseUrl: trimmedBase,
              apiKeyEnv: apiKeyEnv.trim(),
            }
          : item,
      );
    } else {
      targetId = nextProviderId(selectedKind, existingDrafts);
      nextDrafts = [
        ...existingDrafts,
        {
          id: targetId,
          label: preset.label,
          kind: selectedKind,
          model: trimmedModel,
          enabledModels: [trimmedModel],
          baseUrl: trimmedBase,
          apiKeyEnv: apiKeyEnv.trim(),
          reasoningEffort: DEFAULT_REASONING_EFFORT,
          visionEnabled: DEFAULT_VISION_ENABLED,
          persisted: false,
          apiKeyConfigured: false,
          apiKeySource: "none",
          available: false,
          apiKeyDraft: "",
          clearKey: false,
          showKey: false,
        },
      ];
    }

    const providerInputs = toProviderInputs(nextDrafts);
    const trimmedKey = apiKeyDraft.trim();

    setSavingModel(true);
    setSaveError(null);
    setSaveNotice(null);
    try {
      await models.onSaveProviders(providerInputs, targetId);
      if (trimmedKey) {
        await models.onSaveProviderKey({
          providerId: targetId,
          apiKey: trimmedKey,
        });
      }
      setApiKeyDraft("");
      setTouched(false);
      setSaveNotice(
        trimmedKey
          ? t("onboarding.api.savedWithKey")
          : t("onboarding.api.savedWithoutKey"),
      );
    } catch (err) {
      setSaveError(describeError(err, t("onboarding.api.error.saveModel")));
    } finally {
      setSavingModel(false);
    }
  };

  // 展开 DeepSeek 联网抓取折叠区时按需读取设置
  const loadWebTools = useCallback(async () => {
    const reqId = ++webReqRef.current;
    setWebLoading(true);
    setWebError(null);
    try {
      const next = await bridge.getWebToolsSettings();
      if (reqId !== webReqRef.current) {
        return;
      }
      webLoadedRef.current = true;
      webExplicitToggleRef.current = false;
      setWebSettings(next);
      setWebEnabled(next.enabled);
      setWebBaseUrl(next.deepseekBaseUrl);
    } catch (err) {
      if (reqId === webReqRef.current) {
        setWebError(
          describeError(err, translate("onboarding.api.error.loadWeb")),
        );
      }
    } finally {
      if (reqId === webReqRef.current) {
        setWebLoading(false);
      }
    }
  }, [bridge]);

  const handleToggleWebTools = () => {
    const nextOpen = !webToolsOpen;
    setWebToolsOpen(nextOpen);
    if (nextOpen && !webLoadedRef.current) {
      void loadWebTools();
    }
  };

  const handleSaveWebTools = async () => {
    if (webSaving || webTesting) {
      return;
    }
    setWebSaving(true);
    setWebError(null);
    setWebNotice(null);
    try {
      const trimmedKey = webApiKey.trim();
      const updated = await bridge.updateWebToolsSettings({
        enabled: webEnabled,
        deepseekBaseUrl: webBaseUrl.trim(),
        ...(trimmedKey ? { apiKey: trimmedKey } : {}),
      });
      webLoadedRef.current = true;
      webExplicitToggleRef.current = false;
      setWebSettings(updated);
      setWebEnabled(updated.enabled);
      setWebBaseUrl(updated.deepseekBaseUrl);
      setWebApiKey("");
      setWebNotice(t("onboarding.api.webSaved"));
    } catch (err) {
      setWebError(describeError(err, t("onboarding.api.error.saveWeb")));
    } finally {
      setWebSaving(false);
    }
  };

  const handleTestWebTools = async () => {
    if (webSaving || webTesting) {
      return;
    }
    setWebTesting(true);
    setWebError(null);
    setWebNotice(null);
    setWebTestResult(null);
    try {
      const res = await bridge.testWebTools({
        deepseekBaseUrl: webBaseUrl.trim() || undefined,
        apiKey: webApiKey.trim() || undefined,
      });
      setWebTestResult(res);
    } catch (err) {
      setWebError(describeError(err, t("onboarding.api.error.testWeb")));
    } finally {
      setWebTesting(false);
    }
  };

  const busyModel = savingModel || models.savingModel;
  const webReady = Boolean(webSettings?.enabled && webSettings?.apiKeyConfigured);

  return (
    <div className="onboarding-setup-stack">
      <div className="onboarding-setup-card">
        <div className="onboarding-setup-head">
          <strong>{t("onboarding.api.modelCard.title")}</strong>
          <span
            className={`onboarding-status-badge${models.settings.available ? " is-ready" : ""}`}
          >
            {models.settings.available
              ? t("onboarding.api.status.ready")
              : t("onboarding.api.status.optional")}
          </span>
        </div>

        {models.providerError ? (
          <div className="onboarding-feedback is-error" role="alert">
            <span>{models.providerError}</span>
            <button
              type="button"
              className="text-button"
              onClick={onRefresh}
            >
              {t("onboarding.api.retryLoad")}
            </button>
          </div>
        ) : null}

        <div
          className="onboarding-preset-group"
          role="radiogroup"
          aria-label={t("onboarding.api.presetGroupLabel")}
        >
          {MODEL_PROVIDER_PRESETS.map((preset) => {
            const active = selectedKind === preset.kind;
            return (
              <button
                key={preset.kind}
                type="button"
                role="radio"
                aria-checked={active}
                className={`onboarding-preset-btn${active ? " is-active" : ""}`}
                disabled={busyModel}
                onClick={() => handleSelectKind(preset.kind)}
              >
                <strong>{preset.label}</strong>
                <span>
                  {preset.kind === "ollama"
                    ? t("onboarding.api.preset.ollamaHint")
                    : preset.kind === "opencode_go"
                      ? t("onboarding.api.preset.opencodeGoHint")
                      : t("onboarding.api.preset.openaiCompatibleHint")}
                </span>
              </button>
            );
          })}
        </div>

        <div className="onboarding-field-grid">
          <div className="onboarding-field">
            <label htmlFor="onboarding-model-base-url">Base URL</label>
            <input
              id="onboarding-model-base-url"
              type="text"
              inputMode="url"
              spellCheck={false}
              disabled={busyModel}
              placeholder={
                selectedKind === "ollama"
                  ? "http://127.0.0.1:11434"
                  : "https://api.openai.com/v1"
              }
              value={baseUrl}
              onChange={(event) => {
                setTouched(true);
                setBaseUrl(event.target.value);
                setProbeResult(null);
                setSaveNotice(null);
                setSaveError(null);
              }}
            />
          </div>

          <div className="onboarding-field">
            <label htmlFor="onboarding-model-name">
              {t("onboarding.api.field.model")}
            </label>
            <div className="onboarding-model-row">
              <input
                id="onboarding-model-name"
                type="text"
                spellCheck={false}
                disabled={busyModel}
                placeholder={t("onboarding.api.field.modelPlaceholder")}
                value={model}
                onChange={(event) => {
                  setTouched(true);
                  setModel(event.target.value);
                  setProbeResult(null);
                  setSaveNotice(null);
                  setSaveError(null);
                }}
              />
              <button
                type="button"
                className="ghost-button compact-btn"
                disabled={busyModel || fetchingModels}
                onClick={() => void handleFetchModels()}
              >
                {fetchingModels
                  ? t("onboarding.api.fetchingModels")
                  : t("onboarding.api.fetchModels")}
              </button>
            </div>
          </div>

          {fetchedModels.length > 0 ? (
            <div
              className="onboarding-candidate-chips"
              aria-label={t("onboarding.api.candidatesLabel")}
            >
              {fetchedModels.slice(0, 6).map((candidate) => (
                <button
                  key={candidate}
                  type="button"
                  className={`onboarding-candidate-chip${model.trim() === candidate ? " is-active" : ""}`}
                  onClick={() => {
                    setTouched(true);
                    setModel(candidate);
                    setProbeResult(null);
                  }}
                >
                  {candidate}
                </button>
              ))}
            </div>
          ) : null}

          <div className="onboarding-field">
            <label htmlFor="onboarding-model-api-key">
              {selectedKind === "ollama"
                ? t("onboarding.api.field.apiKeyOllama")
                : "API Key"}
            </label>
            <input
              id="onboarding-model-api-key"
              type="password"
              autoComplete="new-password"
              spellCheck={false}
              disabled={busyModel}
              placeholder={
                existingMatched?.apiKeyConfigured
                  ? t("onboarding.api.field.apiKeyConfiguredPlaceholder")
                  : selectedKind === "ollama"
                    ? t("onboarding.api.field.apiKeyOllamaPlaceholder")
                    : t("onboarding.api.field.apiKeyPlaceholder", {
                        storage: secretStorageLabel(),
                      })
              }
              value={apiKeyDraft}
              onChange={(event) => {
                setTouched(true);
                setApiKeyDraft(event.target.value);
                setProbeResult(null);
                setSaveNotice(null);
                setSaveError(null);
              }}
            />
          </div>
        </div>

        {fetchError ? (
          <p className="onboarding-feedback is-error" role="alert">
            {fetchError}
          </p>
        ) : null}
        {probeResult ? (
          <p
            className={`onboarding-feedback${probeResult.ok ? " is-status" : " is-error"}`}
            role={probeResult.ok ? "status" : "alert"}
          >
            {probeResult.message}
          </p>
        ) : null}
        {saveError ? (
          <p className="onboarding-feedback is-error" role="alert">
            {saveError}
          </p>
        ) : null}
        {saveNotice ? (
          <p className="onboarding-feedback is-status" role="status">
            {saveNotice}
          </p>
        ) : null}

        <div className="onboarding-setup-actions">
          <button
            type="button"
            className="ghost-button compact-btn"
            disabled={busyModel || probing}
            onClick={() => void handleTestModel()}
          >
            {probing
              ? t("onboarding.api.testing")
              : t("onboarding.api.testConnection")}
          </button>
          <button
            type="button"
            className="primary-button compact-btn"
            disabled={busyModel || models.providerState === "loading"}
            onClick={() => void handleSaveModel()}
          >
            {busyModel
              ? t("onboarding.api.saving")
              : t("onboarding.api.saveModel")}
          </button>
        </div>
      </div>

      <div className="onboarding-setup-card is-collapsible">
        <button
          type="button"
          className="onboarding-collapsible-trigger"
          aria-expanded={webToolsOpen}
          onClick={handleToggleWebTools}
        >
          <span className="onboarding-collapsible-title">
            <strong>{t("onboarding.api.webCard.title")}</strong>
            <small>{t("onboarding.api.webCard.subtitle")}</small>
          </span>
          <span className="onboarding-collapsible-right">
            <span
              className={`onboarding-status-badge${webReady ? " is-ready" : ""}`}
            >
              {webReady
                ? t("onboarding.api.status.enabled")
                : t("onboarding.api.status.builtinFetch")}
            </span>
            <span className="onboarding-chevron" aria-hidden="true">
              {webToolsOpen ? "▾" : "▸"}
            </span>
          </span>
        </button>

        {webToolsOpen ? (
          <div className="onboarding-collapsible-body">
            {webLoading && !webSettings ? (
              <p className="onboarding-inline-hint" role="status">
                {t("onboarding.api.webLoading")}
              </p>
            ) : null}

            <label
              className="onboarding-toggle-row"
              htmlFor="onboarding-webtools-enabled"
            >
              <span>{t("onboarding.api.field.webEnabled")}</span>
              <input
                id="onboarding-webtools-enabled"
                type="checkbox"
                checked={webEnabled}
                disabled={webSaving || webTesting}
                onChange={(event) => {
                  webExplicitToggleRef.current = true;
                  setWebEnabled(event.target.checked);
                  setWebNotice(null);
                }}
              />
            </label>

            <div className="onboarding-field-grid">
              <div className="onboarding-field">
                <label htmlFor="onboarding-webtools-key">
                  {t("onboarding.api.field.webApiKey")}
                </label>
                <input
                  id="onboarding-webtools-key"
                  type="password"
                  autoComplete="new-password"
                  spellCheck={false}
                  disabled={webSaving || webTesting}
                  placeholder={
                    webSettings?.apiKeyConfigured
                      ? t("onboarding.api.field.apiKeyConfiguredPlaceholder")
                      : t("onboarding.api.field.webApiKeyPlaceholder")
                  }
                  value={webApiKey}
                  onChange={(event) => {
                    const next = event.target.value;
                    setWebApiKey(next);
                    if (
                      next.trim() &&
                      !webEnabled &&
                      !webExplicitToggleRef.current
                    ) {
                      setWebEnabled(true);
                    }
                    setWebNotice(null);
                  }}
                />
              </div>

              <div className="onboarding-field">
                <label htmlFor="onboarding-webtools-url">
                  {t("onboarding.api.field.webBaseUrl")}
                </label>
                <input
                  id="onboarding-webtools-url"
                  type="url"
                  spellCheck={false}
                  disabled={webSaving || webTesting}
                  value={webBaseUrl}
                  onChange={(event) => {
                    setWebBaseUrl(event.target.value);
                    setWebNotice(null);
                  }}
                />
              </div>
            </div>

            {webTestResult ? (
              <p className="onboarding-feedback is-status" role="status">
                {tPlural(
                  "onboarding.api.webTestSuccess",
                  webTestResult.contentChars,
                  {
                    title:
                      webTestResult.fetchedTitle ?? t("onboarding.api.untitled"),
                  },
                )}
              </p>
            ) : null}
            {webError ? (
              <p className="onboarding-feedback is-error" role="alert">
                {webError}
              </p>
            ) : null}
            {webNotice ? (
              <p className="onboarding-feedback is-status" role="status">
                {webNotice}
              </p>
            ) : null}

            <div className="onboarding-setup-actions">
              <button
                type="button"
                className="ghost-button compact-btn"
                disabled={webSaving || webTesting}
                onClick={() => void handleTestWebTools()}
              >
                {webTesting
                  ? t("onboarding.api.testing")
                  : t("onboarding.api.testWeb")}
              </button>
              <button
                type="button"
                className="primary-button compact-btn"
                disabled={webSaving || webTesting}
                onClick={() => void handleSaveWebTools()}
              >
                {webSaving
                  ? t("onboarding.api.saving")
                  : t("onboarding.api.saveWeb")}
              </button>
            </div>
          </div>
        ) : null}
      </div>

      {mock ? (
        <p className="onboarding-inline-hint">
          {t("onboarding.api.mockHint")}
        </p>
      ) : null}
    </div>
  );
}
