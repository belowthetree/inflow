import { useEffect, useMemo, useState } from "react";
import type { FormEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type {
  PipelineModelInput,
  PipelineModelSettings,
  PipelineOptionDefinition,
  PipelineSettingValue,
  PipelineSettings,
  PipelineSettingsView,
  PipelineStageDefinition,
} from "../bridge/types";
import type {
  PipelineModelState,
  PipelineSettingsState,
} from "../hooks/usePipelineSettings";
import {
  displayProviderDefaultLabel,
  displayStageDescription,
  displayStageName,
  displayStageOptionDescription,
  displayStageOptionLabel,
  t as translate,
  useI18n,
} from "../i18n";
import { ErrorNotice } from "./ErrorNotice";

interface PipelineSettingsPanelProps {
  view: PipelineSettingsView | null;
  state: PipelineSettingsState;
  error: string | null;
  saving: boolean;
  /** 流水线专用模型的可选项与已保存选择；与工序设置独立读取。 */
  pipelineModel: PipelineModelSettings | null;
  pipelineModelState: PipelineModelState;
  pipelineModelError: string | null;
  pipelineModelSaving: boolean;
  /** Mock 只在内存中保存，界面必须明确说明。 */
  mock?: boolean;
  onSave: (settings: PipelineSettings) => Promise<void>;
  onSavePipelineModel: (input: PipelineModelInput) => Promise<void>;
  onRefresh: () => void;
}

function sortedDefinitions(
  definitions: PipelineStageDefinition[],
): PipelineStageDefinition[] {
  return [...definitions].sort((left, right) => left.ordinal - right.ordinal);
}

/**
 * 由核心视图生成界面草稿：按 definitions 的 ordinal 排序，并用 definitions
 * 声明的默认值补齐缺失选项。数值选项在编辑期间允许暂存为字符串（例如清空
 * 后重新输入），保存前必须通过显式校验，不能静默回退到默认值。
 */
function draftFromView(view: PipelineSettingsView): PipelineSettings {
  const existing = new Map(
    view.settings.stages.map((stage) => [stage.id, stage] as const),
  );
  return {
    version: view.settings.version,
    enabled: view.settings.enabled,
    stages: sortedDefinitions(view.definitions).map((definition) => {
      const stage = existing.get(definition.id);
      const options: Record<string, PipelineSettingValue> = {};
      for (const option of definition.options) {
        options[option.key] = stage?.options[option.key] ?? option.default;
      }
      return {
        id: definition.id,
        enabled: stage?.enabled ?? true,
        options,
      };
    }),
  };
}

function fieldKey(stageId: string, optionKey: string): string {
  return `${stageId}:${optionKey}`;
}

function optionInputId(stageId: string, optionKey: string): string {
  return `pipeline-option-${stageId}-${optionKey}`;
}

interface SavableSettings {
  settings: PipelineSettings;
  errors: Record<string, string>;
}

/**
 * 保存前的显式数值校验：空串、NaN/Infinity 与非法整数都返回可定位的字段
 * 错误，绝不静默改用默认值。合法值按控件类型转成 number；范围与业务规则
 * 仍由核心校验。存在错误时调用方不得调用 onSave。
 */
function buildSavableSettings(
  draft: PipelineSettings,
  definitions: PipelineStageDefinition[],
): SavableSettings {
  const errors: Record<string, string> = {};
  const stages: PipelineSettings["stages"] = [];

  for (const definition of definitions) {
    const stage = draft.stages.find((item) => item.id === definition.id);
    if (!stage) {
      continue;
    }
    const options: Record<string, PipelineSettingValue> = {};
    for (const option of definition.options) {
      const value = stage.options[option.key];
      if (option.kind === "integer" || option.kind === "number") {
        const key = fieldKey(definition.id, option.key);
        const raw = value === undefined ? "" : String(value).trim();
        if (raw === "") {
          errors[key] = translate("settings.pipeline.validation.requiredNumber");
          continue;
        }
        const parsed = Number(raw);
        if (!Number.isFinite(parsed)) {
          errors[key] = translate("settings.pipeline.validation.invalidNumber");
          continue;
        }
        if (option.kind === "integer" && !Number.isInteger(parsed)) {
          errors[key] = translate("settings.pipeline.validation.invalidInteger");
          continue;
        }
        options[option.key] = parsed;
      } else if (value !== undefined) {
        options[option.key] = value;
      }
    }
    stages.push({ id: stage.id, enabled: stage.enabled, options });
  }

  return {
    settings: { version: draft.version, enabled: draft.enabled, stages },
    errors,
  };
}

function isPipelineSettingsDirty(
  draft: PipelineSettings,
  baseline: PipelineSettings,
  definitions: PipelineStageDefinition[],
): boolean {
  if (draft.enabled !== baseline.enabled) {
    return true;
  }
  const baseById = new Map(
    baseline.stages.map((stage) => [stage.id, stage] as const),
  );
  const draftById = new Map(
    draft.stages.map((stage) => [stage.id, stage] as const),
  );
  for (const definition of definitions) {
    const draftStage = draftById.get(definition.id);
    const baseStage = baseById.get(definition.id);
    if (!draftStage || !baseStage) {
      if (draftStage !== baseStage) {
        return true;
      }
      continue;
    }
    if (draftStage.enabled !== baseStage.enabled) {
      return true;
    }
    for (const option of definition.options) {
      const draftVal = draftStage.options[option.key];
      const baseVal = baseStage.options[option.key];
      if (option.kind === "boolean") {
        if (Boolean(draftVal) !== Boolean(baseVal)) {
          return true;
        }
      } else if (option.kind === "text") {
        if (optionValueText(draftVal) !== optionValueText(baseVal)) {
          return true;
        }
      } else {
        const dRaw = draftVal === undefined ? "" : String(draftVal).trim();
        const bRaw = baseVal === undefined ? "" : String(baseVal).trim();
        if (dRaw === "") {
          if (dRaw !== bRaw) {
            return true;
          }
        } else {
          const dNum = Number(dRaw);
          const bNum = Number(bRaw);
          if (!Number.isFinite(dNum) || dNum !== bNum) {
            return true;
          }
        }
      }
    }
  }
  return false;
}

function optionValueText(value: PipelineSettingValue | undefined): string {
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number") {
    return String(value);
  }
  return "";
}

