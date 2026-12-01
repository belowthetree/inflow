import { useEffect, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type {
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderInput,
  ModelProviderKeyInput,
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
  PipelineModelInput,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
  StorageSettings,
} from "../bridge/types";
import type { ParsingSettingsState } from "../hooks/useParsingSettings";
import type {
  PipelineModelState,
  PipelineSettingsState,
} from "../hooks/usePipelineSettings";
import type { ProviderStorageState } from "../hooks/useProviderStorageSettings";
import type { WhisperModelController } from "../hooks/useWhisperModel";
import type { WhisperModelOrigin } from "../bridge/types";
import { ErrorNotice } from "./ErrorNotice";
import { ModelProvidersPanel } from "./ModelProvidersPanel";
import { PipelineSettingsPanel } from "./PipelineSettingsPanel";

interface SettingsDialogProps {
  open: boolean;
  settings: ParsingSettings;
  status: ParsingStatus | null;
  state: ParsingSettingsState;
  error: string | null;
  saving: boolean;
  modelSettings: ModelSettings;
  storage: StorageSettings | null;
  providerState: ProviderStorageState;
  providerError: string | null;
  savingModel: boolean;
  savingStorage: boolean;
  pipelineView: PipelineSettingsView | null;
  pipelineState: PipelineSettingsState;
  pipelineError: string | null;
  pipelineSaving: boolean;
  /** 流水线专用模型；与工序设置独立读取，失败只影响模型区。 */
  pipelineModel: PipelineModelSettings | null;
  pipelineModelState: PipelineModelState;
  pipelineModelError: string | null;
  pipelineModelSaving: boolean;
  /** whisper 模型获取控制器：状态、下载/取消、导入与路径校验。 */
  whisper: WhisperModelController;
  /** 打开本机文件选择器（导入模型时由窗口能力提供）。 */
  onPickFiles: () => Promise<string[]>;
  onClose: () => void;
  onRefresh: () => void;
  onSave: (settings: ParsingSettings) => Promise<void>;
  onSaveProviders: (
    providers: ModelProviderInput[],
    activeProvider: string,
  ) => Promise<ModelSettings>;
  onSaveProviderKey: (
    input: ModelProviderKeyInput,
  ) => Promise<ModelSettings>;
  onListModels: (input: ModelListInput) => Promise<ModelList>;
  onTestModel: (input: ModelProbeInput) => Promise<ModelProbe>;
  onSaveStorage: (dataDir: string) => Promise<StorageSettings>;
  onSavePipeline: (settings: PipelineSettings) => Promise<void>;
  /** 独立保存流水线模型，不进入工序草稿的保存按钮。 */
  onSavePipelineModel: (input: PipelineModelInput) => Promise<void>;
  /** Mock 的设置同样只改内存，界面必须明确说明。 */
  mock?: boolean;
}

type SettingsSection = "model" | "storage" | "parsing" | "pipeline";

const SECTIONS: { id: SettingsSection; label: string; description: string }[] = [
  { id: "model", label: "模型提供商", description: "连接方式与密钥" },
  { id: "storage", label: "数据存储", description: "目录与启动覆盖" },
  { id: "parsing", label: "解析引擎", description: "OCR 与 ASR" },
  { id: "pipeline", label: "任务流水线", description: "工序、关联与叙事" },
];

const OCR_MODES: { value: string; label: string }[] = [
  { value: "auto", label: "自动（优先 Windows OCR）" },
  { value: "windows", label: "Windows 内置 OCR" },
  { value: "tesseract", label: "Tesseract（可选）" },
  { value: "off", label: "关闭 OCR" },
];

const ASR_MODES: { value: string; label: string }[] = [
  { value: "auto", label: "自动检测 whisper.cpp" },
  { value: "whisper_cpp", label: "whisper.cpp（whisper-cli）" },
  { value: "off", label: "关闭语音转写" },
];

const SOURCE_LABELS = {
  explicit: "显式 CLI 参数",
  environment: "环境变量覆盖",
  settings: "已保存设置",
  default: "默认目录",
};

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) {
    return `${(bytes / 1024 ** 3).toFixed(1)} GiB`;
  }
  if (bytes >= 1024 ** 2) {
    return `${Math.round(bytes / 1024 ** 2)} MiB`;
  }
  if (bytes >= 1024) {
    return `${Math.round(bytes / 1024)} KiB`;
  }
  return `${bytes} B`;
}

