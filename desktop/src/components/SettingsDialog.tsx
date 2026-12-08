import { useEffect, useState } from "react";
import type { KeyboardEvent } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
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
import type { EmbeddingSettingsController } from "../hooks/useEmbeddingSettings";
import type {
  PipelineModelState,
  PipelineSettingsState,
} from "../hooks/usePipelineSettings";
import type { ProviderStorageState } from "../hooks/useProviderStorageSettings";
import type { WhisperModelController } from "../hooks/useWhisperModel";
import { ModelProvidersPanel } from "./ModelProvidersPanel";
import { PipelineSettingsPanel } from "./PipelineSettingsPanel";
import { ParsingSettingsSection } from "./settings/ParsingSettingsSection";
import { EmbeddingSettingsSection } from "./settings/EmbeddingSettingsSection";
import { IconSettingsSection } from "./settings/IconSettingsSection";
import { MemorySettingsSection } from "./settings/MemorySettingsSection";
import { QuickSearchSettingsSection } from "./settings/QuickSearchSettingsSection";
import { StorageSettingsSection } from "./settings/StorageSettingsSection";
import { WatchSettingsSection } from "./settings/WatchSettingsSection";
import { useWhisperModelForm } from "./settings/useWhisperModelForm";

/** 解析引擎分区：设置、检测结果与保存入口。 */
export interface ParsingController {
  settings: ParsingSettings;
  status: ParsingStatus | null;
  state: ParsingSettingsState;
  error: string | null;
  saving: boolean;
  onSave: (settings: ParsingSettings) => Promise<void>;
}

/** 模型提供商分区；与数据目录共用一次读取的状态机。 */
export interface ModelsController {
  settings: ModelSettings;
  providerState: ProviderStorageState;
  providerError: string | null;
  savingModel: boolean;
  onSaveProviders: (
    providers: ModelProviderInput[],
    activeProvider: string,
  ) => Promise<ModelSettings>;
  onSaveProviderKey: (input: ModelProviderKeyInput) => Promise<ModelSettings>;
  onListModels: (input: ModelListInput) => Promise<ModelList>;
  onTestModel: (input: ModelProbeInput) => Promise<ModelProbe>;
}

/** 数据存储分区。 */
export interface StorageController {
  settings: StorageSettings | null;
  saving: boolean;
  onSave: (dataDir: string) => Promise<StorageSettings>;
}

/** 任务流水线分区：工序设置与专用模型各自独立的保存入口。 */
export interface PipelineController {
  view: PipelineSettingsView | null;
  state: PipelineSettingsState;
  error: string | null;
  saving: boolean;
  /** 流水线专用模型；与工序设置独立读取，失败只影响模型区。 */
  model: PipelineModelSettings | null;
  modelState: PipelineModelState;
  modelError: string | null;
  modelSaving: boolean;
  onSave: (settings: PipelineSettings) => Promise<void>;
  /** 独立保存流水线模型，不进入工序草稿的保存按钮。 */
  onSavePipelineModel: (input: PipelineModelInput) => Promise<void>;
}

export interface SettingsDialogProps {
  open: boolean;
  parsing: ParsingController;
  models: ModelsController;
  storage: StorageController;
  pipeline: PipelineController;
  /** 向量检索分区：embedding 设置、内置模型下载与索引重建。 */
  embedding: EmbeddingSettingsController;
  /**
   * 记忆分区的数据入口：设置、清除行为历史与条目查看都经这个桥接读取。
   * 令牌与正文只留在分区组件的内存里，不落到对话框状态。
   */
  bridge: DesktopBridge;
  /** whisper 模型获取控制器：状态、下载/取消、导入与路径校验。 */
  whisper: WhisperModelController;
  /** 打开本机文件选择器（导入模型时由窗口能力提供）。 */
  onPickFiles: () => Promise<string[]>;
  onClose: () => void;
  onRefresh: () => void;
  /** 打开时定位到的分区；省略时回到模型提供商。 */
  initialSection?: SettingsSection;
  /** Mock 的设置同样只改内存，界面必须明确说明。 */
  mock?: boolean;
}

export type SettingsSection =
  | "model"
  | "storage"
  | "parsing"
  | "embedding"
  | "pipeline"
  | "watch"
  | "memory"
  | "quick_search"
  | "icon";

