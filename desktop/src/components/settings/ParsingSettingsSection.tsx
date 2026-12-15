import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { ParsingSettings, ParsingStatus } from "../../bridge/types";
import type { ParsingSettingsState } from "../../hooks/useParsingSettings";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { isMacOS } from "../../lib/platform";
import { ErrorNotice } from "../ErrorNotice";
import { SettingsActions } from "./SettingsActions";
import { WhisperModelSection } from "./WhisperModelSection";
import type { WhisperModelForm } from "./useWhisperModelForm";

const WINDOWS_OCR_MODES: { value: string; label: string }[] = [
  { value: "auto", label: "自动（优先 Windows OCR）" },
  { value: "windows", label: "Windows 内置 OCR" },
  { value: "tesseract", label: "Tesseract（可选）" },
  { value: "off", label: "关闭 OCR" },
];

const MACOS_OCR_MODES: { value: string; label: string }[] = [
  { value: "auto", label: "自动（优先 Apple Vision OCR）" },
  { value: "apple_vision", label: "Apple Vision 内置 OCR" },
  { value: "tesseract", label: "Tesseract（可选）" },
  { value: "off", label: "关闭 OCR" },
];

const ASR_MODES: { value: string; label: string }[] = [
  { value: "auto", label: "自动检测 whisper.cpp" },
  { value: "whisper_cpp", label: "whisper.cpp（whisper-cli）" },
  { value: "off", label: "关闭语音转写" },
];

const MODEL_RENDERER_MODES: { value: string; label: string }[] = [
  { value: "auto", label: "自动（内置纯 Rust 软渲染器）" },
  { value: "software", label: "内置纯 Rust 软渲染器" },
  { value: "off", label: "关闭快照（仅解析结构与文本）" },
];

const MODEL_SNAPSHOT_SIZES: { value: string; label: string }[] = [
  { value: "512", label: "512 × 512（轻快）" },
  { value: "640", label: "640 × 640（推荐）" },
  { value: "1024", label: "1024 × 1024（高清）" },
];

const MODEL_SNAPSHOT_VIEWS: { value: string; label: string }[] = [
  { value: "single", label: "单主视角（3/4 工作室视角）" },
  { value: "sheet", label: "主视角 + 四视图拼图" },
];