function originLabel(origin: WhisperModelOrigin): string {
  return origin === "managed" ? "受管目录" : "自定义路径";
}

function storageDraftValue(storage: StorageSettings | null): string {
  if (!storage) {
    return "";
  }
  // 可更新时编辑 bootstrap 中的目标目录；锁定覆盖时只展示活动目录。
  return storage.canUpdate ? storage.configuredDataDir : storage.dataDir;
}

interface SettingsActionsProps {
  saving: boolean;
  refreshLabel: string;
  disabled?: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

function SettingsActions({
  saving,
  refreshLabel,
  disabled = false,
  onRefresh,
  onClose,
}: SettingsActionsProps) {
  return (
    <footer className="settings-actions">
      <button
        type="button"
        className="text-button"
        onClick={onRefresh}
        disabled={saving}
      >
        {refreshLabel}
      </button>
      <div className="quick-buttons">
        <button type="button" className="text-button" onClick={onClose}>
          取消
        </button>
        <button
          type="submit"
          className="primary-button primary-button-small"
          disabled={saving || disabled}
        >
          {saving ? "保存中…" : "保存设置"}
        </button>
      </div>
    </footer>
  );
}

export function SettingsDialog({
  open,
  settings,
  status,
  state,
  error,
  saving,
  modelSettings,
  storage,
  providerState,
  providerError,
  savingModel,
  savingStorage,
  pipelineView,
  pipelineState,
  pipelineError,
  pipelineSaving,
  pipelineModel,
  pipelineModelState,
  pipelineModelError,
  pipelineModelSaving,
  whisper,
  onPickFiles,
  onClose,
  onRefresh,
  onSave,
  onSaveProviders,
  onSaveProviderKey,
  onListModels,
  onTestModel,
  onSaveStorage,
  onSavePipeline,
  onSavePipelineModel,
  mock = false,
}: SettingsDialogProps) {
  const [section, setSection] = useState<SettingsSection>("model");
  const [draft, setDraft] = useState<ParsingSettings>(settings);
  const [storageDraft, setStorageDraft] = useState(() =>
    storageDraftValue(storage),
  );
  const [notice, setNotice] = useState<string | null>(null);
  const [storageValidation, setStorageValidation] =
    useState<string | null>(null);
  const [selectedProfile, setSelectedProfile] = useState("");
  const [modelPathDraft, setModelPathDraft] = useState("");
  const [modelPickerError, setModelPickerError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setSection("model");
      setNotice(null);
    }
  }, [open]);

  useEffect(() => {
    if (open) {
      setDraft(settings);
    }
  }, [open, settings]);

  useEffect(() => {
    if (open) {
      setStorageDraft(storageDraftValue(storage));
      setStorageValidation(null);
    }
  }, [open, storage]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const handleKeyDown = (event: globalThis.KeyboardEvent) => {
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

  const selectSection = (next: SettingsSection) => {
    setSection(next);
    setNotice(null);
    setStorageValidation(null);
  };

  const handleSectionKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      nextIndex = (index + 1) % SECTIONS.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      nextIndex = (index - 1 + SECTIONS.length) % SECTIONS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = SECTIONS.length - 1;
    }
    if (nextIndex === null) {
      return;
    }
    event.preventDefault();
    const next = SECTIONS[nextIndex].id;
    selectSection(next);
    document.getElementById(`settings-tab-${next}`)?.focus();
  };

  const update = <K extends keyof ParsingSettings>(
    key: K,
    value: ParsingSettings[K],
  ) => {
    setNotice(null);
    setDraft((current) => ({ ...current, [key]: value }));
  };

  const handleParsingSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    try {
      await onSave(draft);
      setNotice("解析设置已保存，新收入的文件会使用新的引擎配置。");
    } catch {
      setNotice(null);
    }
  };

  const handleStorageSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const nextDataDir = storageDraft.trim();
    if (!nextDataDir) {
      setStorageValidation("请输入数据目录。");
      return;
    }
    setStorageValidation(null);
    try {
      await onSaveStorage(nextDataDir);
      setNotice(
        mock
          ? "仅更新了此 Mock 实例的内存目录值；不会写入 bootstrap 或改变真实核心。"
          : "数据目录已保存，重启 InfoWorld 后生效。旧数据不会自动迁移或删除。",
      );
    } catch {
      setNotice(null);
    }
  };

  const storageLocked = !storage?.canUpdate;

  const handlePickModel = async () => {
    setModelPickerError(null);
    try {
      const paths = await onPickFiles();
      const selected = paths[0];
      if (!selected) {
        return;
      }
      setModelPathDraft(selected);
      await whisper.importModel(selected);
    } catch (pickError) {
      setModelPickerError(
        describeError(pickError, "无法打开文件选择器或导入模型。"),
      );
    }
  };

  const activeProfileId =
    selectedProfile || whisper.status?.profiles[0]?.id || "";

  return (
    <div
      className="settings-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <section
        className="settings-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
      >
        <header className="settings-header">
          <div>
            <span className="pane-eyebrow">PREFERENCES</span>
            <h2 id="settings-title">设置</h2>
            <p>管理模型连接、本地数据位置、内容解析与任务流水线。</p>
          </div>
          <button
            type="button"
            className="task-center-close"
            aria-label="关闭设置"
            autoFocus
            onClick={onClose}
          >
            ×
          </button>
        </header>

        <div className="settings-body">
          <div
            className="settings-tabs"
            role="tablist"
            aria-label="设置分组"
            aria-orientation="vertical"
          >
            {SECTIONS.map((item, index) => (
              <button
                type="button"
                role="tab"
                id={`settings-tab-${item.id}`}
                key={item.id}
                className={`settings-tab${section === item.id ? " is-active" : ""}`}
                aria-selected={section === item.id}
                aria-controls={`settings-panel-${item.id}`}
                tabIndex={section === item.id ? 0 : -1}
                onClick={() => selectSection(item.id)}
                onKeyDown={(event) => handleSectionKeyDown(event, index)}
              >
                <strong>{item.label}</strong>
                <span>{item.description}</span>
              </button>
            ))}
          </div>

          <div className="settings-main">
            {mock ? (
              <p className="settings-mock-note">
                内存 Mock 预览：这里的设置仅修改当前实例，不会写入磁盘或连接真实服务。
              </p>
            ) : null}

            <div className="settings-content">
          {section === "model" ? (
            <div
              id="settings-panel-model"
              role="tabpanel"
              aria-labelledby="settings-tab-model"
              className="settings-panel"
            >
              <ModelProvidersPanel
                settings={modelSettings}
                loading={providerState === "loading"}
                error={providerError}
                saving={savingModel}
                onSave={onSaveProviders}
                onSaveKey={onSaveProviderKey}
                onListModels={onListModels}
                onTestModel={onTestModel}
                onRefresh={onRefresh}
                onClose={onClose}
              />
            </div>
          ) : null}

          {section === "storage" ? (
            <form
              id="settings-panel-storage"
              role="tabpanel"
              aria-labelledby="settings-tab-storage"
              className="settings-panel"
              onSubmit={handleStorageSubmit}
            >
              <div className="settings-section-heading">
                <div>
                  <h3>数据存储</h3>
                  <p>修改定位配置，不迁移旧数据；运行中的核心在重启后才会使用新目录。</p>
                </div>
                {storage?.restartRequired ? (
                  <span className="availability-badge is-restart">等待重启</span>
                ) : null}
              </div>

              {providerState === "loading" ? (
                <p className="settings-loading" role="status">
                  正在读取数据目录…
                </p>
              ) : null}
              {providerError ? (
                <ErrorNotice compact message={providerError} onRetry={onRefresh} />
              ) : null}

              {storage ? (
                <>
                  <dl className="storage-summary">
                    <div>
                      <dt>当前活动目录</dt>
                      <dd>
                        <code>{storage.dataDir}</code>
                      </dd>
                    </div>
                    <div>
                      <dt>默认目录</dt>
                      <dd>
                        <code>{storage.defaultDataDir}</code>
                      </dd>
                    </div>
                    <div>
                      <dt>配置目录</dt>
                      <dd>
                        <code>{storage.configuredDataDir}</code>
                      </dd>
                    </div>
                    <div>
                      <dt>配置来源</dt>
                      <dd>{SOURCE_LABELS[storage.source]}</dd>
                    </div>
                  </dl>

                  {storageLocked ? (
                    <div className="storage-lock-note" role="note">
                      <strong>当前目录由启动覆盖锁定</strong>
                      <p>
                        {storage.source === "explicit"
                          ? "显式 --data-dir 参数优先于界面设置。请移除该参数并重启后再修改。"
                          : "INFOWORLD_DATA_DIR 环境变量优先于界面设置。请移除环境变量并重启后再修改。"}
                      </p>
                    </div>
                  ) : null}

                  <label className="settings-field settings-field-wide storage-path-field">
                    <span>新数据目录</span>
                    <input
                      aria-label="新数据目录"
                      value={storageDraft}
                      disabled={storageLocked || savingStorage}
                      onChange={(event) => {
                        setStorageDraft(event.target.value);
                        setNotice(null);
                        setStorageValidation(null);
                      }}
                    />
                  </label>
                  <p className="settings-hint">
                    保存只更新 bootstrap 定位并验证目标可创建，不覆盖目标数据库，也不删除旧目录。
                  </p>
                  {storageValidation ? (
                    <p className="field-error" role="alert">
                      {storageValidation}
                    </p>
                  ) : null}
                </>
              ) : (
                <p className="settings-hint">
                  数据目录尚未读取，请重新读取后重试。
                </p>
              )}

              {notice ? (
                <p className="settings-saved" role="status">
                  {notice}
                </p>
              ) : null}
              <SettingsActions
                saving={savingStorage}
                refreshLabel="重新读取"
                disabled={storageLocked || !storage}
                onRefresh={onRefresh}
                onClose={onClose}
              />
            </form>
          ) : null}

          {section === "parsing" ? (
            <form
              id="settings-panel-parsing"
              role="tabpanel"
              aria-labelledby="settings-tab-parsing"
              className="settings-panel"
              onSubmit={handleParsingSubmit}
            >
              <div className="settings-section-heading">
                <div>
                  <h3>解析引擎</h3>
                  <p>配置图片、扫描 PDF 的 OCR，以及音视频的本地语音转写。</p>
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
                  Windows 10/11 自带 OCR；Tesseract 可用于额外语言或特定识别需求。
                </p>
                <div className="settings-grid">
                  <label className="settings-field settings-field-wide">
                    <span>OCR 引擎</span>
                    <select
                      aria-label="OCR 引擎"
                      value={draft.ocrEngine}
                      onChange={(event) =>
                        update("ocrEngine", event.target.value)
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
                      onChange={(event) =>
                        update("asrEngine", event.target.value)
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
                      onChange={(event) =>
                        update("asrLanguage", event.target.value)
                      }
                    />
                  </label>
                  <label className="settings-field settings-field-wide">
                    <span>whisper-cli 命令或路径</span>
                    <input
                      aria-label="whisper-cli 命令或路径"
                      placeholder="留空使用 PATH，或填写 whisper-cli.exe 完整路径"
                      value={draft.asrCommand}
                      onChange={(event) =>
                        update("asrCommand", event.target.value)
                      }
                    />
                  </label>
                  <label className="settings-field settings-field-wide">
                    <span>模型文件（whisper.cpp 必需）</span>
                    <input
                      aria-label="语音模型文件"
                      placeholder="例如 ggml-small.bin 的完整路径"
                      value={draft.asrModel}
                      onChange={(event) =>
                        update("asrModel", event.target.value)
                      }
                    />
                  </label>
                </div>
              </section>

              <section
                className="settings-section"
                aria-labelledby="whisper-model-title"
              >
                <div className="settings-section-title">
                  <h4 id="whisper-model-title">whisper 模型 · 语音转写</h4>
                  <span className="settings-badge settings-badge-muted">
                    按需获取
                  </span>
                </div>
                <p className="settings-hint">
                  模型不随安装包分发。应用内下载只使用固定 whisper.cpp
                  官方目录并校验 SHA1；也可以导入本机 ggml 文件，或直接选用已有文件。
                </p>

                {whisper.state === "loading" ? (
                  <p className="settings-loading" role="status">
                    正在读取 whisper 模型状态…
                  </p>
                ) : null}
                {whisper.error ? (
                  <ErrorNotice
                    compact
                    message={whisper.error}
                    onRetry={whisper.refresh}
                  />
                ) : null}

                {whisper.status ? (
                  <>
                    <dl
                      className="storage-summary"
                      aria-label="whisper 模型状态"
                    >
                      <div>
                        <dt>ASR 状态</dt>
                        <dd>
                          {whisper.status.available ? "可用" : "不可用"} ·{" "}
                          {whisper.status.engine} · {whisper.status.mode}
                        </dd>
                      </div>
                      <div>
                        <dt>已配置模型</dt>
                        <dd>
                          {whisper.status.model
                            ? `${whisper.status.model.name}（${formatBytes(whisper.status.model.sizeBytes)}，${originLabel(whisper.status.model.origin)}）`
                            : "未配置"}
                        </dd>
                      </div>
                      <div>
                        <dt>说明</dt>
                        <dd>{whisper.status.detail}</dd>
                      </div>
                    </dl>

                    <div className="settings-grid">
                      <label className="settings-field">
                        <span>固定模型目录</span>
                        <select
                          aria-label="固定 whisper 模型"
                          value={activeProfileId}
                          disabled={whisper.busy}
                          onChange={(event) =>
                            setSelectedProfile(event.target.value)
                          }
                        >
                          {whisper.status.profiles.map((profile) => (
                            <option key={profile.id} value={profile.id}>
                              {profile.label}
                            </option>
                          ))}
                        </select>
                      </label>
                      <div className="settings-field">
                        <span>下载与取消</span>
                        <div className="quick-buttons">
                          <button
                            type="button"
                            className="primary-button primary-button-small"
                            aria-label="下载并启用模型"
                            disabled={whisper.busy || !activeProfileId}
                            onClick={() => void whisper.download(activeProfileId)}
                          >
                            {whisper.busy ? "下载中…" : "下载并启用"}
                          </button>
                          <button
                            type="button"
                            className="text-button"
                            aria-label="取消模型下载"
                            disabled={!whisper.busy}
                            onClick={() => void whisper.cancelDownload()}
                          >
                            取消下载
                          </button>
                        </div>
                      </div>
                    </div>

                    {whisper.progress?.active ? (
                      <p className="settings-hint" role="status">
                        已下载 {formatBytes(whisper.progress.downloadedBytes)} /{" "}
                        {formatBytes(whisper.progress.totalBytes)}
                      </p>
                    ) : null}

                    <label className="settings-field settings-field-wide">
                      <span>本机模型文件路径</span>
                      <input
                        aria-label="本机模型文件路径"
                        placeholder="例如 D:\\models\\ggml-small.bin"
                        value={modelPathDraft}
                        disabled={whisper.busy}
                        onChange={(event) => {
                          setModelPathDraft(event.target.value);
                          setModelPickerError(null);
                        }}
                      />
                    </label>
                    <div className="quick-buttons">
                      <button
                        type="button"
                        className="text-button"
                        aria-label="使用此模型文件"
                        disabled={whisper.busy || !modelPathDraft.trim()}
                        onClick={() => void whisper.usePath(modelPathDraft)}
                      >
                        使用此文件
                      </button>
                      <button
                        type="button"
                        className="text-button"
                        aria-label="导入模型文件"
                        disabled={whisper.busy}
                        onClick={() => void handlePickModel()}
                      >
                        导入模型文件…
                      </button>
                    </div>
                    {modelPickerError ? (
                      <p className="field-error" role="alert">
                        {modelPickerError}
                      </p>
                    ) : null}
                    {whisper.notice ? (
                      <p className="settings-saved" role="status">
                        {whisper.notice}
                      </p>
                    ) : null}
                  </>
                ) : null}
              </section>

              {status ? (
                <section className="engine-status" aria-label="引擎检测结果">
                  {(["ocr", "asr"] as const).map((engine) => (
                    <div className="engine-status-row" key={engine}>
                      <span
                        className={`engine-dot${status[engine].available ? " is-available" : ""}`}
                        aria-hidden="true"
                      />
                      <div>
                        <strong>{engine.toUpperCase()}</strong>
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
                onRefresh={onRefresh}
                onClose={onClose}
              />
            </form>
          ) : null}

          {section === "pipeline" ? (
            <div
              id="settings-panel-pipeline"
              role="tabpanel"
              aria-labelledby="settings-tab-pipeline"
              className="settings-panel"
            >
              <PipelineSettingsPanel
                view={pipelineView}
                state={pipelineState}
                error={pipelineError}
                saving={pipelineSaving}
                pipelineModel={pipelineModel}
                pipelineModelState={pipelineModelState}
                pipelineModelError={pipelineModelError}
                pipelineModelSaving={pipelineModelSaving}
                mock={mock}
                onSave={onSavePipeline}
                onSavePipelineModel={onSavePipelineModel}
                onRefresh={onRefresh}
              />
            </div>
          ) : null}
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
