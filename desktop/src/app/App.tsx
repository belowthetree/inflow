import { useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import { AgentPanel } from "../components/AgentPanel";
import { CaptureComposer } from "../components/CaptureComposer";
import { DevModeBanner } from "../components/DevModeBanner";
import { ErrorNotice } from "../components/ErrorNotice";
import { ItemDetail } from "../components/ItemDetail";
import { ItemList } from "../components/ItemList";
import { SearchField } from "../components/SearchField";
import { SettingsDialog } from "../components/SettingsDialog";
import { TaskCenter } from "../components/TaskCenter";
import { useFileDrop } from "../hooks/useFileDrop";
import { useJobs } from "../hooks/useJobs";
import { useLibrary } from "../hooks/useLibrary";
import { useParsingSettings } from "../hooks/useParsingSettings";
import { usePipelineSettings } from "../hooks/usePipelineSettings";
import { useProviderStorageSettings } from "../hooks/useProviderStorageSettings";
import { useWhisperModel } from "../hooks/useWhisperModel";
import { useTheme } from "../lib/theme";

interface AppProps {
  bridge: DesktopBridge;
}

type WorkspaceTab = "agent" | "library";

const WORKSPACE_TABS: { id: WorkspaceTab; label: string }[] = [
  { id: "agent", label: "Agent 对话" },
  { id: "library", label: "文件检索" },
];

function NavIcon({ name }: { name: WorkspaceTab | "tasks" | "settings" }) {
  const paths: Record<WorkspaceTab | "tasks" | "settings", ReactNode> = {
    agent: (
      <>
        <path d="M7 7.5h10M7 11h6" />
        <path d="M20 11.5a7.5 7.5 0 0 1-11.1 6.6L4 19.5l1.5-4.4A7.5 7.5 0 1 1 20 11.5Z" />
      </>
    ),
    library: (
      <>
        <circle cx="10.5" cy="10.5" r="6.25" />
        <path d="m15.2 15.2 4.3 4.3M8 8.5h5M8 11.5h3" />
      </>
    ),
    tasks: (
      <>
        <path d="M9 6h10M9 12h10M9 18h10" />
        <path d="m4 6 1 1 2-2M4 12l1 1 2-2M4 18l1 1 2-2" />
      </>
    ),
    settings: (
      <>
        <circle cx="12" cy="12" r="3.25" />
        <path d="M12 2.75v2M12 19.25v2M2.75 12h2M19.25 12h2M5.46 5.46l1.42 1.42M17.12 17.12l1.42 1.42M18.54 5.46l-1.42 1.42M6.88 17.12l-1.42 1.42" />
      </>
    ),
  };
  return (
    <svg
      className="nav-icon"
      viewBox="0 0 24 24"
      width="19"
      height="19"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths[name]}
    </svg>
  );
}

