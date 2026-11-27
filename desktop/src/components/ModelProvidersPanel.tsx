import { useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type {
  ApiKeySource,
  ModelListInput,
  ModelListResult,
  ModelProbeInput,
  ModelProbeResult,
  ModelProviderInput,
  ModelProviderKeyPatch,
  ModelProviderKind,
  ModelProviderSettings,
  ModelSettings,
} from "../bridge/types";
import { MODEL_PROVIDER_PRESETS } from "../bridge/types";
import { ErrorNotice } from "./ErrorNotice";

interface ModelProvidersPanelProps {
  settings: ModelSettings;
  loading: boolean;
  error: string | null;
  saving: boolean;
  onSave: (
    providers: ModelProviderInput[],
    activeProvider: string,
  ) => Promise<ModelSettings>;
  onSaveKey: (
    providerId: string,
    patch: ModelProviderKeyPatch,
  ) => Promise<ModelSettings>;
  onListModels: (input: ModelListInput) => Promise<ModelListResult>;
  onTestModel: (input: ModelProbeInput) => Promise<ModelProbeResult>;
  onRefresh: () => void;
  onClose: () => void;
}

interface ProviderDraft extends ModelProviderInput {
  persisted: boolean;
  apiKeyConfigured: boolean;
  apiKeySource: ApiKeySource;
  available: boolean;
  apiKeyDraft: string;
  clearKey: boolean;
  showKey: boolean;
}

type AddMode = "preset" | "custom";

const KIND_LABELS: Record<ModelProviderKind, string> = {
  opencode_go: "OpenCode Go",
  openai_compatible: "OpenAI 兼容",
  ollama: "Ollama",
};

function kindLabel(kind: ModelProviderKind): string {
  return KIND_LABELS[kind];
}

function sourceLabel(source: ApiKeySource, apiKeyEnv: string): string {
  switch (source) {
    case "store":
      return "独立密钥存储";
    case "environment":
      return apiKeyEnv ? `环境变量 ${apiKeyEnv}` : "环境变量";
    default:
      return "未配置";
  }
}

function uniqueModels(values: string[]): string[] {
  const models: string[] = [];
  for (const value of values) {
    const cleaned = value.trim();
    if (cleaned && !models.includes(cleaned)) {
      models.push(cleaned);
    }
  }
  return models;
}

function toDraft(provider: ModelProviderSettings): ProviderDraft {
  const enabledModels =
    provider.enabledModels.length > 0
      ? [...provider.enabledModels]
      : provider.model
        ? [provider.model]
        : [];
  return {
    id: provider.id,
    label: provider.label,
    kind: provider.kind,
    model: provider.model || enabledModels[0] || "",
    enabledModels,
    baseUrl: provider.baseUrl,
    apiKeyEnv: provider.apiKeyEnv,
    persisted: true,
    apiKeyConfigured: provider.apiKeyConfigured,
    apiKeySource: provider.apiKeySource,
    available: provider.available,
    apiKeyDraft: "",
    clearKey: false,
    showKey: false,
  };
}

function nextProviderId(
  kind: ModelProviderKind,
  drafts: ProviderDraft[],
): string {
  const used = new Set(drafts.map((draft) => draft.id));
  if (!used.has(kind)) {
    return kind;
  }
  let index = 2;
  while (used.has(`${kind}-${index}`)) {
    index += 1;
  }
  return `${kind}-${index}`;
}

function credentialState(draft: ProviderDraft): {
  className: string;
  text: string;
} {
  if (draft.apiKeyDraft.trim()) {
    return { className: "is-configured", text: "待保存新密钥" };
  }
  if (draft.clearKey) {
    return { className: "is-missing", text: "待清除密钥" };
  }
  if (draft.kind === "ollama" && !draft.apiKeyEnv) {
    return { className: "is-configured", text: "本地端点，无需密钥" };
  }
  if (draft.apiKeyConfigured) {
    return { className: "is-configured", text: "密钥已配置" };
  }
  return { className: "is-missing", text: "缺少密钥" };
}

function validateDrafts(drafts: ProviderDraft[]): string | null {
  const ids = new Set<string>();
  for (const draft of drafts) {
    if (!/^[a-z][a-z0-9_-]{0,63}$/.test(draft.id)) {
      return `提供商 id 非法：${draft.id}`;
    }
    if (ids.has(draft.id)) {
      return "提供商 id 不能重复。";
    }
    ids.add(draft.id);
    if (!uniqueModels(draft.enabledModels).length) {
      return `提供商「${draft.label || draft.id}」至少需要一个模型。`;
    }
    if (
      draft.kind !== "ollama" &&
      !draft.baseUrl.trim()
    ) {
      return `提供商「${draft.label || draft.id}」缺少 Base URL。`;
    }
  }
  return null;
}

export function ModelProvidersPanel({
  settings,
  loading,
  error,
  saving,
  onSave,
  onSaveKey,
  onListModels,
  onTestModel,
  onRefresh,
  onClose,
}: ModelProvidersPanelProps) {
  const [drafts, setDrafts] = useState<ProviderDraft[]>(() =>
    settings.providers.map(toDraft),
  );
  const [activeId, setActiveId] = useState(settings.activeProvider);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [addOpen, setAddOpen] = useState(false);
  const [addMode, setAddMode] = useState<AddMode>("preset");
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [fetching, setFetching] = useState(false);
  const [candidates, setCandidates] = useState<string[] | null>(null);
  const [candidateQuery, setCandidateQuery] = useState("");
  const [candidateSelected, setCandidateSelected] = useState<string[]>([]);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [probing, setProbing] = useState(false);
  const [probe, setProbe] = useState<{ ok: boolean; message: string } | null>(
    null,
  );
  const [customForm, setCustomForm] = useState({
    label: "",
    kind: "openai_compatible" as ModelProviderKind,
    model: "",
    baseUrl: "",
    apiKeyEnv: "OPENAI_API_KEY",
  });
  const busyRef = useRef(false);

  useEffect(() => {
    if (busyRef.current) {
      return;
    }
    setDrafts(settings.providers.map(toDraft));
    setActiveId(settings.activeProvider);
    setEditingId((current) =>
      current && settings.providers.some((provider) => provider.id === current)
        ? current
        : null,
    );
    setCandidates(null);
    setCandidateSelected([]);
    setProbe(null);
    setFailure(null);
  }, [settings]);

  useEffect(() => {
    // 切换编辑对象时丢弃上一个提供商的候选与测试结果。
    setCandidates(null);
    setCandidateSelected([]);
    setCandidateQuery("");
    setFetchError(null);
    setProbe(null);
  }, [editingId]);

  const editing =
    editingId === null
      ? undefined
      : drafts.find((draft) => draft.id === editingId);

  const updateDraft = (id: string, patch: Partial<ProviderDraft>) => {
    setDrafts((current) =>
      current.map((draft) => (draft.id === id ? { ...draft, ...patch } : draft)),
    );
  };

  const updateEditing = (patch: Partial<ProviderDraft>) => {
    if (editing) {
      updateDraft(editing.id, patch);
    }
  };

  const addPreset = (kind: ModelProviderKind) => {
    const preset = MODEL_PROVIDER_PRESETS.find((item) => item.kind === kind);
    if (!preset) {
      return;
    }
    const draft: ProviderDraft = {
      id: nextProviderId(preset.kind, drafts),
      label: preset.label,
      kind: preset.kind,
      model: preset.model,
      enabledModels: [preset.model],
      baseUrl: preset.baseUrl,
      apiKeyEnv: preset.apiKeyEnv,
      persisted: false,
      apiKeyConfigured: false,
      apiKeySource: "none",
      available: false,
      apiKeyDraft: "",
      clearKey: false,
      showKey: false,
    };
    setDrafts((current) => [...current, draft]);
    if (!activeId) {
      setActiveId(draft.id);
    }
    setEditingId(draft.id);
    setAddOpen(false);
    setNotice(null);
    setFailure(null);
  };

  const addCustom = () => {
    const model = customForm.model.trim();
    if (!model) {
      setFailure("请填写自定义提供商的模型。");
      return;
    }
    if (customForm.kind !== "ollama" && !customForm.baseUrl.trim()) {
      setFailure("自定义提供商需要 Base URL。");
      return;
    }
    const draft: ProviderDraft = {
      id: nextProviderId(customForm.kind, drafts),
      label: customForm.label.trim() || kindLabel(customForm.kind),
      kind: customForm.kind,
      model,
      enabledModels: [model],
      baseUrl: customForm.baseUrl.trim(),
      apiKeyEnv: customForm.apiKeyEnv.trim(),
      persisted: false,
      apiKeyConfigured: false,
      apiKeySource: "none",
      available: false,
      apiKeyDraft: "",
      clearKey: false,
      showKey: false,
    };
    setDrafts((current) => [...current, draft]);
    if (!activeId) {
      setActiveId(draft.id);
    }
    setEditingId(draft.id);
    setAddOpen(false);
    setFailure(null);
    setNotice(null);
    setCustomForm({
      label: "",
      kind: "openai_compatible",
      model: "",
      baseUrl: "",
      apiKeyEnv: "OPENAI_API_KEY",
    });
  };

  const setActiveProvider = (id: string) => {
    setActiveId(id);
    setNotice(null);
  };

  const removeProvider = (id: string) => {
    const remaining = drafts.filter((draft) => draft.id !== id);
    setDrafts(remaining);
    setDeleteId(null);
    if (editingId === id) {
      setEditingId(null);
    }
    if (activeId === id) {
      setActiveId(remaining[0]?.id ?? "");
    }
    setNotice(null);
  };

  const addModelRow = () => {
    if (!editing) {
      return;
    }
    if (editing.enabledModels.some((value) => !value.trim())) {
      return;
    }
    const enabledModels = [...editing.enabledModels, ""];
    updateEditing({
      enabledModels,
      model: editing.model || "",
    });
  };

  const renameModelRow = (index: number, value: string) => {
    if (!editing) {
      return;
    }
    const previous = editing.enabledModels[index] ?? "";
    const enabledModels = [...editing.enabledModels];
    enabledModels[index] = value;
    updateEditing({
      enabledModels,
      model: editing.model === previous ? value : editing.model,
    });
  };

  const removeModelRow = (index: number) => {
    if (!editing) {
      return;
    }
    const removed = editing.enabledModels[index] ?? "";
    const enabledModels = editing.enabledModels.filter(
      (_value, position) => position !== index,
    );
    const remaining = uniqueModels(enabledModels);
    updateEditing({
      enabledModels,
      model:
        editing.model === removed
          ? (remaining[0] ?? "")
          : editing.model,
    });
  };

  const chooseModel = (model: string) => {
    updateEditing({ model });
  };

  const applyGoEndpoint = () => {
    const preset = MODEL_PROVIDER_PRESETS.find(
      (item) => item.kind === "opencode_go",
    );
    if (preset) {
      updateEditing({ baseUrl: preset.baseUrl });
      setCandidates(null);
      setProbe(null);
    }
  };

  const handleFetchModels = async () => {
    if (!editing || fetching) {
      return;
    }
    setFetching(true);
    setFetchError(null);
    setProbe(null);
    try {
      const result = await onListModels({
        providerId: editing.persisted ? editing.id : undefined,
        provider: editing.kind,
        baseUrl: editing.baseUrl.trim(),
        apiKeyEnv: editing.apiKeyEnv.trim(),
        ...(editing.apiKeyDraft ? { apiKey: editing.apiKeyDraft } : {}),
      });
      setCandidates(result.models);
      setCandidateSelected([]);
      setCandidateQuery("");
    } catch (fetchFailure) {
      setFetchError(describeError(fetchFailure, "获取模型列表失败。"));
    } finally {
      setFetching(false);
    }
  };

  const toggleCandidate = (model: string, checked: boolean) => {
    setCandidateSelected((current) =>
      checked
        ? Array.from(new Set([...current, model]))
        : current.filter((item) => item !== model),
    );
  };

  const addSelectedCandidates = () => {
    if (!editing || candidateSelected.length === 0) {
      return;
    }
    const enabledModels = uniqueModels([
      ...editing.enabledModels,
      ...candidateSelected,
    ]);
    updateEditing({
      enabledModels,
      model: editing.model || enabledModels[0] || "",
    });
    setCandidateSelected([]);
  };

  const handleTestModel = async () => {
    if (!editing || probing) {
      return;
    }
    setProbing(true);
    setProbe(null);
    try {
      const result = await onTestModel({
        providerId: editing.persisted ? editing.id : undefined,
        provider: editing.kind,
        model: editing.model.trim(),
        baseUrl: editing.baseUrl.trim(),
        apiKeyEnv: editing.apiKeyEnv.trim(),
        ...(editing.apiKeyDraft ? { apiKey: editing.apiKeyDraft } : {}),
      });
      setProbe({
        ok: true,
        message: result.reply.trim()
          ? `连接成功：${result.reply.trim()}`
          : "连接成功，模型已返回响应。",
      });
    } catch (probeFailure) {
      setProbe({
        ok: false,
        message: describeError(probeFailure, "连接测试失败。"),
      });
    } finally {
      setProbing(false);
    }
  };

  const resetDrafts = () => {
    setDrafts(settings.providers.map(toDraft));
    setActiveId(settings.activeProvider);
    setEditingId(null);
    setDeleteId(null);
    setAddOpen(false);
    setFailure(null);
    setNotice(null);
    setCandidates(null);
    setProbe(null);
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (saving || busy) {
      return;
    }
    const validation = validateDrafts(drafts);
    if (validation) {
      setFailure(validation);
      setNotice(null);
      return;
    }
    const providers: ModelProviderInput[] = drafts.map((draft) => {
      const enabledModels = uniqueModels([
        ...draft.enabledModels,
        draft.model,
      ]);
      const model = draft.model.trim() || enabledModels[0] || "";
      return {
        id: draft.id,
        label: draft.label.trim() || kindLabel(draft.kind),
        kind: draft.kind,
        model,
        enabledModels,
        baseUrl: draft.baseUrl.trim().replace(/\/+$/, ""),
        apiKeyEnv: draft.apiKeyEnv.trim(),
      };
    });
    const effectiveActive = providers.length
      ? activeId && providers.some((provider) => provider.id === activeId)
        ? activeId
        : providers[0].id
      : "";
    setBusy(true);
    busyRef.current = true;
    setFailure(null);
    setNotice(null);
    try {
      let saved = await onSave(providers, effectiveActive);
      for (const draft of drafts) {
        if (draft.clearKey || draft.apiKeyDraft.trim()) {
          saved = await onSaveKey(
            draft.id,
            draft.clearKey
              ? { clearApiKey: true }
              : { apiKey: draft.apiKeyDraft.trim() },
          );
        }
      }
      setDrafts(saved.providers.map(toDraft));
      setActiveId(saved.activeProvider);
      setEditingId(null);
      setCandidates(null);
      setProbe(null);
      setNotice("模型提供商设置已保存。密钥不包含在任何读取响应中。");
    } catch (saveFailure) {
      setFailure(describeError(saveFailure, "保存模型设置失败。"));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  const visibleCandidates = (candidates ?? []).filter((candidate) => {
    if (candidateQuery.trim()) {
      return candidate
        .toLocaleLowerCase("zh-CN")
        .includes(candidateQuery.trim().toLocaleLowerCase("zh-CN"));
    }
    return !editing?.enabledModels.includes(candidate);
  });

  return (
    <form className="model-providers" onSubmit={handleSubmit}>
      <div className="settings-section-heading">
        <div>
          <h3>模型提供商</h3>
          <p>
            可同时保存多个提供商；Agent 与回答使用“当前”提供商的当前模型。
          </p>
        </div>
        <span
          className={`availability-badge${settings.available ? " is-available" : ""}`}
        >
          {settings.providers.length === 0
            ? "离线模式"
            : settings.available
              ? "当前可用"
              : "尚未就绪"}
        </span>
      </div>

      {loading ? (
        <p className="settings-loading" role="status">
          正在读取模型设置…
        </p>
      ) : null}
      {error ? (
        <ErrorNotice compact message={error} onRetry={onRefresh} />
      ) : null}

      {drafts.length === 0 ? (
        <div className="model-empty">
          <strong>尚未添加提供商</strong>
          <p>添加 OpenCode Go、OpenAI 兼容或 Ollama 后即可在 Agent 中使用模型。</p>
        </div>
      ) : (
        <ul className="model-provider-list">
          {drafts.map((draft) => {
            const credential = credentialState(draft);
            const isActive = activeId === draft.id;
            return (
              <li className="model-provider-card" key={draft.id}>
                <div className="model-provider-head">
                  <div className="model-provider-identity">
                    <span className="model-provider-name">{draft.label}</span>
                    {draft.label !== kindLabel(draft.kind) ? (
                      <span className="model-provider-tag">
                        {kindLabel(draft.kind)}
                      </span>
                    ) : null}
                    <span
                      className={`provider-dot ${credential.className}`}
                      aria-hidden="true"
                    />
                    <span className="model-provider-credential">
                      {credential.text}
                    </span>
                    {isActive ? (
                      <span className="model-provider-current">当前</span>
                    ) : null}
                  </div>
                  <div className="model-provider-actions">
                    <button
                      type="button"
                      className="text-button"
                      onClick={() =>
                        setEditingId(editingId === draft.id ? null : draft.id)
                      }
                    >
                      {editingId === draft.id ? "收起" : "编辑"}
                    </button>
                    <button
                      type="button"
                      className="text-button"
                      disabled={isActive}
                      onClick={() => setActiveProvider(draft.id)}
                    >
                      设为当前
                    </button>
                    <button
                      type="button"
                      className="text-button is-danger"
                      onClick={() => setDeleteId(draft.id)}
                    >
                      删除
                    </button>
                  </div>
                </div>

                <div className="model-provider-meta">
                  <code>{draft.model || "未选择模型"}</code>
                  <span>{draft.baseUrl || "未填写 Base URL"}</span>
                  <span>
                    {draft.apiKeyEnv
                      ? `环境变量 ${draft.apiKeyEnv}`
                      : "无环境变量"}
                  </span>
                </div>

                {deleteId === draft.id ? (
                  <div className="model-delete-confirm" role="alert">
                    <span>
                      删除「{draft.label}」及其独立密钥？保存后生效。
                    </span>
                    <div>
                      <button
                        type="button"
                        className="text-button"
                        onClick={() => setDeleteId(null)}
                      >
                        取消
                      </button>
                      <button
                        type="button"
                        className="text-button is-danger"
                        onClick={() => removeProvider(draft.id)}
                      >
                        确认删除
                      </button>
                    </div>
                  </div>
                ) : null}

                {editingId === draft.id ? (
                  <div className="model-editor">
                    <div className="settings-grid">
                      <label className="settings-field">
                        <span>显示名称</span>
                        <input
                          aria-label="显示名称"
                          value={draft.label}
                          onChange={(event) =>
                            updateDraft(draft.id, {
                              label: event.target.value,
                            })
                          }
                        />
                      </label>
                      <label className="settings-field">
                        <span>类型</span>
                        <input
                          aria-label="提供商类型"
                          value={kindLabel(draft.kind)}
                          readOnly
                        />
                      </label>
                      <label className="settings-field settings-field-wide">
                        <span>Base URL</span>
                        <input
                          aria-label="Base URL"
                          value={draft.baseUrl}
                          onChange={(event) => {
                            updateDraft(draft.id, {
                              baseUrl: event.target.value,
                            });
                            setCandidates(null);
                            setProbe(null);
                          }}
                        />
                      </label>
                      <label className="settings-field">
                        <span>API Key 环境变量</span>
                        <input
                          aria-label="API Key 环境变量"
                          value={draft.apiKeyEnv}
                          onChange={(event) =>
                            updateDraft(draft.id, {
                              apiKeyEnv: event.target.value,
                            })
                          }
                        />
                      </label>
                      <label className="settings-field">
                        <span>API Key</span>
                        <div className="model-key-row">
                          <input
                            aria-label="新 API Key"
                            type={draft.showKey ? "text" : "password"}
                            autoComplete="new-password"
                            spellCheck={false}
                            value={draft.apiKeyDraft}
                            disabled={draft.clearKey}
                            placeholder={
                              draft.apiKeyConfigured
                                ? "留空保留当前密钥"
                                : "输入 API Key"
                            }
                            onChange={(event) =>
                              updateDraft(draft.id, {
                                apiKeyDraft: event.target.value,
                              })
                            }
                          />
                          <button
                            type="button"
                            className="text-button"
                            onClick={() =>
                              updateDraft(draft.id, {
                                showKey: !draft.showKey,
                              })
                            }
                          >
                            {draft.showKey ? "隐藏" : "显示"}
                          </button>
                        </div>
                      </label>
                    </div>

                    <p className="settings-hint model-key-status">
                      {draft.apiKeyConfigured ? "已配置" : "未配置"} ·{" "}
                      {sourceLabel(draft.apiKeySource, draft.apiKeyEnv)}
                      {draft.apiKeyDraft.trim() ? " · 新密钥待保存" : ""}
                    </p>
                    {draft.apiKeyConfigured ? (
                      <label className="clear-secret-option">
                        <input
                          type="checkbox"
                          checked={draft.clearKey}
                          onChange={(event) =>
                            updateDraft(draft.id, {
                              clearKey: event.target.checked,
                              ...(event.target.checked
                                ? { apiKeyDraft: "" }
                                : {}),
                            })
                          }
                        />
                        <span>
                          <strong>显式清除此提供商的 API Key</strong>
                          <small>只有勾选并保存才会删除；不会用空白覆盖密钥。</small>
                        </span>
                      </label>
                    ) : null}

                    {draft.kind === "opencode_go" &&
                    draft.baseUrl.trim() &&
                    !draft.baseUrl.includes("/inference/go") ? (
                      <div className="settings-warning" role="status">
                        <p>
                          OpenCode Go 密钥只能用于 Go 专属端点
                          （https://opencode.ai/inference/go/…）。当前 Base URL
                          是其他端点；按量付费端点余额不足时返回 402，套餐不匹配时返回
                          403。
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

                    <section className="model-list" aria-label="模型列表">
                      <div className="model-list-head">
                        <div>
                          <h4>模型</h4>
                          <p>行内的单选决定当前模型；至少保留一个模型。</p>
                        </div>
                        <button
                          type="button"
                          className="text-button"
                          onClick={addModelRow}
                        >
                          添加模型
                        </button>
                      </div>
                      {draft.enabledModels.length === 0 ? (
                        <p className="settings-hint model-empty-row">
                          还没有模型；可以手动添加，或先从提供商获取模型列表。
                        </p>
                      ) : (
                        <div className="model-rows">
                          {draft.enabledModels.map((model, index) => (
                            <div
                              className="model-row"
                              key={`${draft.id}-model-${index}`}
                            >
                              <input
                                type="radio"
                                name={`current-model-${draft.id}`}
                                checked={draft.model === model}
                                aria-label={`设为当前模型 ${model || index + 1}`}
                                onChange={() => chooseModel(model)}
                              />
                              <input
                                className="model-row-input"
                                aria-label={`模型 ${index + 1}`}
                                value={model}
                                placeholder="模型 ID"
                                onChange={(event) =>
                                  renameModelRow(index, event.target.value)
                                }
                              />
                              <span className="model-row-state">
                                {draft.model === model ? "当前" : "已启用"}
                              </span>
                              <button
                                type="button"
                                className="text-button is-danger"
                                aria-label={`删除模型 ${model || index + 1}`}
                                onClick={() => removeModelRow(index)}
                              >
                                删除
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                    </section>

                    <div className="model-editor-actions">
                      <button
                        type="button"
                        className="text-button"
                        disabled={
                          fetching ||
                          saving ||
                          busy ||
                          !draft.baseUrl.trim()
                        }
                        onClick={() => void handleFetchModels()}
                      >
                        {fetching ? "获取中…" : "获取模型"}
                      </button>
                      <button
                        type="button"
                        className="text-button"
                        disabled={
                          probing ||
                          saving ||
                          busy ||
                          !draft.model.trim() ||
                          !draft.baseUrl.trim()
                        }
                        onClick={() => void handleTestModel()}
                      >
                        {probing ? "测试中…" : "测试连接"}
                      </button>
                    </div>

                    {probe ? (
                      <p
                        className={
                          probe.ok ? "model-probe-ok" : "field-error"
                        }
                        role={probe.ok ? "status" : "alert"}
                      >
                        {probe.message}
                      </p>
                    ) : null}
                    {fetchError ? (
                      <p className="field-error" role="alert">
                        {fetchError}
                      </p>
                    ) : null}

                    {candidates ? (
                      <section
                        className="model-candidates"
                        aria-label="可用模型"
                      >
                        <div className="model-candidates-head">
                          <div>
                            <h4>可用模型</h4>
                            <p>
                              已返回 {candidates.length} 个模型；勾选后加入上方模型列表。
                            </p>
                          </div>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => setCandidates(null)}
                          >
                            关闭
                          </button>
                        </div>
                        <input
                          className="model-candidate-search"
                          aria-label="搜索模型"
                          placeholder="搜索模型…"
                          value={candidateQuery}
                          onChange={(event) =>
                            setCandidateQuery(event.target.value)
                          }
                        />
                        <div className="model-candidate-actions">
                          <button
                            type="button"
                            className="text-button"
                            onClick={() =>
                              setCandidateSelected(
                                visibleCandidates.filter(
                                  (candidate) =>
                                    !draft.enabledModels.includes(candidate),
                                ),
                              )
                            }
                          >
                            全选
                          </button>
                          <button
                            type="button"
                            className="text-button"
                            onClick={() => setCandidateSelected([])}
                          >
                            清空
                          </button>
                          <button
                            type="button"
                            className="primary-button primary-button-small"
                            disabled={candidateSelected.length === 0}
                            onClick={addSelectedCandidates}
                          >
                            添加所选（{candidateSelected.length}）
                          </button>
                        </div>
                        {visibleCandidates.length === 0 ? (
                          <p className="settings-hint">
                            没有更多可添加的模型。
                          </p>
                        ) : (
                          <div className="model-candidate-grid">
                            {visibleCandidates.map((candidate) => {
                              const alreadyAdded =
                                draft.enabledModels.includes(candidate);
                              return (
                                <label
                                  className="model-candidate"
                                  key={candidate}
                                >
                                  <input
                                    type="checkbox"
                                    checked={
                                      alreadyAdded ||
                                      candidateSelected.includes(candidate)
                                    }
                                    disabled={alreadyAdded}
                                    onChange={(event) =>
                                      toggleCandidate(
                                        candidate,
                                        event.target.checked,
                                      )
                                    }
                                  />
                                  <span>{candidate}</span>
                                  {alreadyAdded ? (
                                    <small>已添加</small>
                                  ) : null}
                                </label>
                              );
                            })}
                          </div>
                        )}
                      </section>
                    ) : null}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      )}

      <div className="model-add">
        <div className="model-add-head">
          <div>
            <h4>添加提供商</h4>
            <p>选择内置预设，或添加自定义 OpenAI 兼容 / Ollama 端点。</p>
          </div>
          <button
            type="button"
            className="text-button"
            onClick={() => setAddOpen(!addOpen)}
          >
            {addOpen ? "收起" : "添加"}
          </button>
        </div>
        {addOpen ? (
          <div className="model-add-body">
            <div className="model-add-modes" role="tablist" aria-label="添加方式">
              <button
                type="button"
                role="tab"
                aria-selected={addMode === "preset"}
                className={`model-add-mode${addMode === "preset" ? " is-active" : ""}`}
                onClick={() => setAddMode("preset")}
              >
                从预设添加
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={addMode === "custom"}
                className={`model-add-mode${addMode === "custom" ? " is-active" : ""}`}
                onClick={() => setAddMode("custom")}
              >
                自定义
              </button>
            </div>

            {addMode === "preset" ? (
              <div className="model-preset-grid">
                {MODEL_PROVIDER_PRESETS.map((preset) => {
                  const added = drafts.some(
                    (draft) => draft.kind === preset.kind,
                  );
                  return (
                    <button
                      type="button"
                      className="model-preset"
                      key={preset.kind}
                      disabled={added}
                      onClick={() => addPreset(preset.kind)}
                    >
                      <span className="model-preset-head">
                        <strong>{preset.label}</strong>
                        {added ? <small>已添加</small> : null}
                      </span>
                      <span>{preset.description}</span>
                      <code>{preset.baseUrl || "需要填写 Base URL"}</code>
                    </button>
                  );
                })}
              </div>
            ) : (
              <div className="model-add-form">
                <label className="settings-field">
                  <span>显示名称</span>
                  <input
                    aria-label="自定义显示名称"
                    placeholder="例如：本地网关"
                    value={customForm.label}
                    onChange={(event) =>
                      setCustomForm((current) => ({
                        ...current,
                        label: event.target.value,
                      }))
                    }
                  />
                </label>
                <label className="settings-field">
                  <span>类型</span>
                  <select
                    aria-label="自定义提供商类型"
                    value={customForm.kind}
                    onChange={(event) => {
                      const kind = event.target.value as ModelProviderKind;
                      setCustomForm((current) => ({
                        ...current,
                        kind,
                        baseUrl:
                          kind === "ollama" &&
                          !current.baseUrl
                            ? "http://127.0.0.1:11434"
                            : current.baseUrl,
                        apiKeyEnv:
                          kind === "ollama" ? "" : current.apiKeyEnv,
                      }));
                    }}
                  >
                    <option value="openai_compatible">OpenAI 兼容</option>
                    <option value="ollama">Ollama</option>
                  </select>
                </label>
                <label className="settings-field">
                  <span>模型</span>
                  <input
                    aria-label="自定义模型"
                    placeholder="模型 ID"
                    value={customForm.model}
                    onChange={(event) =>
                      setCustomForm((current) => ({
                        ...current,
                        model: event.target.value,
                      }))
                    }
                  />
                </label>
                <label className="settings-field">
                  <span>Base URL</span>
                  <input
                    aria-label="自定义 Base URL"
                    placeholder="https://example.com/v1"
                    value={customForm.baseUrl}
                    onChange={(event) =>
                      setCustomForm((current) => ({
                        ...current,
                        baseUrl: event.target.value,
                      }))
                    }
                  />
                </label>
                <label className="settings-field">
                  <span>API Key 环境变量</span>
                  <input
                    aria-label="自定义 API Key 环境变量"
                    value={customForm.apiKeyEnv}
                    onChange={(event) =>
                      setCustomForm((current) => ({
                        ...current,
                        apiKeyEnv: event.target.value,
                      }))
                    }
                  />
                </label>
                <button
                  type="button"
                  className="primary-button primary-button-small model-add-submit"
                  onClick={addCustom}
                >
                  添加自定义提供商
                </button>
              </div>
            )}
          </div>
        ) : null}
      </div>

      {failure ? (
        <p className="field-error" role="alert">
          {failure}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-saved" role="status">
          {notice}
        </p>
      ) : null}

      <footer className="settings-actions">
        <div className="model-footer-links">
          <button
            type="button"
            className="text-button"
            onClick={onRefresh}
            disabled={saving || busy}
          >
            {loading ? "读取中…" : "重新读取"}
          </button>
          <button
            type="button"
            className="text-button"
            onClick={resetDrafts}
            disabled={saving || busy}
          >
            撤销修改
          </button>
        </div>
        <div className="quick-buttons">
          <button type="button" className="text-button" onClick={onClose}>
            取消
          </button>
          <button
            type="submit"
            className="primary-button primary-button-small"
            disabled={saving || busy || loading}
          >
            {saving || busy ? "保存中…" : "保存设置"}
          </button>
        </div>
      </footer>
    </form>
  );
}
