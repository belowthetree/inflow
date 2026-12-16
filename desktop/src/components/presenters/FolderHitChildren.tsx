import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import { describeError } from "../../bridge/DesktopBridge";
import type { FolderEntryPageDto, HybridSearchHit } from "../../bridge/types";
import { t as translate, useI18n } from "../../i18n";

/** 搜索结果卡下方最多展示的文件夹匹配子项数（与桥接 limit 一致）。 */
export const FOLDER_HIT_CHILDREN_LIMIT = 12;

/** 子项摘要的展示上限：超出后截断并追加省略号。 */
const EXCERPT_LIMIT = 120;

type ChildrenLoadState = "loading" | "ready" | "error";

/** 展开区的稳定 DOM id：文件夹卡片主按钮的 `aria-controls` 指向它。 */
export function folderChildrenRegionId(itemId: string): string {
  return `folder-hit-children-${itemId}`;
}

function truncateExcerpt(raw?: string | null): string | null {
  if (!raw) {
    return null;
  }
  const compact = raw.replace(/\s+/g, " ").trim();
  if (!compact) {
    return null;
  }
  return compact.length > EXCERPT_LIMIT
    ? `${compact.slice(0, EXCERPT_LIMIT)}…`
    : compact;
}

export interface FolderHitChildrenProps {
  bridge: DesktopBridge;
  hit: HybridSearchHit;
  /** 当前搜索词；空串时列出文件夹内按重要度排序的子项。 */
  query: string;
  /** 由结果流传入的展开区 id；省略时按 itemId 生成。 */
  regionId?: string;
  /** 子项加载结束（成功 / 空 / 错误）时回调一次；结果流据此把焦点移入首个可聚焦子项。 */
  onSettled?: (region: HTMLElement | null) => void;
}

/**
 * 文件夹搜索卡片下方向下展开的匹配子项区。
 *
 * - 用当前搜索词在**整份文件夹快照**里检索（不传 `parentPath`），最多 12 项；
 * - 只展示 `bridge.listFolderEntries` 返回的条目，不发明任何写入或打开行为；
 * - 子项行可聚焦（`tabIndex=-1`，不进 Tab 顺序），由结果流用 ↑/↓ 在子项间移动焦点；
 * - 请求序号 + 卸载失效双保险：切换查询、重试或卸载后，迟到响应不会写进新状态。
 */
export function FolderHitChildren({
  bridge,
  hit,
  query,
  regionId,
  onSettled,
}: FolderHitChildrenProps) {
  const { t, tPlural } = useI18n();
  const [state, setState] = useState<ChildrenLoadState>("loading");
  const [page, setPage] = useState<FolderEntryPageDto | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const requestRef = useRef(0);
  const regionRef = useRef<HTMLElement | null>(null);

  const search = query.trim();
  const itemId = hit.itemId;
  const resolvedRegionId = regionId ?? folderChildrenRegionId(itemId);

  useEffect(() => {
    const seq = ++requestRef.current;
    let disposed = false;
    setState("loading");
    setError(null);
    setPage(null);
    void bridge
      .listFolderEntries({
        itemId,
        search: search || undefined,
        limit: FOLDER_HIT_CHILDREN_LIMIT,
        sort: "importance",
      })
      .then((result) => {
        if (disposed || seq !== requestRef.current) {
          return;
        }
        setPage(result);
        setState("ready");
      })
      .catch((err: unknown) => {
        if (disposed || seq !== requestRef.current) {
          return;
        }
        setError(describeError(err, translate("presenter.folderChildren.loadError")));
        setState("error");
      });
    return () => {
      disposed = true;
      // 让在途请求与卸载后的任何迟到响应失效。
      requestRef.current += 1;
    };
  }, [bridge, itemId, search, reloadTick]);

  // 加载结束（成功 / 空 / 错误）后通知结果流：结果流据此决定是否把焦点移入首个可聚焦子项。
  useEffect(() => {
    if (state === "loading") {
      return;
    }
    onSettled?.(regionRef.current);
  }, [onSettled, state]);

  const retry = useCallback(() => {
    setReloadTick((tick) => tick + 1);
  }, []);

  const shown = page ? page.entries.slice(0, FOLDER_HIT_CHILDREN_LIMIT) : [];
  const truncated = page !== null && page.total > shown.length;

  return (
    <section
      ref={regionRef}
      id={resolvedRegionId}
      className="folder-hit-children"
      data-folder-children={itemId}
      aria-label={t("presenter.folderChildren.regionAria", { title: hit.title })}
    >
      <header className="folder-hit-children-head">
        <strong className="folder-hit-children-title">
          {search
            ? t("presenter.folderChildren.headingMatched", { query: search })
            : t("presenter.folderChildren.headingAll")}
        </strong>
        {state === "ready" && page ? (
          <span className="folder-hit-children-count" aria-live="polite">
            {truncated
              ? tPlural("presenter.folderChildren.countTruncated", page.total, {
                  shown: shown.length,
                })
              : tPlural("presenter.folderChildren.countTotal", shown.length)}
          </span>
        ) : null}
      </header>

      {state === "loading" ? (
        <p className="folder-hit-children-state" role="status">
          {t("presenter.folderChildren.loading")}
        </p>
      ) : null}

      {state === "error" ? (
        <div className="folder-hit-children-error" role="alert">
          <span>{error}</span>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={retry}
          >
            {t("presenter.action.retry")}
          </button>
        </div>
      ) : null}

      {state === "ready" && page ? (
        shown.length === 0 ? (
          <p className="folder-hit-children-state">
            {search
              ? t("presenter.folderChildren.emptyMatched", { query: search })
              : t("presenter.folderChildren.emptyAll")}
          </p>
        ) : (
          <ul className="folder-hit-children-list">
            {shown.map((entry) => {
              const excerpt = truncateExcerpt(entry.excerpt);
              const isDir = entry.entryKind === "dir";
              return (
                <li
                  key={entry.id}
                  className="folder-hit-child"
                  data-folder-child=""
                  tabIndex={-1}
                >
                  <span
                    className={`folder-hit-child-kind ${isDir ? "is-dir" : "is-file"}`}
                  >
                    {isDir ? t("type.folder") : t("type.file")}
                  </span>
                  <span className="folder-hit-child-name">{entry.name}</span>
                  <code
                    className="folder-hit-child-path"
                    title={entry.relativePath}
                  >
                    {entry.relativePath}
                  </code>
                  {excerpt ? (
                    <span className="folder-hit-child-excerpt">{excerpt}</span>
                  ) : null}
                </li>
              );
            })}
          </ul>
        )
      ) : null}

      {state === "ready" && truncated ? (
        <p className="folder-hit-children-more">
          {tPlural("presenter.folderChildren.moreHint", page?.total ?? 0, {
            shown: shown.length,
          })}
        </p>
      ) : null}
    </section>
  );
}
