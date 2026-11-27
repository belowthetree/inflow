import { useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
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

interface AppProps {
  bridge: DesktopBridge;
}

/** 主窗口：快速收入 + 文件拖放 + 信息库列表 + 搜索 + 条目详情。 */
export function App({ bridge }: AppProps) {
  const library = useLibrary(bridge);
  const [taskOpen, setTaskOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [picking, setPicking] = useState(false);
  const [pickerError, setPickerError] = useState<string | null>(null);
  const parsing = useParsingSettings(bridge, settingsOpen);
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
    const first = items[0];
    if (first) {
      library.selectItem(first.id);
      // File parsing runs in the background; read the detail once more after
      // the worker has had time to commit the canonical text.  The task-center
      // poll also refreshes on a succeeded transition.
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
      <header className="app-header">
        <div className="brand">
          <span className="brand-mark" aria-hidden="true">
            IW
          </span>
          <span className="brand-copy">
            <span className="brand-title">InfoWorld</span>
            <span className="brand-subtitle">本地优先的信息管家</span>
          </span>
        </div>
        <div className="header-meta">
          {!isMock ? (
            <button
              type="button"
              className="settings-launcher"
              aria-haspopup="dialog"
              aria-expanded={settingsOpen}
              title="配置 OCR 与语音转写引擎"
              onClick={() => setSettingsOpen(true)}
            >
              设置
            </button>
          ) : null}
          <button
            type="button"
            className="task-launcher"
            aria-haspopup="dialog"
            aria-expanded={taskOpen}
            title="查看后台解析任务"
            onClick={() => setTaskOpen(true)}
          >
            任务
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
          <span
            className={`mode-pill${isMock ? " mode-pill-dev" : ""}`}
            title={info.description}
          >
            {modeLabel}
          </span>
          <span className="bridge-name">{info.bridgeName}</span>
        </div>
      </header>

      <DevModeBanner info={info} />

      <main className="workspace">
        <section className="library-pane" aria-label="信息库">
          <div className="pane-heading">
            <div>
              <h1>信息库</h1>
              <p>先保存，再理解</p>
            </div>
            <span className="item-count" aria-live="polite">
              {countLabel}
            </span>
          </div>

          <CaptureComposer
            onCapture={library.captureText}
            savedHint={savedHint}
          />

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
            <p className="field-error file-drop-error" role="alert">
              {pickerError}
            </p>
          ) : null}
          {fileDrop.message ? (
            <p className="file-drop-status" role="status">
              {fileDrop.message}
            </p>
          ) : null}
          {fileDrop.error ? (
            <p className="field-error file-drop-error" role="alert">
              {fileDrop.error}
            </p>
          ) : null}

          <SearchField value={library.query} onChange={library.setQuery} />

          {library.listError && library.items.length > 0 ? (
            <ErrorNotice
              compact
              message={library.listError}
              onRetry={library.refresh}
            />
          ) : null}

          <ItemList
            items={library.items}
            selectedId={library.selectedId}
            listState={library.listState}
            loadedOnce={library.loadedOnce}
            listError={library.listError}
            query={library.query.trim()}
            onSelect={library.selectItem}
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
        onOpenItem={(itemId) => {
          library.selectItem(itemId);
          setTaskOpen(false);
        }}
      />

      <SettingsDialog
        open={settingsOpen}
        settings={parsing.settings}
        status={parsing.status}
        state={parsing.state}
        error={parsing.error}
        saving={parsing.saving}
        mock={isMock}
        onClose={() => setSettingsOpen(false)}
        onRefresh={parsing.refresh}
        onSave={parsing.save}
      />
    </div>
  );
}
