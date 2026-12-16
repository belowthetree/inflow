import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { ParsingSettings, ParsingStatus } from "../../bridge/types";
import type { ParsingSettingsState } from "../../hooks/useParsingSettings";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { shouldSuggestAutoAsr, t as translate, useI18n } from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import { isMacOS } from "../../lib/platform";
import { ErrorNotice } from "../ErrorNotice";
import { SettingsActions } from "./SettingsActions";
import { WhisperModelSection } from "./WhisperModelSection";
import type { WhisperModelForm } from "./useWhisperModelForm";

interface LabeledOption {
  value: string;
  labelKey: NoParamMessageKey;
}

const WINDOWS_OCR_MODES: LabeledOption[] = [
  { value: "auto", labelKey: "settings.parsing.ocrMode.autoWindows" },
  { value: "windows", labelKey: "settings.parsing.ocrMode.windows" },
  { value: "tesseract", labelKey: "settings.parsing.ocrMode.tesseract" },
  { value: "off", labelKey: "settings.parsing.ocrMode.off" },
];

const MACOS_OCR_MODES: LabeledOption[] = [
  { value: "auto", labelKey: "settings.parsing.ocrMode.autoMacos" },
  { value: "apple_vision", labelKey: "settings.parsing.ocrMode.appleVision" },
  { value: "tesseract", labelKey: "settings.parsing.ocrMode.tesseract" },
  { value: "off", labelKey: "settings.parsing.ocrMode.off" },
];

const ASR_MODES: LabeledOption[] = [
  { value: "auto", labelKey: "settings.parsing.asrMode.auto" },
  { value: "whisper_cpp", labelKey: "settings.parsing.asrMode.whisperCpp" },
  { value: "off", labelKey: "settings.parsing.asrMode.off" },
];

const MODEL_RENDERER_MODES: LabeledOption[] = [
  { value: "auto", labelKey: "settings.parsing.modelRenderer.auto" },
  { value: "software", labelKey: "settings.parsing.modelRenderer.software" },
  { value: "off", labelKey: "settings.parsing.modelRenderer.off" },
];

const MODEL_SNAPSHOT_SIZES: LabeledOption[] = [
  { value: "512", labelKey: "settings.parsing.snapshotSize.512" },
  { value: "640", labelKey: "settings.parsing.snapshotSize.640" },
  { value: "1024", labelKey: "settings.parsing.snapshotSize.1024" },
];

const MODEL_SNAPSHOT_VIEWS: LabeledOption[] = [
  { value: "single", labelKey: "settings.parsing.snapshotViews.single" },
  { value: "sheet", labelKey: "settings.parsing.snapshotViews.sheet" },
];

function isParsingSettingsDirty(
  draft: ParsingSettings,
  baseline: ParsingSettings,
): boolean {
  return (
    draft.ocrEngine !== baseline.ocrEngine ||
    draft.tesseractPath !== baseline.tesseractPath ||
    draft.ocrLanguages !== baseline.ocrLanguages ||
    draft.windowsOcrLanguage !== baseline.windowsOcrLanguage ||
    draft.asrEngine !== baseline.asrEngine ||
    draft.asrCommand !== baseline.asrCommand ||
    draft.asrModel !== baseline.asrModel ||
    draft.asrLanguage !== baseline.asrLanguage ||
    draft.fasterWhisperModel !== baseline.fasterWhisperModel ||
    draft.modelRenderer !== baseline.modelRenderer ||
    draft.modelSnapshotSize !== baseline.modelSnapshotSize ||
    draft.modelSnapshotViews !== baseline.modelSnapshotViews
  );
}

interface ParsingSettingsSectionProps {
  /** 非活动分区只保留表单草稿，不渲染 DOM。 */
  active: boolean;
  /** 嵌入合并页签时省略独立 tabpanel 角色与取消按钮。 */
  embedded?: boolean;
  settings: ParsingSettings;
  status: ParsingStatus | null;
  state: ParsingSettingsState;
  error: string | null;
  saving: boolean;
  notice: string | null;
  onNotice: (notice: string | null) => void;
  onSave: (settings: ParsingSettings) => Promise<void>;
  onRefresh: () => void;
  onClose: () => void;
  whisper: WhisperModelController;
  /** whisper 模型区的草稿与选择状态，由设置对话框持有。 */
  whisperForm: WhisperModelForm;
}

