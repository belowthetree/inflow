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
import type { AppUpdaterController } from "../hooks/useAppUpdater";
import type { EmbeddingSettingsController } from "../hooks/useEmbeddingSettings";
import type {
  PipelineModelState,
  PipelineSettingsState,
} from "../hooks/usePipelineSettings";
import type { ProviderStorageState } from "../hooks/useProviderStorageSettings";
import type { WhisperModelController } from "../hooks/useWhisperModel";
import { t as translate, useI18n } from "../i18n";
import { PipelineSettingsPanel } from "./PipelineSettingsPanel";
import { DataEngineSettingsSection } from "./settings/DataEngineSettingsSection";
import type { DataEngineSubSection } from "./settings/DataEngineSettingsSection";
import { GeneralSettingsSection } from "./settings/GeneralSettingsSection";
import { IconSettingsSection } from "./settings/IconSettingsSection";
import { MemorySettingsSection } from "./settings/MemorySettingsSection";
import { ModelWebToolsSettingsSection } from "./settings/ModelWebToolsSettingsSection";
import { QuickCaptureSettingsSection } from "./settings/QuickCaptureSettingsSection";
import { QuickSearchSettingsSection } from "./settings/QuickSearchSettingsSection";
import { SubscriptionsSettingsSection } from "./settings/SubscriptionsSettingsSection";
import { WatchSettingsSection } from "./settings/WatchSettingsSection";
import { useWhisperModelForm } from "./settings/useWhisperModelForm";

export type { DataEngineSubSection } from "./settings/DataEngineSettingsSection";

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
  /** 可选应用自动更新控制器（接入常规设置卡片）。 */
  updater?: AppUpdaterController;
  /** 是否有正在进行的 Agent 流式回复，用于在更新重启前提醒用户。 */
  agentBusy?: boolean;
  /** 打开本机文件选择器（导入模型时由窗口能力提供）。 */
  onPickFiles: () => Promise<string[]>;
  onClose: () => void;
  onRefresh: () => void;
  onLibraryMutated?: () => void;
  onOpenItem?: (itemId: string) => void;
  /** 打开时定位到的分区；省略时回到模型提供商。 */
  initialSection?: SettingsSection;
  /** 打开「数据与引擎」时定位到的子分区（例如由向量进度胶囊跳入）。 */
  initialDataEngineFocus?: DataEngineSubSection;
  /** Mock 的设置同样只改内存，界面必须明确说明。 */
  mock?: boolean;
}

export type SettingsSection =
  | "model"
  | "data_engine"
  | "pipeline"
  | "watch"
  | "subscriptions"
  | "memory"
  | "general"
  | "quick_search"
  | "quick_capture"
  | "icon";

const SECTIONS: { id: SettingsSection; label: string; description: string }[] = [
  {
    id: "model",
    get label() {
      return translate("settings.dialog.section.model.label");
    },
    get description() {
      return translate("settings.dialog.section.model.description");
    },
  },
  {
    id: "data_engine",
    get label() {
      return translate("settings.dialog.section.dataEngine.label");
    },
    get description() {
      return translate("settings.dialog.section.dataEngine.description");
    },
  },
  {
    id: "pipeline",
    get label() {
      return translate("settings.dialog.section.pipeline.label");
    },
    get description() {
      return translate("settings.dialog.section.pipeline.description");
    },
  },
  {
    id: "watch",
    get label() {
      return translate("settings.dialog.section.watch.label");
    },
    get description() {
      return translate("settings.dialog.section.watch.description");
    },
  },
  {
    id: "subscriptions",
    get label() {
      return translate("settings.dialog.section.subscriptions.label");
    },
    get description() {
      return translate("settings.dialog.section.subscriptions.description");
    },
  },
  {
    id: "memory",
    get label() {
      return translate("settings.dialog.section.memory.label");
    },
    get description() {
      return translate("settings.dialog.section.memory.description");
    },
  },
  {
    id: "general",
    get label() {
      return translate("settings.general.title");
    },
    get description() {
      return translate("settings.general.tabDescription");
    },
  },
  {
    id: "quick_search",
    get label() {
      return translate("settings.dialog.section.quickSearch.label");
    },
    get description() {
      return translate("settings.dialog.section.quickSearch.description");
    },
  },
  {
    id: "quick_capture",
    get label() {
      return translate("settings.dialog.section.quickCapture.label");
    },
    get description() {
      return translate("settings.dialog.section.quickCapture.description");
    },
  },
  {
    id: "icon",
    get label() {
      return translate("settings.dialog.section.icon.label");
    },
    get description() {
      return translate("settings.dialog.section.icon.description");
    },
  },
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
  updater,
  agentBusy = false,
  onPickFiles,
  onClose,
  onRefresh,
  onLibraryMutated,
  onOpenItem,
  initialSection,
  initialDataEngineFocus,
  mock = false,
}: SettingsDialogProps) {
  const { t } = useI18n();
  const [section, setSection] = useState<SettingsSection>(
    initialSection ?? "model",
  );

  useEffect(() => {
    if (open) {
      setSection(initialSection ?? "model");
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
    const tabEl = document.getElementById(`settings-tab-${next}`);
    tabEl?.focus();
    tabEl?.scrollIntoView?.({ block: "nearest" });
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
            <h2 id="settings-title">{t("settings.dialog.title")}</h2>
            <p>{t("settings.dialog.subtitle")}</p>
          </div>
          <button
            type="button"
            className="task-center-close"
            aria-label={t("settings.dialog.closeAria")}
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
            aria-label={t("settings.dialog.tabsAria")}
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
                {t("settings.dialog.mockNote")}
              </p>
            ) : null}

            <div className="settings-content">
              <ModelWebToolsSettingsSection
                active={section === "model"}
                models={models}
                bridge={bridge}
                mock={mock}
                onRefresh={onRefresh}
                onClose={onClose}
              />

              <DataEngineSettingsSection
                active={section === "data_engine"}
                focusSection={
                  section === "data_engine" ? initialDataEngineFocus : undefined
                }
                storage={storage}
                models={models}
                parsing={parsing}
                embedding={embedding}
                whisper={whisper}
                whisperForm={whisperForm}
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

              <SubscriptionsSettingsSection
                active={section === "subscriptions"}
                bridge={bridge}
                mock={mock}
                onRefresh={onRefresh}
                onLibraryMutated={onLibraryMutated}
                onOpenItem={onOpenItem}
                onClose={onClose}
              />

              <MemorySettingsSection
                active={section === "memory"}
                bridge={bridge}
              />

              <GeneralSettingsSection
                active={section === "general"}
                bridge={bridge}
                updater={updater}
                agentBusy={agentBusy}
                mock={mock}
                onClose={onClose}
              />

              <QuickSearchSettingsSection
                active={section === "quick_search"}
                bridge={bridge}
                mock={mock}
                onClose={onClose}
              />

              <QuickCaptureSettingsSection
                active={section === "quick_capture"}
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
