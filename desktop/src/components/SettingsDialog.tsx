import { useEffect, useRef, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type {
  AsrEngineMode,
  ModelListInput,
  ModelListResult,
  ModelProbeInput,
  ModelProbeResult,
  ModelProvider,
  ModelSettings,
  ModelSettingsPatch,
  OcrEngineMode,
  ParsingSettings,
  ParsingStatus,
  StorageSettings,
} from "../bridge/types";
import { describeError } from "../bridge/DesktopBridge";
import { DEFAULT_MODEL_PRESET } from "../bridge/types";
import type { ParsingSettingsState } from "../hooks/useParsingSettings";
import type { ProviderStorageState } from "../hooks/useProviderStorageSettings";
import { ErrorNotice } from "./ErrorNotice";

interface SettingsDialogProps {
  open: boolean;
  settings: ParsingSettings;
  status: ParsingStatus | null;
  state: ParsingSettingsState;
  error: string | null;
  saving: boolean;
  model: ModelSettings;
  storage: StorageSettings | null;
  providerState: ProviderStorageState;
  providerError: string | null;
  savingModel: boolean;
  savingStorage: boolean;
  onClose: () => void;
  onRefresh: () => void;
  onSave: (patch: Partial<ParsingSettings>) => Promise<void>;
  onSaveModel: (patch: ModelSettingsPatch) => Promise<ModelSettings>;
  onListModels: (input: ModelListInput) => Promise<ModelListResult>;
  onTestModel: (input: ModelProbeInput) => Promise<ModelProbeResult>;
  onSaveStorage: (dataDir: string) => Promise<StorageSettings>;
  /** Mock 的设置同样只改内存，界面必须明确说明。 */
  mock?: boolean;
}

type SettingsSection = "model" | "storage" | "parsing";
type ModelDraft = Pick<
  ModelSettings,
  "provider" | "model" | "baseUrl" | "apiKeyEnv"
>;

const SECTIONS: { id: SettingsSection; label: string; description: string }[] = [
  { id: "model", label: "模型提供商", description: "连接方式与密钥" },
  { id: "storage", label: "数据存储", description: "目录与启动覆盖" },
  { id: "parsing", label: "解析引擎", description: "OCR 与 ASR" },
];

const PROVIDERS: {
  value: ModelProvider;
  label: string;
  description: string;
  model: string;
  baseUrl: string;
  apiKeyEnv: string;
}[] = [
  {
    value: "opencode_go",
    label: "OpenCode Go",
    description:
      "OpenCode Go 订阅通道；请使用 Go 专属 Base URL（/inference/go），按量付费端点会按余额计费。",
    model: "deepseek-v4.1-flash",
    baseUrl: "https://opencode.ai/inference/go/openai/v1",
    apiKeyEnv: "OPENCODE_API_KEY",
  },
  {
    value: "none",
    label: "离线模式",
    description: "默认选项；不调用云端模型，Agent 使用本地检索与提取式回答。",
    model: "",
    baseUrl: "",
    apiKeyEnv: "",
  },
  {
    value: "openai_compatible",
    label: "OpenAI 兼容",
    description: "连接兼容 /chat/completions 的远端或本地服务。",
    model: "",
    baseUrl: "",
    apiKeyEnv: "OPENAI_API_KEY",
  },
  {
    value: "ollama",
    label: "Ollama",
    description: "连接本机 Ollama 原生 /api/chat 端点，无需云端密钥。",
    model: "",
    baseUrl: "http://127.0.0.1:11434",
    apiKeyEnv: "",
  },
];

const OCR_MODES: { value: OcrEngineMode; label: string }[] = [
  { value: "auto", label: "自动（优先 Windows OCR）" },
  { value: "windows", label: "Windows 内置 OCR" },
  { value: "tesseract", label: "Tesseract（可选）" },
  { value: "off", label: "关闭 OCR" },
];

const ASR_MODES: { value: AsrEngineMode; label: string }[] = [
  { value: "auto", label: "自动检测已安装引擎" },
  { value: "faster_whisper", label: "faster-whisper（Python）" },
  { value: "whisper", label: "whisper CLI" },
  { value: "whisper_cpp", label: "whisper.cpp（whisper-cli）" },
  { value: "off", label: "关闭语音转写" },
];

const SOURCE_LABELS = {
  explicit: "显式 CLI 参数",
  environment: "环境变量覆盖",
  settings: "已保存设置",
  default: "默认目录",
};

function modelDraft(settings: ModelSettings): ModelDraft {
  return {
    provider: settings.provider,
    model: settings.model,
    baseUrl: settings.baseUrl,
    apiKeyEnv: settings.apiKeyEnv,
  };
}

/** 已启用的模型草稿；当前模型必须始终属于该池。 */
function enabledModelDraft(settings: ModelSettings): string[] {
  const models = [...settings.enabledModels];
  const active = settings.model.trim();
  if (models.length > 0 && active && !models.includes(active)) {
    models.unshift(active);
  }
  return models;
}

function storageDraftValue(storage: StorageSettings | null): string {
  if (!storage) {
    return "";
  }
  // 可更新时编辑 bootstrap 中的目标目录；锁定覆盖时只展示活动目录。
  return storage.canUpdate ? storage.configuredDataDir : storage.dataDir;
}

interface SettingsActionsProps {
  saving: boolean;
  refreshLabel: string;
  disabled?: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

function SettingsActions({
  saving,
  refreshLabel,
  disabled = false,
  onRefresh,
  onClose,
}: SettingsActionsProps) {
  return (
    <footer className="settings-actions">
      <button
        type="button"
        className="text-button"
        onClick={onRefresh}
        disabled={saving}
      >
        {refreshLabel}
      </button>
      <div className="quick-buttons">
        <button type="button" className="text-button" onClick={onClose}>
          取消
        </button>
        <button
          type="submit"
          className="primary-button primary-button-small"
          disabled={saving || disabled}
        >
          {saving ? "保存中…" : "保存设置"}
        </button>
      </div>
    </footer>
  );
}

export function SettingsDialog({
  open,
  settings,
  status,
  state,
  error,
  saving,
  model,
  storage,
  providerState,
  providerError,
  savingModel,
  savingStorage,
  onClose,
  onRefresh,
  onSave,
  onSaveModel,
  onListModels,
  onTestModel,
  onSaveStorage,
  mock = false,
}: SettingsDialogProps) {
  const [section, setSection] = useState<SettingsSection>("model");
  const [draft, setDraft] = useState<ParsingSettings>(settings);
  const [providerDraft, setProviderDraft] = useState<ModelDraft>(() =>
    modelDraft(model),
  );
  const [storageDraft, setStorageDraft] = useState(() =>
    storageDraftValue(storage),
  );
  const [apiKey, setApiKey] = useState("");
  const [clearApiKey, setClearApiKey] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [storageValidation, setStorageValidation] = useState<string | null>(null);
  const [enabledModels, setEnabledModels] = useState<string[]>([]);
  const [availableModels, setAvailableModels] = useState<string[] | null>(null);
  const [fetchingModels, setFetchingModels] = useState(false);
  const [modelListError, setModelListError] = useState<string | null>(null);
  const [probingModel, setProbingModel] = useState(false);
  const [probeResult, setProbeResult] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);
  const modelFetchRef = useRef(0);

  useEffect(() => {
    if (open) {
      setSection("model");
      setNotice(null);
    }
  }, [open]);

  useEffect(() => {
    if (open) {
      setDraft(settings);
    }
  }, [open, settings]);

  useEffect(() => {
    if (open) {
      setProviderDraft(modelDraft(model));
      setEnabledModels(enabledModelDraft(model));
      setProbeResult(null);
      setApiKey("");
      setClearApiKey(false);
    }
  }, [model, open]);

  useEffect(() => {
    if (!open) {
      // 关闭后丢弃上一次获取结果，重新打开时不展示过期列表。
      modelFetchRef.current += 1;
      setAvailableModels(null);
      setModelListError(null);
      setFetchingModels(false);
      setProbeResult(null);
      setProbingModel(false);
    }
  }, [open]);

  useEffect(() => {
    if (open) {
      setStorageDraft(storageDraftValue(storage));
      setStorageValidation(null);
    }
  }, [open, storage]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const handleKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose, open]);

  if (!open) {
    return null;
  }

  const selectSection = (next: SettingsSection) => {
    setSection(next);
    setNotice(null);
    setStorageValidation(null);
  };

  const handleSectionKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      nextIndex = (index + 1) % SECTIONS.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      nextIndex = (index - 1 + SECTIONS.length) % SECTIONS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = SECTIONS.length - 1;
    }
    if (nextIndex === null) {
      return;
    }
    event.preventDefault();
    const next = SECTIONS[nextIndex].id;
    selectSection(next);
    document.getElementById(`settings-tab-${next}`)?.focus();
  };

  const update = <K extends keyof ParsingSettings>(
    key: K,
    value: ParsingSettings[K],
  ) => {
    setNotice(null);
    setDraft((current) => ({ ...current, [key]: value }));
  };

  const updateProvider = <K extends keyof ModelDraft>(
    key: K,
    value: ModelDraft[K],
  ) => {
    setNotice(null);
    setProviderDraft((current) => ({ ...current, [key]: value }));
  };

  const handleProviderChange = (provider: ModelProvider) => {
    const preset = PROVIDERS.find((candidate) => candidate.value === provider);
    if (!preset) {
      return;
    }
    setProviderDraft({
      provider,
      model: preset.model,
      baseUrl: preset.baseUrl,
      apiKeyEnv: preset.apiKeyEnv,
    });
    setApiKey("");
    setClearApiKey(false);
    setNotice(null);
    // 模型池属于具体提供商，切换后必须重新获取。
    modelFetchRef.current += 1;
    setEnabledModels([]);
    setAvailableModels(null);
    setModelListError(null);
    setFetchingModels(false);
    setProbeResult(null);
    setProbingModel(false);
  };

  const handleParsingSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    try {
      await onSave(draft);
      setNotice("解析设置已保存，新收入的文件会使用新的引擎配置。");
    } catch {
      setNotice(null);
    }
  };

  const handleModelSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (providerState !== "ready") {
      return;
    }
    const patch: ModelSettingsPatch = {
      provider: providerDraft.provider,
      model: providerDraft.model.trim(),
      enabledModels: [...enabledModels],
      baseUrl: providerDraft.baseUrl.trim(),
      apiKeyEnv: providerDraft.apiKeyEnv.trim(),
    };
    if (providerDraft.provider !== "none") {
      if (clearApiKey) {
        patch.clearApiKey = true;
      } else if (apiKey.length > 0) {
        patch.apiKey = apiKey;
      }
    }
    try {
      await onSaveModel(patch);
      setApiKey("");
      setClearApiKey(false);
      setNotice(
        mock
          ? "内存 Mock 模型配置已更新；未写入磁盘，也未连接真实模型。"
          : "模型提供商设置已保存。密钥未包含在任何读取响应中。",
      );
    } catch {
      setNotice(null);
    }
  };

  const handleStorageSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const nextDataDir = storageDraft.trim();
    if (!nextDataDir) {
      setStorageValidation("请输入数据目录。");
      return;
    }
    setStorageValidation(null);
    try {
      await onSaveStorage(nextDataDir);
      setNotice(
        mock
          ? "仅更新了此 Mock 实例的内存目录值；不会写入 bootstrap 或改变真实核心。"
          : "数据目录已保存，重启 InfoWorld 后生效。旧数据不会自动迁移或删除。",
      );
    } catch {
      setNotice(null);
    }
  };

  const selectedProvider = PROVIDERS.find(
    (provider) => provider.value === providerDraft.provider,
  );
  const storageLocked = !storage?.canUpdate;
  const modelBusy = savingModel || providerState !== "ready";
  const offline = providerDraft.provider === "none";
  const canFetchModels =
    !offline &&
    !modelBusy &&
    !fetchingModels &&
    providerDraft.baseUrl.trim().length > 0;
  const canTestModel =
    !offline &&
    !modelBusy &&
    !probingModel &&
    providerDraft.baseUrl.trim().length > 0 &&
    providerDraft.model.trim().length > 0;
  const opencodeEndpointMismatch =
    providerDraft.provider === "opencode_go" &&
    providerDraft.baseUrl.trim().length > 0 &&
    !providerDraft.baseUrl.includes("/inference/go");
  const modelOptions =
    providerDraft.model &&
    enabledModels.length > 0 &&
    !enabledModels.includes(providerDraft.model)
      ? [providerDraft.model, ...enabledModels]
      : enabledModels;
  const displayedModels = Array.from(
    new Set([...(availableModels ?? []), ...enabledModels]),
  );
  const keySourceLabel =
    model.apiKeySource === "store"
      ? "独立密钥存储"
      : model.apiKeySource === "environment"
        ? `环境变量 ${model.apiKeyEnv || ""}`.trim()
        : "未配置";

  const handleModelToggle = (modelId: string, checked: boolean) => {
    const next = checked
      ? Array.from(new Set([...enabledModels, modelId]))
      : enabledModels.filter((id) => id !== modelId);
    setEnabledModels(next);
    setNotice(null);
    const active = providerDraft.model.trim();
    if (next.length > 0 && !next.includes(active)) {
      // 当前模型必须属于启用池：取消勾选当前模型时自动改用下一个。
      setProviderDraft((current) => ({ ...current, model: next[0] }));
    }
  };

  const handleFetchModels = async () => {
    if (!canFetchModels) {
      return;
    }
    const requestId = ++modelFetchRef.current;
    setFetchingModels(true);
    setModelListError(null);
    setProbeResult(null);
    setNotice(null);
    try {
      const result = await onListModels({
        provider: providerDraft.provider,
        baseUrl: providerDraft.baseUrl.trim(),
        apiKeyEnv: providerDraft.apiKeyEnv.trim(),
        ...(apiKey ? { apiKey } : {}),
      });
      if (requestId !== modelFetchRef.current) {
        return;
      }
      setAvailableModels(result.models);
      const active = providerDraft.model.trim();
      const next = enabledModels.filter((id) => result.models.includes(id));
      if (active && result.models.includes(active) && !next.includes(active)) {
        next.unshift(active);
      }
      setEnabledModels(next);
      if (next.length > 0 && !next.includes(active)) {
        setProviderDraft((current) => ({ ...current, model: next[0] }));
      }
    } catch (error) {
      if (requestId !== modelFetchRef.current) {
        return;
      }
      setModelListError(describeError(error, "获取模型列表失败。"));
    } finally {
      if (requestId === modelFetchRef.current) {
        setFetchingModels(false);
      }
    }
  };

  const applyGoEndpoint = () => {
    updateProvider("baseUrl", DEFAULT_MODEL_PRESET.baseUrl);
    setProbeResult(null);
    modelFetchRef.current += 1;
    setAvailableModels(null);
    setModelListError(null);
    setFetchingModels(false);
  };

  const handleTestModel = async () => {
    if (!canTestModel) {
      return;
    }
    setProbingModel(true);
    setProbeResult(null);
    setModelListError(null);
    setNotice(null);
    try {
      const result = await onTestModel({
        provider: providerDraft.provider,
        model: providerDraft.model.trim(),
        baseUrl: providerDraft.baseUrl.trim(),
        apiKeyEnv: providerDraft.apiKeyEnv.trim(),
        ...(apiKey ? { apiKey } : {}),
      });
      const reply = result.reply.trim();
      setProbeResult({
        ok: true,
        message: reply
          ? `连接成功：${reply}`
          : "连接成功，模型已返回响应。",
      });
    } catch (error) {
      setProbeResult({
        ok: false,
        message: describeError(error, "连接测试失败。"),
      });
    } finally {
      setProbingModel(false);
    }
  };

  return (
    <div
      className="settings-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <section
        className="settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
      >
        <header className="settings-header">
          <div>
            <span className="pane-eyebrow">PREFERENCES</span>
            <h2 id="settings-title">设置</h2>
            <p>管理模型连接、本地数据位置与内容解析能力。</p>
          </div>
          <button
            type="button"
            className="task-center-close"
            aria-label="关闭设置"
            autoFocus
            onClick={onClose}
          >
            ×
          </button>
        </header>

        <div
          className="settings-tabs"
          role="tablist"
          aria-label="设置分组"
        >
          {SECTIONS.map((item, index) => (
            <button
              type="button"
              role="tab"
              id={`settings-tab-${item.id}`}
              key={item.id}
              className={`settings-tab${section === item.id ? " is-active" : ""}`}
              aria-selected={section === item.id}
              aria-controls={`settings-panel-${item.id}`}
              tabIndex={section === item.id ? 0 : -1}
              onClick={() => selectSection(item.id)}
              onKeyDown={(event) => handleSectionKeyDown(event, index)}
            >
              <strong>{item.label}</strong>
              <span>{item.description}</span>
            </button>
          ))}
        </div>

        {mock ? (
          <p className="settings-mock-note">
            内存 Mock 预览：这里的设置仅修改当前实例，不会写入磁盘或连接真实服务。
          </p>
        ) : null}

        <div className="settings-content">
          {section === "model" ? (
            <form
              id="settings-panel-model"
              role="tabpanel"
              aria-labelledby="settings-tab-model"
              className="settings-panel"
              onSubmit={handleModelSubmit}
            >
              <div className="settings-section-heading">
                <div>
                  <h3>模型提供商</h3>
                  <p>只有显式保存并启用后才会使用云端模型；同名环境变量不会自动启用。</p>
                </div>
                <span
                  className={`availability-badge${model.available ? " is-available" : ""}`}
                >
                  {model.provider === "none"
                    ? "离线模式"
                    : model.available
                      ? "当前可用"
                      : "尚未就绪"}
                </span>
              </div>

              {providerState === "loading" ? (
                <p className="settings-loading" role="status">正在读取模型设置…</p>
              ) : null}
              {providerError ? (
                <ErrorNotice compact message={providerError} onRetry={onRefresh} />
              ) : null}

              <div className="settings-grid">
                <label className="settings-field settings-field-wide">
                  <span>提供商</span>
                  <select
                    aria-label="模型提供商"
                    value={providerDraft.provider}
                    disabled={modelBusy}
                    onChange={(event) =>
                      handleProviderChange(event.target.value as ModelProvider)
                    }
                  >
                    {PROVIDERS.map((provider) => (
                      <option key={provider.value} value={provider.value}>
                        {provider.label}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              {selectedProvider ? (
                <p className="provider-description">{selectedProvider.description}</p>
              ) : null}
              {opencodeEndpointMismatch ? (
                <div className="settings-warning" role="status">
                  <p>
                    OpenCode Go 密钥只能用于 Go 专属端点
                    （https://opencode.ai/inference/go/…）。当前 Base URL
                    是其他端点；按量付费端点余额不足时返回 402，套餐不匹配时返回 403。
                  </p>
                  <button
                    type="button"
                    className="text-button"
                    onClick={applyGoEndpoint}
                  >
                    改用 Go 端点
                  </button>
                </div>
              ) : null}

              <div className="settings-grid">
                <label className="settings-field settings-field-wide">
                  <span>Base URL</span>
                  <input
                    aria-label="Base URL"
                    type="url"
                    placeholder="https://example.com/v1"
                    value={providerDraft.baseUrl}
                    disabled={modelBusy || offline}
                    onChange={(event) => {
                      updateProvider("baseUrl", event.target.value);
                      // 端点变化后，之前返回的模型列表不再可信。
                      modelFetchRef.current += 1;
                      setAvailableModels(null);
                      setModelListError(null);
                      setFetchingModels(false);
                      setProbeResult(null);
                    }}
                  />
                </label>
                <label className="settings-field">
                  <span>模型</span>
                  {enabledModels.length > 0 ? (
                    <select
                      aria-label="模型"
                      value={providerDraft.model}
                      disabled={modelBusy || offline}
                      onChange={(event) => {
                        updateProvider("model", event.target.value);
                        setProbeResult(null);
                      }}
                    >
                      {modelOptions.map((modelId) => (
                        <option key={modelId} value={modelId}>
                          {modelId}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      aria-label="模型"
                      placeholder="deepseek-v4.1-flash"
                      value={providerDraft.model}
                      disabled={modelBusy || offline}
                      onChange={(event) => {
                        updateProvider("model", event.target.value);
                        setProbeResult(null);
                      }}
                    />
                  )}
                </label>
                <label className="settings-field">
                  <span>API Key 环境变量</span>
                  <input
                    aria-label="API Key 环境变量"
                    placeholder="OPENCODE_API_KEY"
                    value={providerDraft.apiKeyEnv}
                    disabled={modelBusy || offline}
                    onChange={(event) => updateProvider("apiKeyEnv", event.target.value)}
                  />
                </label>
              </div>

              <div className="secret-settings">
                <div className="secret-settings-heading">
                  <div>
                    <h4>API Key</h4>
                    <p>只写保存，留空不修改。读取时只显示配置状态与来源。</p>
                  </div>
                  <span
                    className={`secret-state${model.apiKeyConfigured ? " is-configured" : ""}`}
                  >
                    {model.apiKeyConfigured ? "已配置" : "未配置"} · {keySourceLabel}
                  </span>
                </div>
                <label className="settings-field">
                  <span>新 API Key</span>
                  <input
                    aria-label="新 API Key"
                    type="password"
                    autoComplete="new-password"
                    spellCheck={false}
                    placeholder={model.apiKeyConfigured ? "留空保留当前密钥" : "输入 API Key"}
                    value={apiKey}
                    disabled={modelBusy || clearApiKey || offline}
                    onChange={(event) => {
                      setApiKey(event.target.value);
                      setNotice(null);
                    }}
                  />
                </label>
                <label className="clear-secret-option">
                  <input
                    type="checkbox"
                    checked={clearApiKey}
                    disabled={modelBusy || offline}
                    onChange={(event) => {
                      setClearApiKey(event.target.checked);
                      if (event.target.checked) {
                        setApiKey("");
                      }
                      setNotice(null);
                    }}
                  />
                  <span>
                    <strong>显式清除已保存的 API Key</strong>
                    <small>只有勾选并保存才会删除；不会用空白覆盖密钥。</small>
                  </span>
                </label>
              </div>

              <div className="model-discovery">
                <div className="model-discovery-heading">
                  <div>
                    <h4>可用模型</h4>
                    <p>
                      从提供商获取模型列表，勾选要在 InfoWorld 中启用的模型；保存后生效。
                    </p>
                  </div>
                  <div className="model-discovery-actions">
                    <button
                      type="button"
                      className="text-button"
                      disabled={!canFetchModels}
                      title={
                        offline
                          ? "离线模式没有模型列表"
                          : !providerDraft.baseUrl.trim()
                            ? "请先填写 Base URL"
                            : undefined
                      }
                      onClick={() => void handleFetchModels()}
                    >
                      {fetchingModels ? "获取中…" : "获取模型"}
                    </button>
                    <button
                      type="button"
                      className="text-button"
                      disabled={!canTestModel}
                      title={
                        !providerDraft.model.trim()
                          ? "请先填写模型"
                          : "发送一次极小的聊天请求，验证密钥、套餐与模型"
                      }
                      onClick={() => void handleTestModel()}
                    >
                      {probingModel ? "测试中…" : "测试连接"}
                    </button>
                  </div>
                </div>

                {probeResult ? (
                  <p
                    className={probeResult.ok ? "model-probe-ok" : "field-error"}
                    role={probeResult.ok ? "status" : "alert"}
                  >
                    {probeResult.message}
                  </p>
                ) : null}

                {modelListError ? (
                  <p className="field-error" role="alert">{modelListError}</p>
                ) : null}

                {availableModels ? (
                  availableModels.length > 0 ? (
                    <fieldset className="model-choices" aria-label="可用模型">
                      <legend>
                        已启用 {enabledModels.length} / {displayedModels.length} 个模型
                      </legend>
                      <div className="model-choice-grid">
                        {displayedModels.map((modelId) => (
                          <label className="model-choice" key={modelId}>
                            <input
                              type="checkbox"
                              checked={enabledModels.includes(modelId)}
                              disabled={modelBusy}
                              onChange={(event) =>
                                handleModelToggle(modelId, event.target.checked)
                              }
                            />
                            <span>{modelId}</span>
                          </label>
                        ))}
                      </div>
                    </fieldset>
                  ) : (
                    <p className="settings-hint">该提供商没有返回任何模型。</p>
                  )
                ) : enabledModels.length > 0 ? (
                  <p className="settings-hint">
                    已启用 {enabledModels.length} 个模型：{enabledModels.join("、")}。
                    点击“获取模型”可重新勾选。
                  </p>
                ) : (
                  <p className="settings-hint">
                    尚未获取模型列表；也可以直接填写模型名称。
                  </p>
                )}
              </div>

              {notice ? <p className="settings-saved" role="status">{notice}</p> : null}
              <SettingsActions
                saving={savingModel}
                refreshLabel="重新读取"
                disabled={providerState !== "ready"}
                onRefresh={onRefresh}
                onClose={onClose}
              />
            </form>
          ) : null}

          {section === "storage" ? (
            <form
              id="settings-panel-storage"
              role="tabpanel"
              aria-labelledby="settings-tab-storage"
              className="settings-panel"
              onSubmit={handleStorageSubmit}
            >
              <div className="settings-section-heading">
                <div>
                  <h3>数据存储</h3>
                  <p>修改定位配置，不迁移旧数据；运行中的核心在重启后才会使用新目录。</p>
                </div>
                {storage?.restartRequired ? (
                  <span className="availability-badge is-restart">等待重启</span>
                ) : null}
              </div>

              {providerState === "loading" ? (
                <p className="settings-loading" role="status">正在读取数据目录…</p>
              ) : null}
              {providerError ? (
                <ErrorNotice compact message={providerError} onRetry={onRefresh} />
              ) : null}

              {storage ? (
                <>
                  <dl className="storage-summary">
                    <div>
                      <dt>当前活动目录</dt>
                      <dd><code>{storage.dataDir}</code></dd>
                    </div>
                    <div>
                      <dt>默认目录</dt>
                      <dd><code>{storage.defaultDataDir}</code></dd>
                    </div>
                    <div>
                      <dt>配置目录</dt>
                      <dd><code>{storage.configuredDataDir}</code></dd>
                    </div>
                    <div>
                      <dt>配置来源</dt>
                      <dd>{SOURCE_LABELS[storage.source]}</dd>
                    </div>
                  </dl>

                  {storageLocked ? (
                    <div className="storage-lock-note" role="note">
                      <strong>当前目录由启动覆盖锁定</strong>
                      <p>
                        {storage.source === "explicit"
                          ? "显式 --data-dir 参数优先于界面设置。请移除该参数并重启后再修改。"
                          : "INFOWORLD_DATA_DIR 环境变量优先于界面设置。请移除环境变量并重启后再修改。"}
                      </p>
                    </div>
                  ) : null}

                  <label className="settings-field settings-field-wide storage-path-field">
                    <span>新数据目录</span>
                    <input
                      aria-label="新数据目录"
                      value={storageDraft}
                      disabled={storageLocked || savingStorage}
                      onChange={(event) => {
                        setStorageDraft(event.target.value);
                        setNotice(null);
                        setStorageValidation(null);
                      }}
                    />
                  </label>
                  <p className="settings-hint">
                    保存只更新 bootstrap 定位并验证目标可创建，不覆盖目标数据库，也不删除旧目录。
                  </p>
                  {storageValidation ? (
                    <p className="field-error" role="alert">{storageValidation}</p>
                  ) : null}
                </>
              ) : (
                <p className="settings-hint">数据目录尚未读取，请重新读取后重试。</p>
              )}

              {notice ? <p className="settings-saved" role="status">{notice}</p> : null}
              <SettingsActions
                saving={savingStorage}
                refreshLabel="重新读取"
                disabled={storageLocked || !storage}
                onRefresh={onRefresh}
                onClose={onClose}
              />
            </form>
          ) : null}

          {section === "parsing" ? (
            <form
              id="settings-panel-parsing"
              role="tabpanel"
              aria-labelledby="settings-tab-parsing"
              className="settings-panel"
              onSubmit={handleParsingSubmit}
            >
              <div className="settings-section-heading">
                <div>
                  <h3>解析引擎</h3>
                  <p>配置图片、扫描 PDF 的 OCR，以及音视频的本地语音转写。</p>
                </div>
              </div>
              {state === "loading" ? (
                <p className="settings-loading" role="status">正在读取引擎状态…</p>
              ) : null}
              {error ? <ErrorNotice compact message={error} onRetry={onRefresh} /> : null}

              <section className="settings-section" aria-labelledby="ocr-title">
                <div className="settings-section-title">
                  <h4 id="ocr-title">OCR · 图片与扫描 PDF</h4>
                  <span className="settings-badge">系统能力优先</span>
                </div>
                <p className="settings-hint">
                  Windows 10/11 自带 OCR；Tesseract 可用于额外语言或特定识别需求。
                </p>
                <div className="settings-grid">
                  <label className="settings-field settings-field-wide">
                    <span>OCR 引擎</span>
                    <select
                      aria-label="OCR 引擎"
                      value={draft.ocrEngine}
                      onChange={(event) =>
                        update("ocrEngine", event.target.value as OcrEngineMode)
                      }
                    >
                      {OCR_MODES.map((mode) => (
                        <option key={mode.value} value={mode.value}>{mode.label}</option>
                      ))}
                    </select>
                  </label>
                  <label className="settings-field">
                    <span>Windows OCR 语言标签</span>
                    <input
                      aria-label="Windows OCR 语言标签"
                      placeholder="留空使用系统默认，如 zh-Hans"
                      value={draft.windowsOcrLanguage}
                      onChange={(event) =>
                        update("windowsOcrLanguage", event.target.value)
                      }
                    />
                  </label>
                  <label className="settings-field">
                    <span>Tesseract 语言</span>
                    <input
                      aria-label="Tesseract 语言"
                      placeholder="chi_sim+eng"
                      value={draft.ocrLanguages}
                      onChange={(event) => update("ocrLanguages", event.target.value)}
                    />
                  </label>
                  <label className="settings-field settings-field-wide">
                    <span>Tesseract 可执行文件（可选）</span>
                    <input
                      aria-label="Tesseract 可执行文件"
                      placeholder="留空使用 PATH，或填写完整 tesseract.exe 路径"
                      value={draft.tesseractPath}
                      onChange={(event) => update("tesseractPath", event.target.value)}
                    />
                  </label>
                </div>
              </section>

              <section className="settings-section" aria-labelledby="asr-title">
                <div className="settings-section-title">
                  <h4 id="asr-title">ASR · 音频与视频</h4>
                  <span className="settings-badge settings-badge-muted">模型按需安装</span>
                </div>
                <p className="settings-hint">
                  可安装 faster-whisper，或指定 whisper / whisper.cpp 与模型文件；设置只保存路径。
                </p>
                <p className="settings-command">
                  pip install faster-whisper · whisper.cpp 需 whisper-cli + ggml 模型
                </p>
                <div className="settings-grid">
                  <label className="settings-field settings-field-wide">
                    <span>ASR 引擎</span>
                    <select
                      aria-label="ASR 引擎"
                      value={draft.asrEngine}
                      onChange={(event) =>
                        update("asrEngine", event.target.value as AsrEngineMode)
                      }
                    >
                      {ASR_MODES.map((mode) => (
                        <option key={mode.value} value={mode.value}>{mode.label}</option>
                      ))}
                    </select>
                  </label>
                  <label className="settings-field">
                    <span>转写语言</span>
                    <input
                      aria-label="转写语言"
                      placeholder="zh"
                      value={draft.asrLanguage}
                      onChange={(event) => update("asrLanguage", event.target.value)}
                    />
                  </label>
                  <label className="settings-field">
                    <span>faster-whisper 模型</span>
                    <input
                      aria-label="faster-whisper 模型"
                      placeholder="base / small / medium"
                      value={draft.fasterWhisperModel}
                      onChange={(event) =>
                        update("fasterWhisperModel", event.target.value)
                      }
                    />
                  </label>
                  <label className="settings-field settings-field-wide">
                    <span>whisper / whisper-cli 命令或路径</span>
                    <input
                      aria-label="whisper 命令或路径"
                      placeholder="留空使用 PATH，或填写 whisper-cli.exe 完整路径"
                      value={draft.asrCommand}
                      onChange={(event) => update("asrCommand", event.target.value)}
                    />
                  </label>
                  <label className="settings-field settings-field-wide">
                    <span>模型文件（whisper.cpp 必需）</span>
                    <input
                      aria-label="语音模型文件"
                      placeholder="例如 ggml-small.bin 的完整路径"
                      value={draft.asrModel}
                      onChange={(event) => update("asrModel", event.target.value)}
                    />
                  </label>
                </div>
              </section>

              {status ? (
                <section className="engine-status" aria-label="引擎检测结果">
                  {(["ocr", "asr"] as const).map((engine) => (
                    <div className="engine-status-row" key={engine}>
                      <span
                        className={`engine-dot${status[engine].available ? " is-available" : ""}`}
                        aria-hidden="true"
                      />
                      <div>
                        <strong>{engine.toUpperCase()}</strong>
                        <span>
                          {status[engine].available ? "可用" : "不可用"} · {status[engine].engine} · {status[engine].detail}
                        </span>
                      </div>
                    </div>
                  ))}
                </section>
              ) : null}

              {notice ? <p className="settings-saved" role="status">{notice}</p> : null}
              <SettingsActions
                saving={saving}
                refreshLabel="重新检测"
                onRefresh={onRefresh}
                onClose={onClose}
              />
            </form>
          ) : null}
        </div>
      </section>
    </div>
  );
}
