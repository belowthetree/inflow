import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import type {
  EmbeddingModelInfo,
  EmbeddingSettingsInput,
  EmbeddingVectorStatus,
} from "../../bridge/types";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import { isMacOS } from "../../lib/platform";
import { ErrorNotice } from "../ErrorNotice";

const PROVIDER_LABELS: Record<string, string> = {
  local_hashing: "内置哈希（离线兜底）",
  builtin_onnx: "应用内本地推理",
  openai_compatible: "OpenAI 兼容服务",
  ollama: "Ollama",
};

const VECTOR_STATUS_LABELS: Record<string, string> = {
  ready: "就绪",
  building: "构建中",
  failed: "失败",
  empty: "未建立",
  disabled: "未启用",
};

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
        label: "自动（Apple Silicon CPU）",
        hint: "在 Apple Silicon 上使用本机 ONNX Runtime CPU 推理。",
      },
      {
        value: "cpu",
        label: "仅 CPU",
        hint: "始终使用 CPU 推理。",
      },
    ];
  }
  return [
    {
      value: "auto",
      label: "自动（优先 GPU）",
      hint: "使用 DirectML 在显卡上推理；GPU 不可用时自动回退 CPU。",
    },
    {
      value: "cpu",
      label: "仅 CPU",
      hint: "始终使用 CPU；适合 GPU 被占用或驱动异常时。",
    },
  ];
}

/**
 * 运行设备文案：`activeDevice` 只可能是 `gpu` / `cpu` / `null`（尚未加载）。
 * 契约之外的值原样透出，不猜测也不改写。
 */
