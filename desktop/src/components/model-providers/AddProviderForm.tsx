import type { ModelProviderKind } from "../../bridge/types";
import { MODEL_PROVIDER_PRESETS } from "../../bridge/types";
import type {
  AddMode,
  CustomProviderForm,
  ProviderDraft,
} from "../../lib/providerRules";

/** 添加提供商区：预设网格与自定义表单。 */
export interface AddProviderFormProps {
  /** 现有草稿；用于判断某个预设是否已添加。 */
  drafts: ProviderDraft[];
  open: boolean;
  mode: AddMode;
  form: CustomProviderForm;
  onToggleOpen: () => void;
  onChangeMode: (mode: AddMode) => void;
  onChangeForm: (form: CustomProviderForm) => void;
  onAddPreset: (kind: ModelProviderKind) => void;
  onAddCustom: () => void;
}

/**
 * 添加提供商区。预设目录来自 `MODEL_PROVIDER_PRESETS`，同种类只能添加一次；
 * 自定义表单受控于调用方，切换 Ollama 时才补本地默认值并清空环境变量。
 */
export function AddProviderForm({
  drafts,
  open,
  mode,
  form,
  onToggleOpen,
  onChangeMode,
  onChangeForm,
  onAddPreset,
  onAddCustom,
}: AddProviderFormProps) {
  return (
    <div className="model-add">
      <div className="model-add-head">
        <div>
          <h4>添加提供商</h4>
          <p>选择内置预设，或添加自定义 OpenAI 兼容 / Ollama 端点。</p>
        </div>
        <button type="button" className="text-button" onClick={onToggleOpen}>
          {open ? "收起" : "添加"}
        </button>
      </div>
      {open ? (
        <div className="model-add-body">
          <div className="model-add-modes" role="tablist" aria-label="添加方式">
            <button
              type="button"
              role="tab"
              aria-selected={mode === "preset"}
              className={`model-add-mode${mode === "preset" ? " is-active" : ""}`}
              onClick={() => onChangeMode("preset")}
            >
              从预设添加
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "custom"}
              className={`model-add-mode${mode === "custom" ? " is-active" : ""}`}
              onClick={() => onChangeMode("custom")}
            >
              自定义
            </button>
          </div>

          {mode === "preset" ? (
            <div className="model-preset-grid">
              {MODEL_PROVIDER_PRESETS.map((preset) => {
                const added = drafts.some((draft) => draft.kind === preset.kind);
                return (
                  <button
                    type="button"
                    className="model-preset"
                    key={preset.kind}
                    disabled={added}
                    onClick={() => onAddPreset(preset.kind)}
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
                  value={form.label}
                  onChange={(event) =>
                    onChangeForm({ ...form, label: event.target.value })
                  }
                />
              </label>
              <label className="settings-field">
                <span>类型</span>
                <select
                  aria-label="自定义提供商类型"
                  value={form.kind}
                  onChange={(event) => {
                    // select 的 value 是字符串，这里按生成的联合类型收窄。
                    const kind = event.target.value as ModelProviderKind;
                    onChangeForm({
                      ...form,
                      kind,
                      baseUrl:
                        kind === "ollama" && !form.baseUrl
                          ? "http://127.0.0.1:11434"
                          : form.baseUrl,
                      apiKeyEnv: kind === "ollama" ? "" : form.apiKeyEnv,
                    });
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
                  value={form.model}
                  onChange={(event) =>
                    onChangeForm({ ...form, model: event.target.value })
                  }
                />
              </label>
              <label className="settings-field">
                <span>Base URL</span>
                <input
                  aria-label="自定义 Base URL"
                  placeholder="https://example.com/v1"
                  value={form.baseUrl}
                  onChange={(event) =>
                    onChangeForm({ ...form, baseUrl: event.target.value })
                  }
                />
              </label>
              <label className="settings-field">
                <span>API Key 环境变量</span>
                <input
                  aria-label="自定义 API Key 环境变量"
                  value={form.apiKeyEnv}
                  onChange={(event) =>
                    onChangeForm({ ...form, apiKeyEnv: event.target.value })
                  }
                />
              </label>
              <button
                type="button"
                className="primary-button primary-button-small model-add-submit"
                onClick={onAddCustom}
              >
                添加自定义提供商
              </button>
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}