/** 主窗口：左侧双页签，Agent 与文件检索共享同一 DesktopBridge。 */
export function App({ bridge }: AppProps) {
  const library = useLibrary(bridge);
  const { theme, toggleTheme } = useTheme();
  const [activeTab, setActiveTab] = useState<WorkspaceTab>("agent");
  const [taskOpen, setTaskOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [picking, setPicking] = useState(false);
  const [pickerError, setPickerError] = useState<string | null>(null);
  const parsing = useParsingSettings(bridge, settingsOpen);
  const pipeline = usePipelineSettings(bridge, settingsOpen);
  const whisper = useWhisperModel(bridge, settingsOpen, parsing.refresh);
  const providerStorage = useProviderStorageSettings(bridge, settingsOpen);
  const jobs = useJobs(bridge, {
    enabled: taskOpen,
    onSettled: () => {
      library.refresh();
      library.reloadSelected();
    },
  });
  const fileDrop = useFileDrop(bridge, (items) => {
    library.refresh();
    jobs.refresh();
    setTaskOpen(true);
    setActiveTab("library");
    const first = items[0];
    if (first) {
      library.selectItem(first.id);
      window.setTimeout(() => {
        library.refresh();
        library.reloadSelected();
      }, 2500);
    }
  });
  const { info } = bridge;
  const isMock = info.runtime === "mock";

  const handlePickFiles = async () => {
    if (picking) {
      return;
    }
    setPicking(true);
    setPickerError(null);
    try {
      const paths = await bridge.pickFiles();
      await fileDrop.capturePaths(paths);
    } catch (pickerFailure) {
      setPickerError(
        describeError(pickerFailure, "无法打开文件选择器，请稍后重试。"),
      );
    } finally {
      setPicking(false);
    }
  };

  const openLibraryItem = (itemId: string) => {
    library.openItem(itemId);
    setActiveTab("library");
    setTaskOpen(false);
  };

  const handleTabKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    let nextIndex: number | null = null;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") {
      nextIndex = (index + 1) % WORKSPACE_TABS.length;
    } else if (event.key === "ArrowUp" || event.key === "ArrowLeft") {
      nextIndex = (index - 1 + WORKSPACE_TABS.length) % WORKSPACE_TABS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = WORKSPACE_TABS.length - 1;
    }
    if (nextIndex === null) {
      return;
    }
    event.preventDefault();
    const next = WORKSPACE_TABS[nextIndex];
    setActiveTab(next.id);
    document.getElementById(`workspace-tab-${next.id}`)?.focus();
  };

  const savedHint = isMock ? "开发模式，仅当前会话" : "已保存";
  const modeLabel = isMock
    ? "开发模式"
    : info.persistence
      ? "本地核心"
      : "核心未连接";
  const countLabel = !library.loadedOnce
    ? "读取中"
    : library.query.trim()
      ? `${library.total} 条匹配`
      : `${library.total} 条`;

  return (
    <div className="app-shell">
      <aside className="sidebar" aria-label="InfoWorld 导航">
        <div className="brand">
          <span className="brand-mark" aria-hidden="true">IW</span>
          <span className="brand-copy">
            <span className="brand-title">InfoWorld</span>
            <span className="brand-subtitle">本地优先的信息管家</span>
          </span>
        </div>

        <div className="local-first-note">
          <span className="local-first-dot" aria-hidden="true" />
          <span>
            <strong>你的信息，由你掌控</strong>
            <small>收入、检索与解析都在本地完成</small>
          </span>
        </div>

        <nav className="primary-nav" aria-label="主导航">
          <div
            className="workspace-tabs"
            role="tablist"
            aria-label="工作区"
            aria-orientation="vertical"
          >
            {WORKSPACE_TABS.map((tab, index) => (
              <button
                type="button"
                role="tab"
                id={`workspace-tab-${tab.id}`}
                key={tab.id}
                className={`workspace-tab${activeTab === tab.id ? " is-active" : ""}`}
                aria-label={tab.label}
                aria-selected={activeTab === tab.id}
                aria-controls={`workspace-panel-${tab.id}`}
                tabIndex={activeTab === tab.id ? 0 : -1}
                onClick={() => setActiveTab(tab.id)}
                onKeyDown={(event) => handleTabKeyDown(event, index)}
              >
                <NavIcon name={tab.id} />
                <span className="workspace-tab-label">{tab.label}</span>
                {activeTab === tab.id ? (
                  <span className="active-tab-mark" aria-hidden="true" />
                ) : null}
              </button>
            ))}
          </div>
        </nav>

        <div className="sidebar-footer">
          <button
            type="button"
            className="sidebar-action"
            aria-label="任务中心"
            aria-haspopup="dialog"
            aria-expanded={taskOpen}
            title="查看后台解析任务"
            onClick={() => setTaskOpen(true)}
          >
            <NavIcon name="tasks" />
            <span className="sidebar-action-label">任务中心</span>
            {jobs.activeCount > 0 ? (
              <span className="task-badge" aria-label={`${jobs.activeCount} 个进行中任务`}>
                {jobs.activeCount}
              </span>
            ) : jobs.failedCount > 0 ? (
              <span
                className="task-badge task-badge-error"
                aria-label={`${jobs.failedCount} 个失败任务`}
              >
                {jobs.failedCount}
              </span>
            ) : null}
          </button>
          <button
            type="button"
            className="sidebar-action"
            aria-label="设置"
            aria-haspopup="dialog"
            aria-expanded={settingsOpen}
            title="模型提供商、数据存储、解析引擎与任务流水线"
            onClick={() => setSettingsOpen(true)}
          >
            <NavIcon name="settings" />
            <span className="sidebar-action-label">设置</span>
          </button>
          <button
            type="button"
            className="sidebar-action"
            aria-label={theme === "dark" ? "切换到浅色模式" : "切换到深色模式"}
            title={theme === "dark" ? "切换到浅色模式" : "切换到深色模式"}
            onClick={toggleTheme}
          >
            <svg
              className="nav-icon"
              viewBox="0 0 24 24"
              width="19"
              height="19"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.6"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              {theme === "dark" ? (
                <>
                  <circle cx="12" cy="12" r="4" />
                  <path d="M12 2.75v2M12 19.25v2M2.75 12h2M19.25 12h2M5.46 5.46l1.42 1.42M17.12 17.12l1.42 1.42M18.54 5.46l-1.42 1.42M6.88 17.12l-1.42 1.42" />
                </>
              ) : (
                <path d="M20 13.5A8.1 8.1 0 0 1 10.5 4 8.1 8.1 0 1 0 20 13.5Z" />
              )}
            </svg>
            <span className="sidebar-action-label">
              {theme === "dark" ? "浅色模式" : "深色模式"}
            </span>
          </button>
          <div
            className={`runtime-status${isMock ? " runtime-status-mock" : ""}`}
            title={`${info.bridgeName} · ${info.description}`}
          >
            <span className="runtime-dot" aria-hidden="true" />
            <span className="runtime-copy">
              <strong>{modeLabel}</strong>
              <small>{isMock ? "内存预览 · 不持久化" : info.bridgeName}</small>
            </span>
          </div>
        </div>
      </aside>

      <div className="app-stage">
        <DevModeBanner info={info} />

        <section
          className="agent-tab-panel"
          id="workspace-panel-agent"
          role="tabpanel"
          aria-labelledby="workspace-tab-agent"
          hidden={activeTab !== "agent"}
        >
          <AgentPanel
            bridge={bridge}
            modeLabel={modeLabel}
            onOpenCitation={openLibraryItem}
          />
        </section>

        <main
          className="workspace"
          id="workspace-panel-library"
          role="tabpanel"
          aria-labelledby="workspace-tab-library"
          hidden={activeTab !== "library"}
        >
          <section className="library-pane" aria-label="文件检索与收入">
            <div className="pane-heading">
              <div>
                <span className="pane-eyebrow">LOCAL LIBRARY</span>
                <h1>文件检索</h1>
                <p>先保存，再理解</p>
              </div>
              <span className="item-count" aria-live="polite">{countLabel}</span>
            </div>

            <CaptureComposer onCapture={library.captureText} savedHint={savedHint} />

            {!isMock ? (
              <div className="file-capture-row">
                <button
                  type="button"
                  className="file-picker-button"
                  disabled={picking}
                  onClick={() => void handlePickFiles()}
                >
                  {picking ? "选择中…" : "选择文件…"}
                </button>
                <p className="file-drop-hint">
                  或将 PDF、Word、Excel、PPT 或 HTML 文件拖入窗口
                </p>
              </div>
            ) : null}
            {pickerError ? (
              <p className="field-error file-drop-error" role="alert">{pickerError}</p>
            ) : null}
            {fileDrop.message ? (
              <p className="file-drop-status" role="status">{fileDrop.message}</p>
            ) : null}
            {fileDrop.error ? (
              <p className="field-error file-drop-error" role="alert">{fileDrop.error}</p>
            ) : null}

            <SearchField value={library.query} onChange={library.setQuery} />

            {library.listError && library.items.length > 0 ? (
              <ErrorNotice compact message={library.listError} onRetry={library.refresh} />
            ) : null}

            <ItemList
              items={library.items}
              selectedId={library.selectedId}
              listState={library.listState}
              loadedOnce={library.loadedOnce}
              listError={library.listError}
              query={library.query.trim()}
              onSelect={library.selectItem}
              onDelete={library.deleteItem}
              onClearSearch={() => library.setQuery("")}
              onRetry={library.refresh}
            />
          </section>

          <section className="detail-pane" aria-label="条目详情">
            <ItemDetail
              item={library.selectedItem}
              state={library.detailState}
              error={library.detailError}
              onRetry={library.retryDetail}
            />
          </section>
        </main>
      </div>

      {fileDrop.active ? (
        <div className="drop-overlay" role="status" aria-live="polite">
          <strong>松开以收入文件</strong>
          <span>文件会保存到本地核心，并在后台解析</span>
        </div>
      ) : null}

      <TaskCenter
        open={taskOpen}
        jobs={jobs.jobs}
        counts={jobs.counts}
        state={jobs.state}
        error={jobs.error}
        onClose={() => setTaskOpen(false)}
        onRefresh={jobs.refresh}
        onRetry={jobs.retry}
        onCancel={jobs.cancel}
        onOpenItem={openLibraryItem}
        onLoadDetails={(jobId) => bridge.getJobDetails(jobId)}
        onLoadNarratives={(itemId) => bridge.narrativesForItem(itemId)}
      />

      <SettingsDialog
        open={settingsOpen}
        parsing={{
          settings: parsing.settings,
          status: parsing.status,
          state: parsing.state,
          error: parsing.error,
          saving: parsing.saving,
          onSave: parsing.save,
        }}
        models={{
          settings: providerStorage.modelSettings,
          providerState: providerStorage.state,
          providerError: providerStorage.error,
          savingModel: providerStorage.savingModel,
          onSaveProviders: providerStorage.saveProviders,
          onSaveProviderKey: providerStorage.saveProviderKey,
          onListModels: providerStorage.listModels,
          onTestModel: providerStorage.testModel,
        }}
        storage={{
          settings: providerStorage.storage,
          saving: providerStorage.savingStorage,
          onSave: providerStorage.saveStorage,
        }}
        pipeline={{
          view: pipeline.view,
          state: pipeline.state,
          error: pipeline.error,
          saving: pipeline.saving,
          model: pipeline.pipelineModel,
          modelState: pipeline.modelState,
          modelError: pipeline.modelError,
          modelSaving: pipeline.modelSaving,
          onSave: pipeline.save,
          onSavePipelineModel: pipeline.saveModel,
        }}
        whisper={whisper}
        onPickFiles={() => bridge.pickFiles()}
        mock={isMock}
        onClose={() => setSettingsOpen(false)}
        onRefresh={() => {
          parsing.refresh();
          pipeline.refresh();
          providerStorage.refresh();
          whisper.refresh();
        }}
      />
    </div>
  );
}