const ENGINE_STATUS_LABELS: Record<"ocr" | "asr" | "model3d", string> = {
  ocr: "OCR",
  asr: "ASR",
  model3d: "3D 模型",
};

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
  const ocrModes = macos
    ? draft.ocrEngine === "windows"
      ? [
          ...MACOS_OCR_MODES,
          { value: "windows", label: "Windows 内置 OCR（仅 Windows 可用）" },
        ]
      : MACOS_OCR_MODES
    : WINDOWS_OCR_MODES;

  const dirty = isParsingSettingsDirty(draft, baseline);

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
      onNotice("解析设置已保存，新收入的文件会使用新的引擎配置。");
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
          <h3>解析引擎</h3>
          <p>配置图片与扫描 PDF 的 OCR、音视频语音转写，以及 3D 模型解析与快照渲染。</p>
        </div>
      </div>
      {state === "loading" ? (
        <p className="settings-loading" role="status">
          正在读取引擎状态…
        </p>
      ) : null}
      {error ? (
        <ErrorNotice compact message={error} onRetry={onRefresh} />
      ) : null}

      <section className="settings-section" aria-labelledby="ocr-title">
        <div className="settings-section-title">
          <h4 id="ocr-title">OCR · 图片与扫描 PDF</h4>
          <span className="settings-badge">系统能力优先</span>
        </div>
        <p className="settings-hint">
          {macos
            ? "macOS 14+ 自带 Apple Vision OCR；Tesseract 可用于额外语言或特定识别需求。"
            : "Windows 10/11 自带 OCR；Tesseract 可用于额外语言或特定识别需求。"}
        </p>
        <div className="settings-grid">
          <label className="settings-field settings-field-wide">
            <span>OCR 引擎</span>
            <select
              aria-label="OCR 引擎"
              value={draft.ocrEngine}
              onChange={(event) => update("ocrEngine", event.target.value)}
            >
              {ocrModes.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {mode.label}
                </option>
              ))}
            </select>
          </label>
          {!macos ? (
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
          ) : null}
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
              placeholder={
                macos
                  ? "留空使用 PATH（含 Homebrew），或填写完整 tesseract 路径"
                  : "留空使用 PATH，或填写完整 tesseract.exe 路径"
              }
              value={draft.tesseractPath}
              onChange={(event) => update("tesseractPath", event.target.value)}
            />
          </label>
        </div>
      </section>

      <section className="settings-section" aria-labelledby="asr-title">
        <div className="settings-section-title">
          <h4 id="asr-title">ASR · 音频与视频</h4>
          <span className="settings-badge settings-badge-muted">
            模型按需安装
          </span>
        </div>
        <p className="settings-hint">
          使用 whisper-cli（whisper.cpp）与本机 ggml 模型文件；界面只保存
          命令与模型路径，语音转写由本地核心调用。
        </p>
        <div className="settings-grid">
          <label className="settings-field settings-field-wide">
            <span>ASR 引擎</span>
            <select
              aria-label="ASR 引擎"
              value={draft.asrEngine}
              onChange={(event) => update("asrEngine", event.target.value)}
            >
              {ASR_MODES.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {mode.label}
                </option>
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
          <label className="settings-field settings-field-wide">
            <span>whisper-cli 命令或路径</span>
            <input
              aria-label="whisper-cli 命令或路径"
              placeholder={
                macos
                  ? "留空使用内置 sidecar 或 PATH，或填写 whisper-cli 完整路径"
                  : "留空使用 PATH，或填写 whisper-cli.exe 完整路径"
              }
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

      <WhisperModelSection whisper={whisper} form={whisperForm} />

      <section className="settings-section" aria-labelledby="model3d-title">
        <div className="settings-section-title">
          <h4 id="model3d-title">3D 模型 · 解析与快照</h4>
          <span className="settings-badge">内置纯 Rust</span>
        </div>
        <p className="settings-hint">
          支持 FBX、glTF / GLB、OBJ、STL、3MF 的本地结构提取与离线离屏快照渲染，无需外部程序或 GPU 驱动。
        </p>
        <div className="settings-grid">
          <label className="settings-field settings-field-wide">
            <span>3D 快照渲染器</span>
            <select
              aria-label="3D 快照渲染器"
              value={draft.modelRenderer}
              onChange={(event) => update("modelRenderer", event.target.value)}
            >
              {MODEL_RENDERER_MODES.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {mode.label}
                </option>
              ))}
            </select>
          </label>
          <label className="settings-field">
            <span>快照分辨率</span>
            <select
              aria-label="快照分辨率"
              value={draft.modelSnapshotSize}
              onChange={(event) =>
                update("modelSnapshotSize", event.target.value)
              }
            >
              {MODEL_SNAPSHOT_SIZES.map((size) => (
                <option key={size.value} value={size.value}>
                  {size.label}
                </option>
              ))}
            </select>
          </label>
          <label className="settings-field">
            <span>快照视角模式</span>
            <select
              aria-label="快照视角模式"
              value={draft.modelSnapshotViews}
              onChange={(event) =>
                update("modelSnapshotViews", event.target.value)
              }
            >
              {MODEL_SNAPSHOT_VIEWS.map((view) => (
                <option key={view.value} value={view.value}>
                  {view.label}
                </option>
              ))}
            </select>
          </label>
        </div>
      </section>

      {status ? (
        <section className="engine-status" aria-label="引擎检测结果">
          {(["ocr", "asr", "model3d"] as const).map((engine) => (
            <div className="engine-status-row" key={engine}>
              <span
                className={`engine-dot${status[engine].available ? " is-available" : ""}`}
                aria-hidden="true"
              />
              <div>
                <strong>{ENGINE_STATUS_LABELS[engine]}</strong>
                <span>
                  {status[engine].available ? "可用" : "不可用"} ·{" "}
                  {status[engine].engine} · {status[engine].detail}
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
        refreshLabel="重新检测"
        submitLabel={embedded ? "保存解析设置" : "保存设置"}
        showCancel={!embedded}
        disabled={!dirty}
        onRefresh={onRefresh}
        onClose={onClose}
      />
    </form>
  );
}