function runtimeDeviceLabel(activeDevice: string | null, macos: boolean): string {
  if (activeDevice === "gpu") {
    return macos ? "GPU" : "GPU（DirectML）";
  }
  if (activeDevice === "cpu") {
    return macos ? "CPU（Apple Silicon）" : "CPU";
  }
  if (activeDevice === null) {
    return "尚未加载（首次嵌入时确定）";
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
    return `还有 ${vector.pendingChunks} 个分块没有向量。`;
  }
  return vector.lastError ?? "当前向量代际不可用。";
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
          正在读取向量设置与模型目录…
        </p>
      </div>
    );
  }

  if (!page) {
    return (
      <div {...containerProps}>
        <ErrorNotice
          message={controller.error ?? "无法读取向量设置。"}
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
      setDraftError("维度必须是 16–8192 之间的整数。");
      return;
    }
    if (!model.trim()) {
      setDraftError("请填写向量模型名称。");
      return;
    }
    if (provider === "openai_compatible" && !baseUrl.trim()) {
      setDraftError("OpenAI 兼容服务需要 Base URL。");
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
      controller.setNotice("推理设备已保存；切换设备后建议重建向量索引。");
    } catch {
      // 错误已由 hook 写入 controller.error。
    }
  };

  return (
    <div {...containerProps}>
      <div className="settings-section-heading">
        <div>
          <h3>向量检索</h3>
          <p>
            选择检索使用的向量模型：可以连接已配置的外部提供商，也可以让应用
            自己在本机推理（需要下载模型，数据不出本机）。
          </p>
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
        <p className="settings-hint">
          浏览器预览只能修改当前实例的内存设置；模型下载与真实推理需在桌面应用中执行。
        </p>
      ) : null}

      <fieldset className="settings-section embedding-mode">
        <legend className="settings-section-title">推理方式</legend>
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
              <strong>应用内本地推理</strong>
              <small>下载 ONNX 模型后在本机推理，完全离线，不发送正文。</small>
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
              <strong>使用外部提供商</strong>
              <small>
                通过 Ollama 或 OpenAI 兼容服务生成向量；远程服务会把正文/查询发送出去。
              </small>
            </span>
          </label>
        </div>
      </fieldset>

      {mode === "builtin" ? (
        <section className="settings-section" aria-labelledby="builtin-models">
          <div className="settings-section-title">
            <h4 id="builtin-models">本机模型</h4>
            <span className="settings-badge">
              当前：{PROVIDER_LABELS[page.settings.provider] ?? page.settings.provider}
            </span>
          </div>
          <p className="settings-hint">
            模型只下载到数据目录的 models/embeddings 下；切换模型或维度后需要重建
            向量索引。
          </p>
          <div className="embedding-models">
            {page.models.models.map((entry) => {
              const selected = entry.selected || entry.id === selectedBuiltin;
              const isDownloading =
                controller.downloading && progress?.modelId === entry.id;
              return (
                <article
                  key={entry.id}
                  className={`embedding-model-card${selected ? " is-selected" : ""}`}
                  aria-label={entry.name}
                >
                  <header>
                    <div>
                      <h5>{entry.name}</h5>
                      <p>{entry.description}</p>
                    </div>
                    {selected ? (
                      <span className="settings-badge">使用中</span>
                    ) : null}
                  </header>
                  <dl className="embedding-model-meta">
                    <div>
                      <dt>维度</dt>
                      <dd>{entry.dimensions}</dd>
                    </div>
                    <div>
                      <dt>上下文</dt>
                      <dd>{entry.maxTokens} tokens</dd>
                    </div>
                    <div>
                      <dt>大小</dt>
                      <dd>{formatBytes(entry.downloadBytes)}</dd>
                    </div>
                    <div>
                      <dt>语言</dt>
                      <dd>{entry.languages}</dd>
                    </div>
                    <div>
                      <dt>许可</dt>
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
                        aria-label={`${entry.name} 下载进度`}
                      />
                      <div className="embedding-progress-text">
                        <span>
                          {formatBytes(progress.downloadedBytes)} /{" "}
                          {formatBytes(progress.totalBytes)}（
                          {formatPercent(progress).toFixed(0)}%）
                        </span>
                        <span>
                          {progress.file || "准备中"} · {progress.filesDone}/
                          {progress.filesTotal}
                        </span>
                      </div>
                      <button
                        type="button"
                        className="text-button"
                        onClick={() => void controller.cancelDownload()}
                      >
                        取消下载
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
                            {selected ? "当前使用" : "使用此模型"}
                          </button>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => void controller.verifyModel(entry.id)}
                          >
                            校验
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
                              selected ? "使用中的模型不能删除" : undefined
                            }
                          >
                            删除
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          className="primary-button primary-button-small"
                          onClick={() => void controller.download(entry.id)}
                          disabled={controller.downloading || mock}
                          title={mock ? "浏览器预览不支持下载模型" : undefined}
                        >
                          下载模型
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
              <h4 id="embedding-device-title">推理设备</h4>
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
                当前使用内置哈希，选择本机模型后可配置推理设备。
              </p>
            ) : null}
            <p className="settings-hint" role="status">
              当前设备：{runtimeDevice}
              {page.runtime.fallbackReason
                ? `；${page.runtime.fallbackReason}`
                : ""}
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
            <h4 id="provider-embedding">外部向量提供商</h4>
          </div>
          <p className="settings-hint">
            向量维度必须与模型的真实输出一致；填错会让整代向量构建失败。
          </p>
          <div className="settings-grid">
            <label className="settings-field">
              <span>提供商</span>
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
                aria-label="向量提供商"
              >
                <option value="ollama">Ollama（本机服务）</option>
                <option value="openai_compatible">OpenAI 兼容服务</option>
              </select>
            </label>
            <label className="settings-field">
              <span>模型</span>
              <input
                value={model}
                onChange={(event) => setModel(event.target.value)}
                placeholder={provider === "ollama" ? "bge-m3" : "text-embedding-3-small"}
                aria-label="向量模型"
              />
            </label>
            <label className="settings-field">
              <span>维度</span>
              <input
                type="number"
                min={16}
                max={8192}
                value={dimensions}
                onChange={(event) => setDimensions(event.target.value)}
                aria-label="向量维度"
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
                aria-label="向量服务地址"
              />
            </label>
            <label className="settings-field settings-field-wide">
              <span>密钥环境变量</span>
              <input
                value={apiKeyEnv}
                onChange={(event) => setApiKeyEnv(event.target.value)}
                placeholder="例如 INFO_WORLD_EMBED_KEY（本地 Ollama 可留空）"
                aria-label="向量密钥环境变量"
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
              重新读取
            </button>
            <div className="quick-buttons">
              {embedded ? null : (
                <button type="button" className="text-button" onClick={onClose}>
                  取消
                </button>
              )}
              <button
                type="submit"
                className="primary-button primary-button-small"
                disabled={controller.saving || !providerDirty}
              >
                {controller.saving
                  ? "保存中…"
                  : embedded
                    ? "保存向量设置"
                    : "保存设置"}
              </button>
            </div>
          </footer>
        </form>
      )}

      <section className="settings-section" aria-labelledby="vector-status">
        <div className="settings-section-title">
          <h4 id="vector-status">向量索引状态</h4>
          <span className="settings-badge">
            {VECTOR_STATUS_LABELS[page.vector.status] ?? page.vector.status}
          </span>
        </div>
        <dl className="embedding-vector-meta">
          <div>
            <dt>代际</dt>
            <dd>{page.vector.generation}</dd>
          </div>
          <div>
            <dt>分块代际</dt>
            <dd>{page.vector.indexGeneration}</dd>
          </div>
          <div>
            <dt>提供方</dt>
            <dd>{page.vector.providerId || "—"}</dd>
          </div>
          <div>
            <dt>模型</dt>
            <dd>{page.vector.model || "—"}</dd>
          </div>
          {page.settings.provider === "builtin_onnx" ? (
            <div>
              <dt>推理设备</dt>
              <dd>{runtimeDevice}</dd>
            </div>
          ) : null}
          <div>
            <dt>维度</dt>
            <dd>{page.vector.dimensions || "—"}</dd>
          </div>
          <div>
            <dt>已覆盖</dt>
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
            向量索引可用；新增或修改的条目通常会自动增量补齐。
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
              aria-label="向量重建进度"
            />
            <div className="embedding-progress-text">
              <span>
                {controller.rebuildProgress?.totalChunks
                  ? `${controller.rebuildProgress.completedChunks} / ${controller.rebuildProgress.totalChunks} 块`
                  : "正在统计分块…"}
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
            刷新状态
          </button>
          <button
            type="button"
            className="primary-button primary-button-small"
            onClick={() => void controller.rebuild()}
            disabled={controller.rebuilding || controller.downloading}
          >
            {controller.rebuilding ? "重建中…" : "重建向量索引"}
          </button>
        </footer>
      </section>
    </div>
  );
}
