import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type {
  AsrEngineMode,
  OcrEngineMode,
  ParsingSettings,
  ParsingStatus,
} from "../bridge/types";
import type { ParsingSettingsState } from "../hooks/useParsingSettings";
import { ErrorNotice } from "./ErrorNotice";

interface SettingsDialogProps {
  open: boolean;
  settings: ParsingSettings;
  status: ParsingStatus | null;
  state: ParsingSettingsState;
  error: string | null;
  saving: boolean;
  onClose: () => void;
  onRefresh: () => void;
  onSave: (patch: Partial<ParsingSettings>) => Promise<void>;
  /** 浏览器 Mock 预览没有真实核心，保存只做本地校验。 */
  mock?: boolean;
}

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

export function SettingsDialog({
  open,
  settings,
  status,
  state,
  error,
  saving,
  onClose,
  onRefresh,
  onSave,
  mock = false,
}: SettingsDialogProps) {
  const [draft, setDraft] = useState<ParsingSettings>(settings);
  const [savedNotice, setSavedNotice] = useState(false);

  useEffect(() => {
    if (open) {
      setDraft(settings);
    }
  }, [open, settings]);

  useEffect(() => {
    if (!open) {
      setSavedNotice(false);
    }
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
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

  const update = <K extends keyof ParsingSettings>(
    key: K,
    value: ParsingSettings[K],
  ) => {
    setSavedNotice(false);
    setDraft((current) => ({ ...current, [key]: value }));
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    try {
      await onSave(draft);
      setSavedNotice(true);
    } catch {
      setSavedNotice(false);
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
      <form
        className="settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
        onSubmit={handleSubmit}
      >
        <header className="settings-header">
          <div>
            <h2 id="settings-title">解析设置</h2>
            <p>配置图片/扫描 PDF 的 OCR，以及音视频转写引擎。</p>
          </div>
          <button
            type="button"
            className="task-center-close"
            aria-label="关闭解析设置"
            title="关闭"
            onClick={onClose}
          >
            ×
          </button>
        </header>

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
            <h3 id="ocr-title">OCR · 图片与扫描 PDF</h3>
            <span className="settings-badge">无需安装</span>
          </div>
          <p className="settings-hint">
            Windows 10/11 自带 OCR，默认直接使用系统语言包；Tesseract
            仅在需要更高识别率或特殊语言时填写。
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
                  <option key={mode.value} value={mode.value}>
                    {mode.label}
                  </option>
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
                onChange={(event) =>
                  update("ocrLanguages", event.target.value)
                }
              />
            </label>
            <label className="settings-field settings-field-wide">
              <span>Tesseract 可执行文件（可选）</span>
              <input
                aria-label="Tesseract 可执行文件"
                placeholder="留空使用 PATH，或填写完整 tesseract.exe 路径"
                value={draft.tesseractPath}
                onChange={(event) =>
                  update("tesseractPath", event.target.value)
                }
              />
            </label>
          </div>
        </section>

        <section className="settings-section" aria-labelledby="asr-title">
          <div className="settings-section-title">
            <h3 id="asr-title">ASR · 音频与视频</h3>
            <span className="settings-badge settings-badge-muted">
              模型需按需安装
            </span>
          </div>
          <p className="settings-hint">
            语音模型体积较大，不随安装包内置。可安装 faster-whisper，或指定
            whisper / whisper.cpp 与模型文件；设置只保存路径，不会执行任意命令。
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
            <div className="engine-status-row">
              <span
                className={`engine-dot${
                  status.ocr.available ? " is-available" : ""
                }`}
                aria-hidden="true"
              />
              <div>
                <strong>OCR</strong>
                <span>
                  {status.ocr.available ? "可用" : "不可用"} ·{" "}
                  {status.ocr.engine} · {status.ocr.detail}
                </span>
              </div>
            </div>
            <div className="engine-status-row">
              <span
                className={`engine-dot${
                  status.asr.available ? " is-available" : ""
                }`}
                aria-hidden="true"
              />
              <div>
                <strong>ASR</strong>
                <span>
                  {status.asr.available ? "可用" : "不可用"} ·{" "}
                  {status.asr.engine} · {status.asr.detail}
                </span>
              </div>
            </div>
          </section>
        ) : null}

        {mock ? (
          <p className="settings-hint">
            浏览器预览使用 Mock 数据，不会保存设置，也不会调用真实 OCR/ASR。
          </p>
        ) : null}

        {savedNotice ? (
          <p className="settings-saved" role="status">
            设置已保存，新收入的文件会使用新的引擎配置。
          </p>
        ) : null}

        <footer className="settings-actions">
          <button
            type="button"
            className="text-button"
            onClick={onRefresh}
            disabled={saving}
          >
            重新检测
          </button>
          <div className="quick-buttons">
            <button type="button" className="text-button" onClick={onClose}>
              取消
            </button>
            <button
              type="submit"
              className="primary-button primary-button-small"
              disabled={saving}
            >
              {saving ? "保存中…" : "保存设置"}
            </button>
          </div>
        </footer>
      </form>
    </div>
  );
}