/** 下拉选项的稳定编码：`providerId::model`；核心的 provider id 不含分隔符。 */
function pipelineModelValue(providerId: string, model: string): string {
  return `${providerId}::${model}`;
}

/** 把下拉值还原成写请求；空值表示清除并跟随活动模型。 */
function pipelineModelInput(value: string): PipelineModelInput | null {
  if (value === "") {
    return { providerId: null, model: null };
  }
  const separator = value.indexOf("::");
  if (separator < 0) {
    return null;
  }
  return {
    providerId: value.slice(0, separator),
    model: value.slice(separator + 2),
  };
}

interface PipelineModelSectionProps {
  model: PipelineModelSettings | null;
  state: PipelineModelState;
  error: string | null;
  saving: boolean;
  onSave: (input: PipelineModelInput) => Promise<void>;
  onRetry: () => void;
}

/**
 * 流水线专用模型选择：只列出已保存提供商可用的 provider+model，保存走独立
 * 命令，不进入工序草稿的保存按钮，也不改变 Agent/问答的活动模型。
 */
function PipelineModelSection({
  model,
  state,
  error,
  saving,
  onSave,
  onRetry,
}: PipelineModelSectionProps) {
  const { t, locale } = useI18n();
  const options = model?.options ?? [];
  const selected = model?.selected ?? null;
  const value = selected
    ? pipelineModelValue(selected.providerId, selected.model)
    : "";
  const disabled = saving || options.length === 0;

  const handleChange = (next: string) => {
    const input = pipelineModelInput(next);
    if (!input) {
      return;
    }
    // 错误由 hook 写入 modelError 并在这里展示；避免未处理的 rejection。
    void onSave(input).catch(() => undefined);
  };

  return (
    <section
      className="pipeline-model"
      aria-label={t("settings.pipeline.model.sectionAria")}
    >
      <div className="pipeline-model-copy">
        <h4>{t("settings.pipeline.model.title")}</h4>
        <p>{t("settings.pipeline.model.subtitle")}</p>
      </div>

      {state === "loading" && !model ? (
        <p className="settings-loading" role="status">
          {t("settings.pipeline.model.loading")}
        </p>
      ) : null}
      {error ? (
        <ErrorNotice compact message={error} onRetry={onRetry} />
      ) : null}

      <label className="settings-field pipeline-model-field">
        <span>{t("settings.pipeline.model.title")}</span>
        <select
          aria-label={t("settings.pipeline.model.title")}
          value={value}
          disabled={disabled}
          onChange={(event) => handleChange(event.target.value)}
        >
          <option value="">{t("settings.pipeline.model.followActive")}</option>
          {options.map((option) => (
            <option
              key={pipelineModelValue(option.providerId, option.model)}
              value={pipelineModelValue(option.providerId, option.model)}
            >
              {`${displayProviderDefaultLabel(option.providerLabel, undefined, locale)} · ${option.model}`}
            </option>
          ))}
        </select>
      </label>

      {state === "ready" && options.length === 0 ? (
        <p className="settings-hint">{t("settings.pipeline.model.noProviders")}</p>
      ) : null}
      {saving ? (
        <p className="settings-hint" role="status">
          {t("settings.pipeline.model.saving")}
        </p>
      ) : null}
    </section>
  );
}

