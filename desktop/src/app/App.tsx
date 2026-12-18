import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureTextInput,
  ExternalCaptureNotice,
  HybridSearchHit,
  LibraryItem,
  QuickSearchHandoff,
} from "../bridge/types";
import { CaptureToast } from "../components/CaptureToast";
import { DevModeBanner } from "../components/DevModeBanner";
import { SearchHistoryDrawer } from "../components/history-drawer/SearchHistoryDrawer";
import { ItemDetailModal } from "../components/ItemDetailModal";
import { OnboardingGuide } from "../components/OnboardingGuide";
import { focusHitCard } from "../components/presenters/SearchResultFeed";
import { SearchHomePage } from "../components/search-home/SearchHomePage";
import { SettingsDialog } from "../components/SettingsDialog";
import type {
  DataEngineSubSection,
  SettingsSection,
} from "../components/SettingsDialog";
import { EmbeddingProgressBadge } from "../components/settings/EmbeddingProgressBadge";
import { UpdateProgressBadge } from "../components/settings/UpdateProgressBadge";
import { TaskCenter } from "../components/TaskCenter";
import { useAppUpdater } from "../hooks/useAppUpdater";
import { useCaptureToast } from "../hooks/useCaptureToast";
import { useEmbeddingSettings } from "../hooks/useEmbeddingSettings";
import { useFileDrop } from "../hooks/useFileDrop";
import { useItemReanalyze } from "../hooks/useItemReanalyze";
import { useJobs } from "../hooks/useJobs";
import { useLibrary } from "../hooks/useLibrary";
import { useLibraryCollections } from "../hooks/useLibraryCollections";
import { useParsingSettings } from "../hooks/useParsingSettings";
import { usePipelineSettings } from "../hooks/usePipelineSettings";
import { useProviderStorageSettings } from "../hooks/useProviderStorageSettings";
import { useSearchHistory } from "../hooks/useSearchHistory";
import { useSearchWorkspace } from "../hooks/useSearchWorkspace";
import { useWhisperModel } from "../hooks/useWhisperModel";
import { useI18n } from "../i18n";
import {
  buildCaptureErrorNotice,
  resolveExternalCaptureNotice,
} from "../lib/captureFeedback";
import { hasSeenOnboarding, markOnboardingSeen } from "../lib/onboarding";
import {
  notifyLibraryMutatedAcrossWindows,
  subscribeCrossWindowSync,
} from "../lib/quickSearchSync";
import { useTheme } from "../lib/theme";

interface AppProps {
  bridge: DesktopBridge;
}

const DRAWER_OPEN_STORAGE_KEY = "iw.drawer.open";

function loadInitialDrawerOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(DRAWER_OPEN_STORAGE_KEY);
    if (raw === "false") {
      return false;
    }
  } catch {
    // 隐私模式或测试环境无 localStorage 时默认展开。
  }
  return true;
}

/**
 * 主窗口（Search-First 架构）：
 * - 左侧可折叠/常驻搜索历史抽屉，底部固定任务中心、设置与主题切换；
 * - 主工作区以居中 Google 风格搜索框为入口，输入即触发本地文本+向量检索，
 *   按 Enter 发送给 Agent 深度推荐与双轨富图文编排；
 * - 居中条目详情模态窗承载多格式受控预览、密码按需解密与关联叙事。
 */
