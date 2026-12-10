import type { ConnectionProbeResult } from "../../hooks/useConnectionProbe";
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
  return (
    <div className="model-editor">
      <div className="settings-grid">
        <label className="settings-field">
          <span>显示名称</span>
          <input
            aria-label="显示名称"
            value={draft.label}
            onChange={(event) => onUpdate({ label: event.target.value })}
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
            onChange={(event) => onBaseUrlChange(event.target.value)}
          />
        </label>
        <label className="settings-field">
          <span>API Key 环境变量</span>
          <input
            aria-label="API Key 环境变量"
            value={draft.apiKeyEnv}
            onChange={(event) => onUpdate({ apiKeyEnv: event.target.value })}
          />
        </label>
        <label className="settings-field">
          <span>思考强度</span>
          <select
            aria-label="思考强度"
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
              aria-label="新 API Key"
              type={draft.showKey ? "text" : "password"}
              autoComplete="new-password"
              spellCheck={false}
              value={draft.apiKeyDraft}
              disabled={draft.clearKey}
              placeholder={
                draft.apiKeyConfigured ? "留空保留当前密钥" : "输入 API Key"
              }
              onChange={(event) => onUpdate({ apiKeyDraft: event.target.value })}
            />
            <button
              type="button"
              className="text-button"
              onClick={() => onUpdate({ showKey: !draft.showKey })}
            >
              {draft.showKey ? "隐藏" : "显示"}
            </button>
          </div>
        </label>
      </div>

      <p className="settings-hint">
        默认不发送思考参数，实际支持档位由模型决定。
      </p>

      <label className="clear-secret-option">
        <input
          type="checkbox"
          aria-label="支持图片理解"
          checked={draft.visionEnabled ?? DEFAULT_VISION_ENABLED}
          onChange={(event) =>
            onUpdate({ visionEnabled: event.target.checked })
          }
        />
        <span>
          <strong>支持图片理解</strong>
          <small>
            默认开启；支持多模态的模型可直接阅读搜索到的图片预览，若模型不支持发图将自动降级为纯文本继续回答。
          </small>
        </span>
      </label>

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
              onUpdate({
                clearKey: event.target.checked,
                ...(event.target.checked ? { apiKeyDraft: "" } : {}),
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
            是其他端点；按量付费端点余额不足时返回 402，套餐不匹配时返回 403。
          </p>
          <button
            type="button"
            className="text-button"
            onClick={onApplyGoEndpoint}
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
          <button type="button" className="text-button" onClick={onAddModelRow}>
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
              <div className="model-row" key={`${draft.id}-model-${index}`}>
                <input
                  type="radio"
                  name={`current-model-${draft.id}`}
                  checked={draft.model === model}
                  aria-label={`设为当前模型 ${model || index + 1}`}
                  onChange={() => onChooseModel(model)}
                />
                <input
                  className="model-row-input"
                  aria-label={`模型 ${index + 1}`}
                  value={model}
                  placeholder="模型 ID"
                  onChange={(event) =>
                    onRenameModelRow(index, event.target.value)
                  }
                />
                <span className="model-row-state">
                  {draft.model === model ? "当前" : "已启用"}
                </span>
                <button
                  type="button"
                  className="text-button is-danger"
                  aria-label={`删除模型 ${model || index + 1}`}
                  onClick={() => onRemoveModelRow(index)}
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
          disabled={fetching || saving || busy || !draft.baseUrl.trim()}
          onClick={onFetchModels}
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
          onClick={onTestModel}
        >
          {probing ? "测试中…" : "测试连接"}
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
