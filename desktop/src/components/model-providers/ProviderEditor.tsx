import type { ConnectionProbeResult } from "../../hooks/useConnectionProbe";
import { useI18n } from "../../i18n";
import type { ProviderDraft } from "../../lib/providerRules";
import {
  DEFAULT_REASONING_EFFORT,
  DEFAULT_VISION_ENABLED,
  REASONING_EFFORT_OPTIONS,
  kindLabel,
  sourceLabel,
} from "../../lib/providerRules";
import { ModelCandidates } from "./ModelCandidates";

/** 单个提供商的编辑器：基础字段、密钥意图、模型行、发现与连接测试。 */
export interface ProviderEditorProps {
  draft: ProviderDraft;
  saving: boolean;
  busy: boolean;
  /** 正在获取模型列表。 */
  fetching: boolean;
  /** 正在测试连接。 */
  probing: boolean;
  /** 上一次连接测试结果；null 表示没有结果可显示。 */
  probe: ConnectionProbeResult | null;
  /** 获取模型失败的真实错误。 */
  fetchError: string | null;
  candidates: string[] | null;
  candidateQuery: string;
  candidateSelected: string[];
  onUpdate: (patch: Partial<ProviderDraft>) => void;
  onBaseUrlChange: (value: string) => void;
  onApplyGoEndpoint: () => void;
  onAddModelRow: () => void;
  onRenameModelRow: (index: number, value: string) => void;
  onRemoveModelRow: (index: number) => void;
  onChooseModel: (model: string) => void;
  onFetchModels: () => void;
  onTestModel: () => void;
  onCandidateQueryChange: (value: string) => void;
  onToggleCandidate: (model: string, checked: boolean) => void;
  onSelectCandidates: (models: string[]) => void;
  onClearSelectedCandidates: () => void;
  onAddSelectedCandidates: () => void;
  onCloseCandidates: () => void;
}

/**
 * 提供商编辑器。所有改动都写回草稿，不直接调用桥接；保存只在整表提交时发生。
 *
 * 密钥只以“草稿/显式清除”两种意图存在：输入框永不回填已保存密钥，勾选清除
 * 时同时清空草稿，避免用空白覆盖。
 */