export function App({ bridge }: AppProps) {
  const { t } = useI18n();
  const library = useLibrary(bridge);
  const { theme, toggleTheme } = useTheme();
  const [drawerOpen, setDrawerOpenState] = useState<boolean>(
    loadInitialDrawerOpen,
  );
  const [detailModalOpen, setDetailModalOpen] = useState(false);
  const [taskOpen, setTaskOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] =
    useState<SettingsSection | null>(null);
  const [settingsDataFocus, setSettingsDataFocus] =
    useState<DataEngineSubSection | null>(null);
  const [picking, setPicking] = useState(false);
  const [pickerError, setPickerError] = useState<string | null>(null);
  const [onboardingOpen, setOnboardingOpen] = useState<boolean>(
    () => !hasSeenOnboarding(),
  );
  const searchInputRef = useRef<HTMLTextAreaElement | null>(null);

  const setDrawerOpen = useCallback((next: boolean | ((v: boolean) => boolean)) => {
    setDrawerOpenState((prev) => {
      const value = typeof next === "function" ? next(prev) : next;
      try {
        window.localStorage.setItem(
          DRAWER_OPEN_STORAGE_KEY,
          value ? "true" : "false",
        );
      } catch {
        // 忽略存储写入异常。
      }
      return value;
    });
  }, []);

  const setupActive = settingsOpen || onboardingOpen;
  const parsing = useParsingSettings(bridge, setupActive);
  const embedding = useEmbeddingSettings(bridge, setupActive);
  const pipeline = usePipelineSettings(bridge, settingsOpen);
  const whisper = useWhisperModel(bridge, setupActive, parsing.refresh);
  const providerStorage = useProviderStorageSettings(bridge, setupActive);
  const collections = useLibraryCollections(bridge, true, library.view);
  const history = useSearchHistory(bridge);
  const updater = useAppUpdater(bridge, bridge.info.runtime === "mock");
  const captureToast = useCaptureToast();

  const openLibraryItem = useCallback(
    (itemId: string) => {
      library.openItem(itemId);
      setDetailModalOpen(true);
      setTaskOpen(false);
    },
    [library],
  );

  const workspace = useSearchWorkspace(bridge, {
    onHistoryMutated: () => {
      void history.refresh();
    },
    onOpenItem: openLibraryItem,
  });

  // 关闭详情（Escape / 遮罩 / 关闭按钮 / 删除后）：焦点仍由模态窗交还打开前的元素。
  const closeDetailModal = useCallback(() => {
    setDetailModalOpen(false);
  }, []);

  // 鼠标后退键 / 退格键：返回卡片列表，把键盘游标与焦点都交还给选中的那张结果卡。
  const backToCardList = useCallback(() => {
    const returnId = library.selectedId;
    setDetailModalOpen(false);
    if (!returnId) {
      return;
    }
    workspace.setActiveHitId(returnId);
    // 模态窗卸载时会先把焦点还给打开前的元素；下一拍再落到选中卡片上。
    window.setTimeout(() => {
      focusHitCard(returnId);
    }, 0);
  }, [library.selectedId, workspace.setActiveHitId]);

  const jobs = useJobs(bridge, {
    enabled: taskOpen,
    onSettled: () => {
      library.refresh();
      library.reloadSelected();
      collections.refresh();
      workspace.refreshCurrentSearch();
    },
  });

  const itemReanalyze = useItemReanalyze(bridge, {
    onReanalyzed: (result) => {
      library.applyUpdatedItem(result.item);
      jobs.refresh();
    },
  });

  const fileDrop = useFileDrop(
    bridge,
    (items) => {
      if (items.length > 0) {
        markOnboardingSeen();
        setOnboardingOpen(false);
      }
      library.refresh();
      jobs.refresh();
      collections.refresh();
      workspace.refreshCurrentSearch();
      setTaskOpen(true);
      const first = items[0];
      if (first) {
        library.openItem(first.id);
        setDetailModalOpen(true);
        window.setTimeout(() => {
          library.refresh();
          library.reloadSelected();
          workspace.refreshCurrentSearch();
        }, 2500);
      }
    },
    {
      onNotify: (notice) =>
        captureToast.showToast(
          notice.tone === "success" ? { ...notice, itemId: undefined } : notice,
        ),
    },
  );

  // 全局快捷键：Ctrl/Cmd + B 切换搜索历史侧栏
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "b") {
        event.preventDefault();
        setDrawerOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [setDrawerOpen]);

  // 跨窗口同步：快速搜索浮窗写入搜索历史或更新条目后，主窗口静默刷新。
  const historyRefreshRef = useRef(history.refresh);
  historyRefreshRef.current = history.refresh;
  const libraryRefreshRef = useRef(library.refresh);
  libraryRefreshRef.current = library.refresh;
  const collectionsRefreshRef = useRef(collections.refresh);
  collectionsRefreshRef.current = collections.refresh;
  const workspaceApplyHandoffRef = useRef(workspace.applyHandoff);
  workspaceApplyHandoffRef.current = workspace.applyHandoff;
  const workspaceRefreshRef = useRef(workspace.refreshCurrentSearch);
  workspaceRefreshRef.current = workspace.refreshCurrentSearch;
  const showCaptureToastRef = useRef(captureToast.showToast);
  showCaptureToastRef.current = captureToast.showToast;

  useEffect(() => {
    return subscribeCrossWindowSync({
      onHistoryMutated: () => {
        void historyRefreshRef.current();
      },
      onLibraryMutated: () => {
        libraryRefreshRef.current();
        collectionsRefreshRef.current();
        workspaceRefreshRef.current();
      },
    });
  }, []);

  // 接收快速搜索浮窗移交及桌面外部采集（单实例 / 托盘后台入库）同步事件。
  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      return;
    }
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    void import("@tauri-apps/api/event")
      .then(async ({ listen }) => {
        if (disposed) return;
        const stopHandoff = await listen<QuickSearchHandoff>(
          "quick-search:handoff",
          (event) => {
            if (disposed || !event.payload) return;
            void workspaceApplyHandoffRef.current(event.payload);
            void historyRefreshRef.current();
          },
        );
        if (disposed) {
          stopHandoff();
          return;
        }
        unlisteners.push(stopHandoff);

        const stopMutated = await listen<unknown>("library:mutated", () => {
          if (disposed) return;
          libraryRefreshRef.current();
          collectionsRefreshRef.current();
          workspaceRefreshRef.current();
          notifyLibraryMutatedAcrossWindows();
        });
        if (disposed) {
          stopMutated();
          return;
        }
        unlisteners.push(stopMutated);

        const stopNotice = await listen<ExternalCaptureNotice>(
          "external-capture:notice",
          (event) => {
            const payload = event.payload;
            if (disposed || !payload) return;
            showCaptureToastRef.current(resolveExternalCaptureNotice(payload));
          },
        );
        if (disposed) {
          stopNotice();
          return;
        }
        unlisteners.push(stopNotice);
      })
      .catch(() => {
        // 非 Tauri 运行时忽略。
      });
    return () => {
      disposed = true;
      for (const stop of unlisteners) {
        stop();
      }
    };
  }, [bridge.info.runtime]);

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
      const message = describeError(
        pickerFailure,
        t("shell.picker.filesError"),
      );
      setPickerError(message);
      captureToast.showToast(buildCaptureErrorNotice(message));
    } finally {
      setPicking(false);
    }
  };

  const handlePickFolder = async () => {
    if (picking) {
      return;
    }
    setPicking(true);
    setPickerError(null);
    try {
      const path = await bridge.pickFolder();
      if (path) {
        await fileDrop.capturePaths([path]);
      }
    } catch (pickerFailure) {
      const message = describeError(
        pickerFailure,
        t("shell.picker.folderError"),
      );
      setPickerError(message);
      captureToast.showToast(buildCaptureErrorNotice(message));
    } finally {
      setPicking(false);
    }
  };

  const closeOnboarding = useCallback(() => {
    markOnboardingSeen();
    setOnboardingOpen(false);
  }, []);

  const scheduleWebpageRefresh = useCallback(() => {
    window.setTimeout(() => {
      jobs.refresh();
      library.refresh();
      library.reloadSelected();
      collections.refresh();
      workspace.refreshCurrentSearch();
    }, 2500);
  }, [collections, jobs, library, workspace]);

  const handleCaptureText = async (input: CaptureTextInput) => {
    const result = await library.captureText(input);
    const hasChildWebpages = (result.item.linkedWebpages?.length ?? 0) > 0;
    if (result.item.primaryType === "webpage" || hasChildWebpages) {
      jobs.refresh();
    }
    collections.refresh();
    workspace.refreshCurrentSearch();
    if (result.jobId || result.item.primaryType === "webpage" || hasChildWebpages) {
      scheduleWebpageRefresh();
    }
    return result;
  };

  const handleCaptureSecret = async (input: CaptureSecretInput) => {
    const result = await library.captureSecret(input);
    collections.refresh();
    workspace.refreshCurrentSearch();
    return result;
  };

  const recordHitSelection = (hit: HybridSearchHit) => {
    const activeQuery = workspace.query.trim();
    if (activeQuery) {
      void history.recordInstantClick({
        query: activeQuery,
        searchMode: workspace.searchMode,
        filters: {
          ...(workspace.categoryFilter
            ? { category: workspace.categoryFilter }
            : {}),
          ...(workspace.tagFilters.length > 0
            ? { tags: [...workspace.tagFilters] }
            : {}),
          ...(workspace.formatFilter ? { format: workspace.formatFilter } : {}),
        },
        clickedItemId: hit.itemId,
        resultCount: workspace.totalHits,
      });
    }
  };

  const handleSelectHit = (hit: HybridSearchHit) => {
    recordHitSelection(hit);
    openLibraryItem(hit.itemId);
  };

  // 文件夹卡片展开只记录本次点击的历史，不打开详情模态窗。
  const handleFolderExpanded = (hit: HybridSearchHit) => {
    recordHitSelection(hit);
  };

  const handleItemUpdated = (updated: LibraryItem) => {
    library.applyUpdatedItem(updated);
    collections.refresh();
    workspace.refreshCurrentSearch();
  };

  const handleDeleteFromModal = async (itemId: string) => {
    await library.deleteItem(itemId);
    collections.refreshCategories();
    workspace.refreshCurrentSearch();
  };

  const handleNewSearch = () => {
    workspace.resetToHome();
    setDetailModalOpen(false);
    window.setTimeout(() => {
      searchInputRef.current?.focus();
    }, 0);
  };

  const savedHint = isMock ? t("shell.savedHint.mock") : t("common.saved");
  const modeLabel = isMock
    ? t("shell.mode.mock")
    : info.persistence
      ? t("shell.mode.localCore")
      : t("shell.mode.disconnected");

  return (
    <>
      <div
        className={`search-app-shell${drawerOpen ? " has-drawer-open" : " has-drawer-collapsed"}`}
        aria-hidden={onboardingOpen || undefined}
      >
      <SearchHistoryDrawer
        open={drawerOpen}
        onToggleOpen={() => setDrawerOpen((open) => !open)}
        history={history}
        activeHistoryId={workspace.activeHistoryId}
        onSelectEntry={(entry) => {
          void workspace.restoreHistoryEntry(entry);
        }}
        onNewSearch={handleNewSearch}
        taskOpen={taskOpen}
        runningTaskCount={jobs.runningCount}
        onOpenTasks={() => setTaskOpen(true)}
        settingsOpen={settingsOpen}
        onOpenSettings={() => {
          setSettingsSection(null);
          setSettingsDataFocus(null);
          setSettingsOpen(true);
        }}
        guideOpen={onboardingOpen}
        onOpenGuide={() => setOnboardingOpen(true)}
        updateAvailableVersion={
          updater.hasVisibleUpdate
            ? (updater.status?.release?.version ?? null)
            : null
        }
        updateIsPrerelease={
          updater.status?.release?.channel === "prerelease"
        }
        onOpenUpdate={() => {
          setSettingsSection("general");
          setSettingsDataFocus(null);
          setSettingsOpen(true);
        }}
        info={info}
        modeLabel={modeLabel}
      />

      <div className="search-app-stage">
        <DevModeBanner info={info} />

        <div className="search-stage-body">
          <button
            type="button"
            className="stage-theme-toggle"
            aria-label={
              theme === "dark"
                ? t("shell.theme.switchToLight")
                : t("shell.theme.switchToDark")
            }
            title={
              theme === "dark"
                ? t("shell.theme.switchToLight")
                : t("shell.theme.switchToDark")
            }
            onClick={toggleTheme}
          >
            <svg
              className="nav-icon"
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.75"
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
            <span className="stage-theme-toggle-label">
              {theme === "dark" ? t("shell.theme.light") : t("shell.theme.dark")}
            </span>
          </button>

          <SearchHomePage
            bridge={bridge}
            workspace={workspace}
            library={library}
            collections={collections}
            searchInputRef={searchInputRef}
            selectedItemId={detailModalOpen ? library.selectedId : null}
            savedHint={savedHint}
            isMock={isMock}
            picking={picking}
            pickerError={pickerError}
            fileDropMessage={fileDrop.message}
            fileDropError={fileDrop.error}
            onPickFiles={() => void handlePickFiles()}
            onPickFolder={() => void handlePickFolder()}
            onJobsMutated={() => {
              jobs.refresh();
              library.refresh();
              collections.refresh();
              workspace.refreshCurrentSearch();
            }}
            onCaptureNotify={captureToast.showToast}
            onCaptureText={handleCaptureText}
            onCaptureSecret={handleCaptureSecret}
            onSelectHit={handleSelectHit}
            onFolderExpanded={handleFolderExpanded}
            onOpenItem={openLibraryItem}
            onReanalyze={itemReanalyze.reanalyze}
            reanalyzeStates={itemReanalyze.entries}
          />
        </div>
      </div>

      <ItemDetailModal
        open={detailModalOpen}
        bridge={bridge}
        item={library.selectedItem}
        state={library.detailState}
        error={library.detailError}
        onClose={closeDetailModal}
        onBack={backToCardList}
        onRetry={library.retryDetail}
        onOpenItem={openLibraryItem}
        onItemUpdated={handleItemUpdated}
        onDeleteItem={handleDeleteFromModal}
        onReanalyze={itemReanalyze.reanalyze}
        reanalyzeStates={itemReanalyze.entries}
        onJobsMutated={() => {
          jobs.refresh();
          library.refresh();
          collections.refresh();
          workspace.refreshCurrentSearch();
        }}
      />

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
        onDelete={jobs.deleteJob}
        onClear={jobs.clearJobs}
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
        embedding={embedding}
        bridge={bridge}
        whisper={whisper}
        updater={updater}
        agentBusy={workspace.agent.pending}
        onPickFiles={() => bridge.pickFiles()}
        initialSection={settingsSection ?? undefined}
        initialDataEngineFocus={settingsDataFocus ?? undefined}
        mock={isMock}
        onClose={() => {
          setSettingsOpen(false);
          setSettingsSection(null);
          setSettingsDataFocus(null);
        }}
        onRefresh={() => {
          parsing.refresh();
          embedding.refresh();
          pipeline.refresh();
          providerStorage.refresh();
          whisper.refresh();
          void updater.refresh();
        }}
        onLibraryMutated={() => {
          library.refresh();
          library.reloadSelected();
          collections.refresh();
          workspace.refreshCurrentSearch();
          jobs.refresh();
          notifyLibraryMutatedAcrossWindows();
        }}
        onOpenItem={(itemId) => {
          setSettingsOpen(false);
          setSettingsSection(null);
          setSettingsDataFocus(null);
          openLibraryItem(itemId);
        }}
      />

      <div className="app-progress-anchor">
        <EmbeddingProgressBadge
          embedding={embedding}
          onOpen={() => {
            setSettingsSection("data_engine");
            setSettingsDataFocus("embedding");
            setSettingsOpen(true);
          }}
        />
        <UpdateProgressBadge
          updater={updater}
          onOpen={() => {
            setSettingsSection("general");
            setSettingsDataFocus(null);
            setSettingsOpen(true);
          }}
        />
      </div>
    </div>

      <OnboardingGuide
        open={onboardingOpen}
        bridge={bridge}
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
        embedding={embedding}
        whisper={whisper}
        parsing={parsing}
        mock={isMock}
        onRefreshSetup={() => {
          providerStorage.refresh();
          embedding.refresh();
          whisper.refresh();
          parsing.refresh();
        }}
        onClose={closeOnboarding}
      />

      <CaptureToast
        toast={captureToast.toast}
        variant="floating"
        onDismiss={captureToast.dismissToast}
        onOpenItem={openLibraryItem}
      />

      {fileDrop.active ? (
        <div className="drop-overlay" role="status" aria-live="polite">
          <strong>{t("shell.dropOverlay.title")}</strong>
          <span>{t("shell.dropOverlay.hint")}</span>
        </div>
      ) : null}
    </>
  );
}
