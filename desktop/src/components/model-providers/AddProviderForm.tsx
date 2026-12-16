import type { ModelProviderKind } from "../../bridge/types";
import { MODEL_PROVIDER_PRESETS } from "../../bridge/types";
import { useI18n } from "../../i18n";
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
  const { t } = useI18n();
  return (
    <div className="model-add">
      <div className="model-add-head">
        <div>
          <h4>{t("settings.models.add.title")}</h4>
          <p>{t("settings.models.add.subtitle")}</p>
        </div>
        <button type="button" className="text-button" onClick={onToggleOpen}>
          {open
            ? t("settings.models.action.collapse")
            : t("settings.models.add.open")}
        </button>
      </div>
      {open ? (
        <div className="model-add-body">
          <div
            className="model-add-modes"
            role="tablist"
            aria-label={t("settings.models.add.modesAria")}
          >
            <button
              type="button"
              role="tab"
              aria-selected={mode === "preset"}
              className={`model-add-mode${mode === "preset" ? " is-active" : ""}`}
              onClick={() => onChangeMode("preset")}
            >
              {t("settings.models.add.modePreset")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "custom"}
              className={`model-add-mode${mode === "custom" ? " is-active" : ""}`}
              onClick={() => onChangeMode("custom")}
            >
              {t("settings.models.add.modeCustom")}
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
                      {added ? <small>{t("settings.models.added")}</small> : null}
                    </span>
                    <span>{preset.description}</span>
                    <code>
                      {preset.baseUrl || t("settings.models.add.baseUrlRequired")}
                    </code>
                  </button>
                );
              })}
            </div>
          ) : (
            <div className="model-add-form">
              <label className="settings-field">
                <span>{t("settings.models.field.label")}</span>
                <input
                  aria-label={t("settings.models.add.customLabelAria")}
                  placeholder={t("settings.models.add.customLabelPlaceholder")}
                  value={form.label}
                  onChange={(event) =>
                    onChangeForm({ ...form, label: event.target.value })
                  }
                />
              </label>
              <label className="settings-field">
                <span>{t("settings.models.field.kind")}</span>
                <select
                  aria-label={t("settings.models.add.customKindAria")}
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
                  <option value="openai_compatible">
                    {t("provider.kind.openai_compatible")}
                  </option>
                  <option value="ollama">{t("provider.kind.ollama")}</option>
                </select>
              </label>
              <label className="settings-field">
                <span>{t("settings.models.field.model")}</span>
                <input
                  aria-label={t("settings.models.add.customModelAria")}
                  placeholder={t("settings.models.field.modelPlaceholder")}
                  value={form.model}
                  onChange={(event) =>
                    onChangeForm({ ...form, model: event.target.value })
                  }
                />
              </label>
              <label className="settings-field">
                <span>Base URL</span>
                <input
                  aria-label={t("settings.models.add.customBaseUrlAria")}
                  placeholder="https://example.com/v1"
                  value={form.baseUrl}
                  onChange={(event) =>
                    onChangeForm({ ...form, baseUrl: event.target.value })
                  }
                />
              </label>
              <label className="settings-field">
                <span>{t("settings.models.field.apiKeyEnv")}</span>
                <input
                  aria-label={t("settings.models.add.customApiKeyEnvAria")}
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
                {t("settings.models.add.submitCustom")}
              </button>
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}