const SECTIONS: { id: SettingsSection; label: string; description: string }[] = [
  { id: "model", label: "模型提供商", description: "连接方式与密钥" },
  { id: "storage", label: "数据存储", description: "目录与启动覆盖" },
  { id: "parsing", label: "解析引擎", description: "OCR 与 ASR" },
  { id: "embedding", label: "向量检索", description: "模型与索引重建" },
  { id: "pipeline", label: "任务流水线", description: "工序、关联与叙事" },
  { id: "watch", label: "监控与节能", description: "外部变动与电源策略" },
  { id: "memory", label: "记忆", description: "采集、条目与反馈" },
  { id: "quick_search", label: "快捷搜索", description: "全局快捷键与浮窗" },
  { id: "icon", label: "图标与浮窗", description: "背景颜色" },
];

export function SettingsDialog({
  open,
  parsing,
  models,
  storage,
  pipeline,
  embedding,
  bridge,
  whisper,
  onPickFiles,
  onClose,
  onRefresh,
  initialSection,
  mock = false,
}: SettingsDialogProps) {
  const [section, setSection] = useState<SettingsSection>(
    initialSection ?? "model",
  );
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setSection(initialSection ?? "model");
      setNotice(null);
    }
  }, [initialSection, open]);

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

  // whisper 草稿在关闭设置后仍保留（与原实现一致），因此状态放在对话框层。
  const whisperForm = useWhisperModelForm(whisper, onPickFiles);

  if (!open) {
    return null;
  }

  const selectSection = (next: SettingsSection) => {
    setSection(next);
    setNotice(null);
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
            <p>
              管理模型连接、本地数据位置、内容解析、向量检索、任务流水线、记忆与图标背景色。
            </p>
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
                    settings={models.settings}
                    loading={models.providerState === "loading"}
                    error={models.providerError}
                    saving={models.savingModel}
                    onSave={models.onSaveProviders}
                    onSaveKey={models.onSaveProviderKey}
                    onListModels={models.onListModels}
                    onTestModel={models.onTestModel}
                    onRefresh={onRefresh}
                    onClose={onClose}
                  />
                </div>
              ) : null}

              <StorageSettingsSection
                active={section === "storage"}
                storage={storage.settings}
                providerState={models.providerState}
                providerError={models.providerError}
                saving={storage.saving}
                notice={notice}
                onNotice={setNotice}
                mock={mock}
                onSave={storage.onSave}
                onRefresh={onRefresh}
                onClose={onClose}
              />

              <ParsingSettingsSection
                active={section === "parsing"}
                settings={parsing.settings}
                status={parsing.status}
                state={parsing.state}
                error={parsing.error}
                saving={parsing.saving}
                notice={notice}
                onNotice={setNotice}
                onSave={parsing.onSave}
                onRefresh={onRefresh}
                onClose={onClose}
                whisper={whisper}
                whisperForm={whisperForm}
              />

              <EmbeddingSettingsSection
                active={section === "embedding"}
                controller={embedding}
                mock={mock}
                onRefresh={onRefresh}
                onClose={onClose}
              />

              {section === "pipeline" ? (
                <div
                  id="settings-panel-pipeline"
                  role="tabpanel"
                  aria-labelledby="settings-tab-pipeline"
                  className="settings-panel"
                >
                  <PipelineSettingsPanel
                    view={pipeline.view}
                    state={pipeline.state}
                    error={pipeline.error}
                    saving={pipeline.saving}
                    pipelineModel={pipeline.model}
                    pipelineModelState={pipeline.modelState}
                    pipelineModelError={pipeline.modelError}
                    pipelineModelSaving={pipeline.modelSaving}
                    mock={mock}
                    onSave={pipeline.onSave}
                    onSavePipelineModel={pipeline.onSavePipelineModel}
                    onRefresh={onRefresh}
                  />
                </div>
              ) : null}

              <WatchSettingsSection
                active={section === "watch"}
                bridge={bridge}
                mock={mock}
                onClose={onClose}
              />

              <MemorySettingsSection
                active={section === "memory"}
                bridge={bridge}
              />

              <QuickSearchSettingsSection
                active={section === "quick_search"}
                bridge={bridge}
                mock={mock}
                onClose={onClose}
              />

              <IconSettingsSection
                active={section === "icon"}
                onClose={onClose}
              />
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