export function ParsingSettingsSection({
  active,
  embedded = false,
  settings,
  status,
  state,
  error,
  saving,
  notice,
  onNotice,
  onSave,
  onRefresh,
  onClose,
  whisper,
  whisperForm,
}: ParsingSettingsSectionProps) {
  const { t, locale } = useI18n();
  const [baseline, setBaseline] = useState<ParsingSettings>(settings);
  const [draft, setDraft] = useState<ParsingSettings>(settings);

  useEffect(() => {
    setBaseline(settings);
    setDraft(settings);
  }, [settings]);

  if (!active) {
    return null;
  }

  const macos = isMacOS();
  const ocrModes: LabeledOption[] = macos
    ? draft.ocrEngine === "windows"
      ? [
          ...MACOS_OCR_MODES,
          { value: "windows", labelKey: "settings.parsing.ocrMode.windowsOnly" },
        ]
      : MACOS_OCR_MODES
    : WINDOWS_OCR_MODES;

  const dirty = isParsingSettingsDirty(draft, baseline);
  const showAsrNonZhHint =
    shouldSuggestAutoAsr(baseline.asrLanguage, locale) &&
    shouldSuggestAutoAsr(draft.asrLanguage, locale);

  const handleApplyAutoAsr = async () => {
    if (saving) {
      return;
    }
    const next: ParsingSettings = { ...baseline, asrLanguage: "auto" };
    try {
      await onSave(next);
      setBaseline(next);
      setDraft((current) => ({ ...current, asrLanguage: "auto" }));
      onNotice(translate("settings.parsing.asr.appliedAuto"));
    } catch {
      onNotice(null);
    }
  };

  const update = <K extends keyof ParsingSettings>(
    key: K,
    value: ParsingSettings[K],
  ) => {
    onNotice(null);
    setDraft((current) => ({ ...current, [key]: value }));
  };

  const handleParsingSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!dirty || saving) {
      return;
    }
    try {
      await onSave(draft);
      setBaseline(draft);
      onNotice(translate("settings.parsing.saved"));
    } catch {
      onNotice(null);
    }
  };

  return (
    <form
      id={embedded ? undefined : "settings-panel-parsing"}
      role={embedded ? undefined : "tabpanel"}
      aria-labelledby={embedded ? undefined : "settings-tab-parsing"}
      className={embedded ? "settings-embedded-section" : "settings-panel"}
      onSubmit={handleParsingSubmit}
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.parsing.title")}</h3>
          <p>{t("settings.parsing.subtitle")}</p>
        </div>
      </div>
      {state === "loading" ? (
        <p className="settings-loading" role="status">
          {t("settings.parsing.loading")}
        </p>
      ) : null}
      {error ? (
        <ErrorNotice compact message={error} onRetry={onRefresh} />
      ) : null}

      <section className="settings-section" aria-labelledby="ocr-title">
        <div className="settings-section-title">
          <h4 id="ocr-title">{t("settings.parsing.ocr.title")}</h4>
          <span className="settings-badge">
            {t("settings.parsing.ocr.badge")}
          </span>
        </div>
        <p className="settings-hint">
          {macos
            ? t("settings.parsing.ocr.hintMacos")
            : t("settings.parsing.ocr.hintWindows")}
        </p>
        <div className="settings-grid">
          <label className="settings-field settings-field-wide">
            <span>{t("settings.parsing.ocr.engineLabel")}</span>
            <select
              aria-label={t("settings.parsing.ocr.engineLabel")}
              value={draft.ocrEngine}
              onChange={(event) => update("ocrEngine", event.target.value)}
            >
              {ocrModes.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {t(mode.labelKey)}
                </option>
              ))}
            </select>
          </label>
          {!macos ? (
            <label className="settings-field">
              <span>{t("settings.parsing.ocr.windowsLangLabel")}</span>
              <input
                aria-label={t("settings.parsing.ocr.windowsLangLabel")}
                placeholder={t("settings.parsing.ocr.windowsLangPlaceholder")}
                value={draft.windowsOcrLanguage}
                onChange={(event) =>
                  update("windowsOcrLanguage", event.target.value)
                }
              />
            </label>
          ) : null}
          <label className="settings-field">
            <span>{t("settings.parsing.ocr.tesseractLangLabel")}</span>
            <input
              aria-label={t("settings.parsing.ocr.tesseractLangLabel")}
              placeholder="chi_sim+eng"
              value={draft.ocrLanguages}
              onChange={(event) => update("ocrLanguages", event.target.value)}
            />
          </label>
          <label className="settings-field settings-field-wide">
            <span>{t("settings.parsing.ocr.tesseractPathLabel")}</span>
            <input
              aria-label={t("settings.parsing.ocr.tesseractPathAria")}
              placeholder={
                macos
                  ? t("settings.parsing.ocr.tesseractPathPlaceholderMacos")
                  : t("settings.parsing.ocr.tesseractPathPlaceholderWindows")
              }
              value={draft.tesseractPath}
              onChange={(event) => update("tesseractPath", event.target.value)}
            />
          </label>
        </div>
      </section>

      <section className="settings-section" aria-labelledby="asr-title">
        <div className="settings-section-title">
          <h4 id="asr-title">{t("settings.parsing.asr.title")}</h4>
          <span className="settings-badge settings-badge-muted">
            {t("settings.parsing.asr.badge")}
          </span>
        </div>
        <p className="settings-hint">{t("settings.parsing.asr.hint")}</p>
        <div className="settings-grid">
          <label className="settings-field settings-field-wide">
            <span>{t("settings.parsing.asr.engineLabel")}</span>
            <select
              aria-label={t("settings.parsing.asr.engineLabel")}
              value={draft.asrEngine}
              onChange={(event) => update("asrEngine", event.target.value)}
            >
              {ASR_MODES.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {t(mode.labelKey)}
                </option>
              ))}
            </select>
          </label>
          <label className="settings-field">
            <span>{t("settings.parsing.asr.langLabel")}</span>
            <input
              aria-label={t("settings.parsing.asr.langLabel")}
              placeholder="zh"
              value={draft.asrLanguage}
              onChange={(event) => update("asrLanguage", event.target.value)}
            />
          </label>
          {showAsrNonZhHint ? (
            <div
              className="settings-inline-note settings-field-wide"
              role="note"
              data-testid="asr-non-zh-hint"
            >
              <span>{t("settings.parsing.asr.nonZhHint")}</span>
              <button
                type="button"
                className="text-button"
                disabled={saving}
                onClick={() => void handleApplyAutoAsr()}
              >
                {t("settings.parsing.asr.applyAuto")}
              </button>
            </div>
          ) : null}
          <label className="settings-field settings-field-wide">
            <span>{t("settings.parsing.asr.commandLabel")}</span>
            <input
              aria-label={t("settings.parsing.asr.commandLabel")}
              placeholder={
                macos
                  ? t("settings.parsing.asr.commandPlaceholderMacos")
                  : t("settings.parsing.asr.commandPlaceholderWindows")
              }
              value={draft.asrCommand}
              onChange={(event) => update("asrCommand", event.target.value)}
            />
          </label>
          <label className="settings-field settings-field-wide">
            <span>{t("settings.parsing.asr.modelLabel")}</span>
            <input
              aria-label={t("settings.parsing.asr.modelAria")}
              placeholder={t("settings.parsing.asr.modelPlaceholder")}
              value={draft.asrModel}
              onChange={(event) => update("asrModel", event.target.value)}
            />
          </label>
        </div>
      </section>

      <WhisperModelSection whisper={whisper} form={whisperForm} />

      <section className="settings-section" aria-labelledby="model3d-title">
        <div className="settings-section-title">
          <h4 id="model3d-title">{t("settings.parsing.model3d.title")}</h4>
          <span className="settings-badge">
            {t("settings.parsing.model3d.badge")}
          </span>
        </div>
        <p className="settings-hint">{t("settings.parsing.model3d.hint")}</p>
        <div className="settings-grid">
          <label className="settings-field settings-field-wide">
            <span>{t("settings.parsing.model3d.rendererLabel")}</span>
            <select
              aria-label={t("settings.parsing.model3d.rendererLabel")}
              value={draft.modelRenderer}
              onChange={(event) => update("modelRenderer", event.target.value)}
            >
              {MODEL_RENDERER_MODES.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {t(mode.labelKey)}
                </option>
              ))}
            </select>
          </label>
          <label className="settings-field">
            <span>{t("settings.parsing.model3d.sizeLabel")}</span>
            <select
              aria-label={t("settings.parsing.model3d.sizeLabel")}
              value={draft.modelSnapshotSize}
              onChange={(event) =>
                update("modelSnapshotSize", event.target.value)
              }
            >
              {MODEL_SNAPSHOT_SIZES.map((size) => (
                <option key={size.value} value={size.value}>
                  {t(size.labelKey)}
                </option>
              ))}
            </select>
          </label>
          <label className="settings-field">
            <span>{t("settings.parsing.model3d.viewsLabel")}</span>
            <select
              aria-label={t("settings.parsing.model3d.viewsLabel")}
              value={draft.modelSnapshotViews}
              onChange={(event) =>
                update("modelSnapshotViews", event.target.value)
              }
            >
              {MODEL_SNAPSHOT_VIEWS.map((view) => (
                <option key={view.value} value={view.value}>
                  {t(view.labelKey)}
                </option>
              ))}
            </select>
          </label>
        </div>
      </section>

      {status ? (
        <section
          className="engine-status"
          aria-label={t("settings.parsing.status.aria")}
        >
          {(["ocr", "asr", "model3d"] as const).map((engine) => (
            <div className="engine-status-row" key={engine}>
              <span
                className={`engine-dot${status[engine].available ? " is-available" : ""}`}
                aria-hidden="true"
              />
              <div>
                <strong>
                  {engine === "model3d"
                    ? t("type.model_3d")
                    : engine.toUpperCase()}
                </strong>
                <span>
                  {status[engine].available
                    ? t("settings.parsing.status.available")
                    : t("settings.parsing.status.unavailable")}{" "}
                  · {status[engine].engine} · {status[engine].detail}
                </span>
              </div>
            </div>
          ))}
        </section>
      ) : null}

      {notice ? (
        <p className="settings-saved" role="status">
          {notice}
        </p>
      ) : null}
      <SettingsActions
        saving={saving}
        refreshLabel={t("settings.parsing.redetect")}
        submitLabel={
          embedded
            ? t("settings.parsing.saveEmbedded")
            : t("settings.actions.save")
        }
        showCancel={!embedded}
        disabled={!dirty}
        onRefresh={onRefresh}
        onClose={onClose}
      />
    </form>
  );
}