export function ProviderEditor({
  draft,
  saving,
  busy,
  fetching,
  probing,
  probe,
  fetchError,
  candidates,
  candidateQuery,
  candidateSelected,
  onUpdate,
  onBaseUrlChange,
  onApplyGoEndpoint,
  onAddModelRow,
  onRenameModelRow,
  onRemoveModelRow,
  onChooseModel,
  onFetchModels,
  onTestModel,
  onCandidateQueryChange,
  onToggleCandidate,
  onSelectCandidates,
  onClearSelectedCandidates,
  onAddSelectedCandidates,
  onCloseCandidates,
}: ProviderEditorProps) {
  const { t } = useI18n();
  const keyStatus = draft.apiKeyConfigured
    ? t("settings.models.editor.keyConfigured")
    : t("provider.source.none");
  const keySource = sourceLabel(draft.apiKeySource, draft.apiKeyEnv);

  return (
    <div className="model-editor">
      <div className="settings-grid">
        <label className="settings-field">
          <span>{t("settings.models.field.label")}</span>
          <input
            aria-label={t("settings.models.field.label")}
            value={draft.label}
            onChange={(event) => onUpdate({ label: event.target.value })}
          />
        </label>
        <label className="settings-field">
          <span>{t("settings.models.field.kind")}</span>
          <input
            aria-label={t("settings.models.editor.kindAria")}
            value={kindLabel(draft.kind)}
            readOnly
          />
        </label>
        <label className="settings-field settings-field-wide">
          <span>Base URL</span>
          <input
            aria-label="Base URL"
            value={draft.baseUrl}
            onChange={(event) => onBaseUrlChange(event.target.value)}
          />
        </label>
        <label className="settings-field">
          <span>{t("settings.models.field.apiKeyEnv")}</span>
          <input
            aria-label={t("settings.models.field.apiKeyEnv")}
            value={draft.apiKeyEnv}
            onChange={(event) => onUpdate({ apiKeyEnv: event.target.value })}
          />
        </label>
        <label className="settings-field">
          <span>{t("settings.models.editor.reasoningEffort")}</span>
          <select
            aria-label={t("settings.models.editor.reasoningEffort")}
            value={draft.reasoningEffort ?? DEFAULT_REASONING_EFFORT}
            onChange={(event) =>
              onUpdate({ reasoningEffort: event.target.value })
            }
          >
            {REASONING_EFFORT_OPTIONS.map((option) => (
              <option key={option.value} value={option.value}>
                {option.label}
              </option>
            ))}
          </select>
        </label>
        <label className="settings-field">
          <span>API Key</span>
          <div className="model-key-row">
            <input
              aria-label={t("settings.models.editor.newApiKeyAria")}
              type={draft.showKey ? "text" : "password"}
              autoComplete="new-password"
              spellCheck={false}
              value={draft.apiKeyDraft}
              disabled={draft.clearKey}
              placeholder={
                draft.apiKeyConfigured
                  ? t("settings.models.editor.keyKeepPlaceholder")
                  : t("settings.models.editor.keyInputPlaceholder")
              }
              onChange={(event) => onUpdate({ apiKeyDraft: event.target.value })}
            />
            <button
              type="button"
              className="text-button"
              onClick={() => onUpdate({ showKey: !draft.showKey })}
            >
              {draft.showKey
                ? t("settings.models.editor.hideKey")
                : t("settings.models.editor.showKey")}
            </button>
          </div>
        </label>
      </div>

      <p className="settings-hint">
        {t("settings.models.editor.reasoningHint")}
      </p>

      <label className="clear-secret-option">
        <input
          type="checkbox"
          aria-label={t("settings.models.editor.visionLabel")}
          checked={draft.visionEnabled ?? DEFAULT_VISION_ENABLED}
          onChange={(event) =>
            onUpdate({ visionEnabled: event.target.checked })
          }
        />
        <span>
          <strong>{t("settings.models.editor.visionLabel")}</strong>
          <small>{t("settings.models.editor.visionHint")}</small>
        </span>
      </label>

      <p className="settings-hint model-key-status">
        {draft.apiKeyDraft.trim()
          ? t("settings.models.editor.keyStatusPending", {
              status: keyStatus,
              source: keySource,
            })
          : t("settings.models.editor.keyStatus", {
              status: keyStatus,
              source: keySource,
            })}
      </p>
      {draft.apiKeyConfigured ? (
        <label className="clear-secret-option">
          <input
            type="checkbox"
            checked={draft.clearKey}
            onChange={(event) =>
              onUpdate({
                clearKey: event.target.checked,
                ...(event.target.checked ? { apiKeyDraft: "" } : {}),
              })
            }
          />
          <span>
            <strong>{t("settings.models.editor.clearKeyLabel")}</strong>
            <small>{t("settings.models.editor.clearKeyHint")}</small>
          </span>
        </label>
      ) : null}

      {draft.kind === "opencode_go" &&
      draft.baseUrl.trim() &&
      !draft.baseUrl.includes("/inference/go") ? (
        <div className="settings-warning" role="status">
          <p>{t("settings.models.editor.goEndpointWarning")}</p>
          <button
            type="button"
            className="text-button"
            onClick={onApplyGoEndpoint}
          >
            {t("settings.models.editor.useGoEndpoint")}
          </button>
        </div>
      ) : null}

      <section
        className="model-list"
        aria-label={t("settings.models.editor.modelsAria")}
      >
        <div className="model-list-head">
          <div>
            <h4>{t("settings.models.editor.modelsTitle")}</h4>
            <p>{t("settings.models.editor.modelsHint")}</p>
          </div>
          <button type="button" className="text-button" onClick={onAddModelRow}>
            {t("settings.models.editor.addModel")}
          </button>
        </div>
        {draft.enabledModels.length === 0 ? (
          <p className="settings-hint model-empty-row">
            {t("settings.models.editor.modelsEmpty")}
          </p>
        ) : (
          <div className="model-rows">
            {draft.enabledModels.map((model, index) => (
              <div className="model-row" key={`${draft.id}-model-${index}`}>
                <input
                  type="radio"
                  name={`current-model-${draft.id}`}
                  checked={draft.model === model}
                  aria-label={t("settings.models.editor.setCurrentModelAria", {
                    model: model || index + 1,
                  })}
                  onChange={() => onChooseModel(model)}
                />
                <input
                  className="model-row-input"
                  aria-label={t("settings.models.editor.modelRowAria", {
                    index: index + 1,
                  })}
                  value={model}
                  placeholder={t("settings.models.field.modelPlaceholder")}
                  onChange={(event) =>
                    onRenameModelRow(index, event.target.value)
                  }
                />
                <span className="model-row-state">
                  {draft.model === model
                    ? t("settings.models.card.current")
                    : t("settings.models.editor.modelEnabled")}
                </span>
                <button
                  type="button"
                  className="text-button is-danger"
                  aria-label={t("settings.models.editor.deleteModelAria", {
                    model: model || index + 1,
                  })}
                  onClick={() => onRemoveModelRow(index)}
                >
                  {t("settings.models.action.delete")}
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
          disabled={fetching || saving || busy || !draft.baseUrl.trim()}
          onClick={onFetchModels}
        >
          {fetching
            ? t("settings.models.editor.fetching")
            : t("settings.models.editor.fetchModels")}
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
          onClick={onTestModel}
        >
          {probing
            ? t("settings.models.editor.probing")
            : t("settings.models.editor.testConnection")}
        </button>
      </div>

      {probe ? (
        <p
          className={probe.ok ? "model-probe-ok" : "field-error"}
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
        <ModelCandidates
          candidates={candidates}
          query={candidateQuery}
          selected={candidateSelected}
          enabledModels={draft.enabledModels}
          onQueryChange={onCandidateQueryChange}
          onToggle={onToggleCandidate}
          onSelectAll={onSelectCandidates}
          onClearSelected={onClearSelectedCandidates}
          onAddSelected={onAddSelectedCandidates}
          onClose={onCloseCandidates}
        />
      ) : null}
    </div>
  );
}