interface PipelineOptionFieldProps {
  stageId: string;
  stageName: string;
  option: PipelineOptionDefinition;
  value: PipelineSettingValue | undefined;
  error?: string;
  onChange: (value: PipelineSettingValue) => void;
}

function PipelineOptionField({
  stageId,
  stageName,
  option,
  value,
  error,
  onChange,
}: PipelineOptionFieldProps) {
  const { locale } = useI18n();
  const optionLabel = displayStageOptionLabel(
    stageId,
    option.key,
    option.label,
    locale,
  );
  const optionDescription = displayStageOptionDescription(
    stageId,
    option.key,
    option.description,
    locale,
  );
  const label = `${stageName} · ${optionLabel}`;
  if (option.kind === "boolean") {
    return (
      <label className="pipeline-option pipeline-option-boolean">
        <input
          type="checkbox"
          aria-label={label}
          checked={value === true}
          onChange={(event) => onChange(event.target.checked)}
        />
        <span className="pipeline-option-copy">
          <strong>{optionLabel}</strong>
          <small>{optionDescription}</small>
        </span>
      </label>
    );
  }

  const inputId = optionInputId(stageId, option.key);
  const errorId = `${inputId}-error`;

  return (
    <label className="pipeline-option">
      <span className="pipeline-option-label">{optionLabel}</span>
      {option.kind === "text" ? (
        <input
          id={inputId}
          type="text"
          aria-label={label}
          value={optionValueText(value)}
          onChange={(event) => onChange(event.target.value)}
        />
      ) : (
        <input
          id={inputId}
          type="number"
          aria-label={label}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errorId : undefined}
          min={option.min ?? undefined}
          max={option.max ?? undefined}
          step={option.kind === "integer" ? 1 : 0.01}
          value={optionValueText(value)}
          onChange={(event) => onChange(event.target.value)}
        />
      )}
      {error ? (
        <small id={errorId} className="field-error pipeline-field-error" role="alert">
          {error}
        </small>
      ) : null}
      <small>{optionDescription}</small>
    </label>
  );
}

/**
 * 任务流水线设置面板。
 *
 * 左侧设置页签只负责挂载；这里按核心 `definitions` 渲染全局开关、三张有序
 * 工序卡片与动态控件。编辑只改本地草稿，保存调用核心；保存失败时保留草稿
 * 与真实错误，不显示成功提示。
 */
