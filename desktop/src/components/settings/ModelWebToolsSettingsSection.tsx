import { useRef } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderInput,
  ModelProviderKeyInput,
  ModelSettings,
} from "../../bridge/types";
import type { ProviderStorageState } from "../../hooks/useProviderStorageSettings";
import { useI18n } from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import { ModelProvidersPanel } from "../ModelProvidersPanel";
import { WebToolsSettingsSection } from "./WebToolsSettingsSection";

type ModelWebToolsSubSection = "providers" | "web_tools";

interface ModelWebToolsSettingsSectionProps {
  active: boolean;
  models: {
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
  };
  bridge: DesktopBridge;
  mock?: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

const SUB_SECTIONS: {
  id: ModelWebToolsSubSection;
  labelKey: NoParamMessageKey;
}[] = [
  { id: "providers", labelKey: "settings.modelWebTools.sub.providers" },
  { id: "web_tools", labelKey: "settings.modelWebTools.sub.webTools" },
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
 * 「模型与联网」合并分区：
 * 将原「模型提供商」与「联网工具」收敛在一个页签内，
 * 各自保留独立表单与保存按钮，顶部提供快速定位导航。
 */
export function ModelWebToolsSettingsSection({
  active,
  models,
  bridge,
  mock = false,
  onRefresh,
  onClose,
}: ModelWebToolsSettingsSectionProps) {
  const { t } = useI18n();
  const providersRef = useRef<HTMLDivElement | null>(null);
  const webToolsRef = useRef<HTMLDivElement | null>(null);

  if (!active) {
    return null;
  }

  const jumpTo = (target: ModelWebToolsSubSection) => {
    const map: Record<ModelWebToolsSubSection, HTMLElement | null> = {
      providers: providersRef.current,
      web_tools: webToolsRef.current,
    };
    scrollSectionIntoView(map[target]);
  };

  return (
    <div
      id="settings-panel-model"
      role="tabpanel"
      aria-labelledby="settings-tab-model"
      className="settings-panel data-engine-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.modelWebTools.title")}</h3>
          <p>{t("settings.modelWebTools.subtitle")}</p>
        </div>
      </div>

      <nav
        className="data-engine-jump-bar"
        aria-label={t("settings.modelWebTools.navAria")}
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
        id="model-section-providers"
        data-testid="model-section-providers"
        ref={providersRef}
        className="data-engine-group"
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

      <div
        id="model-section-web-tools"
        data-testid="model-section-web-tools"
        ref={webToolsRef}
        className="data-engine-group"
      >
        <WebToolsSettingsSection
          active
          embedded
          bridge={bridge}
          mock={mock}
          onClose={onClose}
        />
      </div>
    </div>
  );
}
