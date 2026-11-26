import type { DesktopBridge } from "../bridge/DesktopBridge";
import { CaptureComposer } from "../components/CaptureComposer";
import { DevModeBanner } from "../components/DevModeBanner";
import { ErrorNotice } from "../components/ErrorNotice";
import { ItemDetail } from "../components/ItemDetail";
import { ItemList } from "../components/ItemList";
import { SearchField } from "../components/SearchField";
import { useFileDrop } from "../hooks/useFileDrop";
import { useLibrary } from "../hooks/useLibrary";

interface AppProps {
  bridge: DesktopBridge;
}

/** 主窗口：快速收入 + 文件拖放 + 信息库列表 + 搜索 + 条目详情。 */
export function App({ bridge }: AppProps) {
  const library = useLibrary(bridge);
  const fileDrop = useFileDrop(bridge, (items) => {
    library.refresh();
    const first = items[0];
    if (first) {
      library.selectItem(first.id);
      // File parsing runs in the background; read the detail once more after
      // the worker has had time to commit the canonical text.
      window.setTimeout(() => {
        library.refresh();
        library.reloadSelected();
      }, 2500);
    }
  });
  const { info } = bridge;
  const isMock = info.runtime === "mock";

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
            <p className="file-drop-hint">
              也可将 PDF、Word、Excel、PPT 或 HTML 文件拖入窗口收入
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
    </div>
  );
}
