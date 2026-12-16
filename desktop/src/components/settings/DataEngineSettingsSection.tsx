import { useEffect, useRef, useState } from "react";
import type {
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
  StorageSettings,
} from "../../bridge/types";
import type { EmbeddingSettingsController } from "../../hooks/useEmbeddingSettings";
import type { ParsingSettingsState } from "../../hooks/useParsingSettings";
import type { ProviderStorageState } from "../../hooks/useProviderStorageSettings";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { useI18n } from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import { EmbeddingSettingsSection } from "./EmbeddingSettingsSection";
import { ParsingSettingsSection } from "./ParsingSettingsSection";
import { StorageSettingsSection } from "./StorageSettingsSection";
import type { WhisperModelForm } from "./useWhisperModelForm";

export type DataEngineSubSection = "storage" | "parsing" | "embedding";

interface DataEngineSettingsSectionProps {
  /** 非活动分区只保留子表单草稿，不渲染 DOM。 */
  active: boolean;
  /** 从外部（如右上角进度胶囊）跳转时定位到的子分区。 */
  focusSection?: DataEngineSubSection;
  storage: {
    settings: StorageSettings | null;
    saving: boolean;
    onSave: (dataDir: string) => Promise<StorageSettings>;
  };
  models: {
    settings: ModelSettings;
    providerState: ProviderStorageState;
    providerError: string | null;
  };
  parsing: {
    settings: ParsingSettings;
    status: ParsingStatus | null;
    state: ParsingSettingsState;
    error: string | null;
    saving: boolean;
    onSave: (settings: ParsingSettings) => Promise<void>;
  };
  embedding: EmbeddingSettingsController;
  whisper: WhisperModelController;
  whisperForm: WhisperModelForm;
  mock?: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

const SUB_SECTIONS: { id: DataEngineSubSection; labelKey: NoParamMessageKey }[] = [
  { id: "storage", labelKey: "settings.dataEngine.sub.storage" },
  { id: "parsing", labelKey: "settings.dataEngine.sub.parsing" },
  { id: "embedding", labelKey: "settings.dataEngine.sub.embedding" },
];

function scrollSectionIntoView(element: HTMLElement | null) {
  if (!element || typeof element.scrollIntoView !== "function") {
    return;
  }
  try {
    element.scrollIntoView({ block: "start", behavior: "smooth" });
  } catch {
    // 测试环境（jsdom）不支持 scrollIntoView 时忽略。
  }
}

/**
 * 「数据与引擎」合并分区：
 * 将原「数据存储」「解析引擎」「向量检索」统一收敛到一个页签内，
 * 各自保留独立的草稿状态、提示消息与保存操作，顶部提供分区快速跳转。
 */
export function DataEngineSettingsSection({
  active,
  focusSection,
  storage,
  models,
  parsing,
  embedding,
  whisper,
  whisperForm,
  mock = false,
  onRefresh,
  onClose,
}: DataEngineSettingsSectionProps) {
  const { t } = useI18n();
  const [storageNotice, setStorageNotice] = useState<string | null>(null);
  const [parsingNotice, setParsingNotice] = useState<string | null>(null);

  const storageRef = useRef<HTMLDivElement | null>(null);
  const parsingRef = useRef<HTMLDivElement | null>(null);
  const embeddingRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!active) {
      setStorageNotice(null);
      setParsingNotice(null);
    }
  }, [active]);

  useEffect(() => {
    if (!active || !focusSection) {
      return;
    }
    const targetMap: Record<DataEngineSubSection, HTMLElement | null> = {
      storage: storageRef.current,
      parsing: parsingRef.current,
      embedding: embeddingRef.current,
    };
    scrollSectionIntoView(targetMap[focusSection]);
  }, [active, focusSection]);

  if (!active) {
    return (
      <>
        <StorageSettingsSection
          active={false}
          embedded
          storage={storage.settings}
          providerState={models.providerState}
          providerError={models.providerError}
          saving={storage.saving}
          notice={storageNotice}
          onNotice={setStorageNotice}
          mock={mock}
          onSave={storage.onSave}
          onRefresh={onRefresh}
          onClose={onClose}
        />
        <ParsingSettingsSection
          active={false}
          embedded
          settings={parsing.settings}
          status={parsing.status}
          state={parsing.state}
          error={parsing.error}
          saving={parsing.saving}
          notice={parsingNotice}
          onNotice={setParsingNotice}
          onSave={parsing.onSave}
          onRefresh={onRefresh}
          onClose={onClose}
          whisper={whisper}
          whisperForm={whisperForm}
        />
        <EmbeddingSettingsSection
          active={false}
          embedded
          controller={embedding}
          mock={mock}
          onRefresh={onRefresh}
          onClose={onClose}
        />
      </>
    );
  }

  const jumpTo = (target: DataEngineSubSection) => {
    const map: Record<DataEngineSubSection, HTMLElement | null> = {
      storage: storageRef.current,
      parsing: parsingRef.current,
      embedding: embeddingRef.current,
    };
    scrollSectionIntoView(map[target]);
  };

  return (
    <div
      id="settings-panel-data_engine"
      role="tabpanel"
      aria-labelledby="settings-tab-data_engine"
      className="settings-panel data-engine-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.dataEngine.title")}</h3>
          <p>{t("settings.dataEngine.subtitle")}</p>
        </div>
      </div>

      <nav
        className="data-engine-jump-bar"
        aria-label={t("settings.dataEngine.navAria")}
      >
        {SUB_SECTIONS.map((item) => (
          <button
            key={item.id}
            type="button"
            className="filter-pill"
            onClick={() => jumpTo(item.id)}
          >
            {t(item.labelKey)}
          </button>
        ))}
      </nav>

      <div
        id="data-engine-storage"
        data-testid="data-engine-storage"
        ref={storageRef}
        className="data-engine-group"
      >
        <StorageSettingsSection
          active
          embedded
          storage={storage.settings}
          providerState={models.providerState}
          providerError={models.providerError}
          saving={storage.saving}
          notice={storageNotice}
          onNotice={setStorageNotice}
          mock={mock}
          onSave={storage.onSave}
          onRefresh={onRefresh}
          onClose={onClose}
        />
      </div>

      <div
        id="data-engine-parsing"
        data-testid="data-engine-parsing"
        ref={parsingRef}
        className="data-engine-group"
      >
        <ParsingSettingsSection
          active
          embedded
          settings={parsing.settings}
          status={parsing.status}
          state={parsing.state}
          error={parsing.error}
          saving={parsing.saving}
          notice={parsingNotice}
          onNotice={setParsingNotice}
          onSave={parsing.onSave}
          onRefresh={onRefresh}
          onClose={onClose}
          whisper={whisper}
          whisperForm={whisperForm}
        />
      </div>

      <div
        id="data-engine-embedding"
        data-testid="data-engine-embedding"
        ref={embeddingRef}
        className="data-engine-group"
      >
        <EmbeddingSettingsSection
          active
          embedded
          controller={embedding}
          mock={mock}
          onRefresh={onRefresh}
          onClose={onClose}
        />
      </div>
    </div>
  );
}