export function PipelineSettingsPanel({
  view,
  state,
  error,
  saving,
  pipelineModel,
  pipelineModelState,
  pipelineModelError,
  pipelineModelSaving,
  mock = false,
  onSave,
  onSavePipelineModel,
  onRefresh,
}: PipelineSettingsPanelProps) {
  const { t, locale } = useI18n();
  const [baseline, setBaseline] = useState<PipelineSettings | null>(() =>
    view ? draftFromView(view) : null,
  );
  const [draft, setDraft] = useState<PipelineSettings | null>(() =>
    view ? draftFromView(view) : null,
  );
  const [notice, setNotice] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!view) {
      return;
    }
    // 读取完成或保存成功后以核心视图为准重置草稿；保存失败不会改变 view，
    // 因此用户刚编辑的草稿与本地错误都保留。
    const nextDraft = draftFromView(view);
    setBaseline(nextDraft);
    setDraft(nextDraft);
    setSaveError(null);
    setFieldErrors({});
  }, [view]);

  const definitions = useMemo(
    () => (view ? sortedDefinitions(view.definitions) : []),
    [view],
  );

  const dirty = Boolean(
    draft && baseline && isPipelineSettingsDirty(draft, baseline, definitions),
  );

  const clearNotice = () => {
    setNotice(null);
  };

  const handleRefresh = () => {
    setNotice(null);
    setSaveError(null);
    setFieldErrors({});
    onRefresh();
  };

  const updateEnabled = (enabled: boolean) => {
    clearNotice();
    setDraft((current) => (current ? { ...current, enabled } : current));
  };

  const updateStageEnabled = (stageId: string, enabled: boolean) => {
    clearNotice();
    setDraft((current) =>
      current
        ? {
            ...current,
            stages: current.stages.map((stage) =>
              stage.id === stageId ? { ...stage, enabled } : stage,
            ),
          }
        : current,
    );
  };

  const updateStageOption = (
    stageId: string,
    key: string,
    value: PipelineSettingValue,
  ) => {
    clearNotice();
    setFieldErrors((current) => {
      const nextKey = fieldKey(stageId, key);
      if (!(nextKey in current)) {
        return current;
      }
      const next = { ...current };
      delete next[nextKey];
      return next;
    });
    setDraft((current) =>
      current
        ? {
            ...current,
            stages: current.stages.map((stage) =>
              stage.id === stageId
                ? { ...stage, options: { ...stage.options, [key]: value } }
                : stage,
            ),
          }
        : current,
    );
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!draft || !dirty || saving) {
      return;
    }
    setNotice(null);
    setSaveError(null);
    const { settings: nextSettings, errors: nextFieldErrors } =
      buildSavableSettings(draft, definitions);
    if (Object.keys(nextFieldErrors).length > 0) {
      // 空值/非法数字绝不回退默认值，也不调用核心保存。
      setFieldErrors(nextFieldErrors);
      const firstKey = Object.keys(nextFieldErrors)[0];
      if (firstKey) {
        const separator = firstKey.indexOf(":");
        const stageId = firstKey.slice(0, separator);
        const optionKey = firstKey.slice(separator + 1);
        document.getElementById(optionInputId(stageId, optionKey))?.focus();
      }
      return;
    }
    setFieldErrors({});
    try {
      await onSave(nextSettings);
      setBaseline(nextSettings);
      setNotice(
        mock
          ? translate("settings.pipeline.savedMock")
          : translate("settings.pipeline.saved"),
      );
    } catch (saveFailure) {
      setSaveError(
        describeError(saveFailure, translate("settings.pipeline.saveError")),
      );
    }
  };

  return (
    <form className="pipeline-settings" onSubmit={handleSubmit} noValidate>
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.pipeline.title")}</h3>
          <p>{t("settings.pipeline.subtitle")}</p>
        </div>
      </div>

      {mock ? (
        <p className="settings-warning" data-testid="pipeline-mock-note">
          {t("settings.pipeline.mockNote")}
        </p>
      ) : null}

      <PipelineModelSection
        model={pipelineModel}
        state={pipelineModelState}
        error={pipelineModelError}
        saving={pipelineModelSaving}
        onSave={onSavePipelineModel}
        onRetry={handleRefresh}
      />

      {view && draft ? (
        <>
          {error && !saveError ? (
            <ErrorNotice compact message={error} onRetry={handleRefresh} />
          ) : null}

          <label className="pipeline-global">
            <input
              type="checkbox"
              aria-label={t("settings.pipeline.enable.label")}
              checked={draft.enabled}
              onChange={(event) => updateEnabled(event.target.checked)}
            />
            <span>
              <strong>{t("settings.pipeline.enable.label")}</strong>
              <small>{t("settings.pipeline.enable.hint")}</small>
            </span>
          </label>

          <div className="pipeline-stage-list">
            {definitions.map((definition) => {
              const stage = draft.stages.find(
                (item) => item.id === definition.id,
              );
              if (!stage) {
                return null;
              }
              const stageName = displayStageName(
                definition.id,
                definition.name,
                locale,
              );
              const stageDescription = displayStageDescription(
                definition.id,
                definition.description,
                locale,
              );
              return (
                <article
                  key={definition.id}
                  className="pipeline-stage-card"
                  data-testid="pipeline-stage"
                  aria-label={stageName}
                >
                  <div className="pipeline-stage-head">
                    <div className="pipeline-stage-copy">
                      <span className="pipeline-stage-ordinal">
                        {t("settings.pipeline.stage.ordinal", {
                          ordinal: definition.ordinal,
                        })}
                      </span>
                      <h4>{stageName}</h4>
                      <p>{stageDescription}</p>
                    </div>
                    <label className="pipeline-stage-toggle">
                      <input
                        type="checkbox"
                        aria-label={t("settings.pipeline.stage.toggleAria", {
                          name: stageName,
                        })}
                        checked={stage.enabled}
                        onChange={(event) =>
                          updateStageEnabled(
                            definition.id,
                            event.target.checked,
                          )
                        }
                      />
                      <span>
                        {stage.enabled
                          ? t("settings.pipeline.stage.enabled")
                          : t("settings.pipeline.stage.disabled")}
                      </span>
                    </label>
                  </div>

                  <div className="pipeline-option-grid">
                    {definition.options.map((option) => (
                      <PipelineOptionField
                        key={option.key}
                        stageId={definition.id}
                        stageName={stageName}
                        option={option}
                        value={stage.options[option.key]}
                        error={
                          fieldErrors[fieldKey(definition.id, option.key)]
                        }
                        onChange={(value) =>
                          updateStageOption(definition.id, option.key, value)
                        }
                      />
                    ))}
                  </div>
                </article>
              );
            })}
          </div>

          {saveError ? (
            <p className="field-error" role="alert">
              {saveError}
            </p>
          ) : null}
          {notice ? (
            <p className="settings-saved" role="status">
              {notice}
            </p>
          ) : null}

          <footer className="settings-actions">
            <button
              type="button"
              className="text-button"
              onClick={handleRefresh}
              disabled={saving}
            >
              {t("settings.pipeline.reload")}
            </button>
            <div className="quick-buttons">
              <button
                type="submit"
                className="primary-button primary-button-small"
                disabled={saving || !dirty}
              >
                {saving
                  ? t("settings.pipeline.saving")
                  : t("settings.pipeline.save")}
              </button>
            </div>
          </footer>
        </>
      ) : (
        <>
          {!draft || state === "loading" || state === "idle" ? (
            <p className="settings-loading" role="status">
              {t("settings.pipeline.loading")}
            </p>
          ) : null}
          {error ? (
            <ErrorNotice compact message={error} onRetry={handleRefresh} />
          ) : null}
        </>
      )}
    </form>
  );
}
