import { useMemo, useState } from "react";
import type { DesktopBridgeInfo, SearchHistoryEntry } from "../../bridge/types";
import type { SearchHistoryController } from "../../hooks/useSearchHistory";
import { displayCategory, useI18n } from "../../i18n";
import type { I18nHookValue } from "../../i18n";
import { formatSessionTime } from "../../lib/agentText";
import { sidebarToggleShortcutLabel } from "../../lib/platform";
import { BrandMark } from "../BrandMark";

export interface SearchHistoryDrawerProps {
  open: boolean;
  onToggleOpen: () => void;
  history: SearchHistoryController;
  activeHistoryId: string | null;
  onSelectEntry: (entry: SearchHistoryEntry) => void;
  onNewSearch: () => void;
  // 底部常驻操作区
  taskOpen: boolean;
  runningTaskCount: number;
  onOpenTasks: () => void;
  settingsOpen: boolean;
  onOpenSettings: () => void;
  guideOpen?: boolean;
  onOpenGuide?: () => void;
  updateAvailableVersion?: string | null;
  updateIsPrerelease?: boolean;
  onOpenUpdate?: () => void;
  info: DesktopBridgeInfo;
  modeLabel: string;
}

interface HistoryGroup {
  key: string;
  label: string;
  entries: SearchHistoryEntry[];
}

function groupHistoryEntries(
  entries: SearchHistoryEntry[],
  t: I18nHookValue["t"],
): HistoryGroup[] {
  const pinned: SearchHistoryEntry[] = [];
  const today: SearchHistoryEntry[] = [];
  const yesterday: SearchHistoryEntry[] = [];
  const week: SearchHistoryEntry[] = [];
  const earlier: SearchHistoryEntry[] = [];

  const now = new Date();
  const startOfToday = new Date(
    now.getFullYear(),
    now.getMonth(),
    now.getDate(),
  ).getTime();
  const oneDayMs = 24 * 60 * 60 * 1000;
  const startOfYesterday = startOfToday - oneDayMs;
  const startOfWeek = startOfToday - 6 * oneDayMs;

  for (const entry of entries) {
    if (entry.pinned) {
      pinned.push(entry);
      continue;
    }
    const ts = new Date(entry.updatedAt).getTime();
    if (Number.isNaN(ts) || ts >= startOfToday) {
      today.push(entry);
    } else if (ts >= startOfYesterday) {
      yesterday.push(entry);
    } else if (ts >= startOfWeek) {
      week.push(entry);
    } else {
      earlier.push(entry);
    }
  }

  return [
    { key: "pinned", label: t("history.group.pinned"), entries: pinned },
    { key: "today", label: t("history.group.today"), entries: today },
    { key: "yesterday", label: t("history.group.yesterday"), entries: yesterday },
    { key: "week", label: t("history.group.week"), entries: week },
    { key: "earlier", label: t("history.group.earlier"), entries: earlier },
  ].filter((group) => group.entries.length > 0);
}

/**
 * 左侧抽屉侧栏：展示统一搜索历史（Agent 推荐 + 即时检索点击），
 * 底部常驻竖向排列的任务中心、设置、使用说明横条按钮与运行模式状态
 * （深浅色切换按钮位于主工作区右上角）。
 */
export function SearchHistoryDrawer({
  open,
  onToggleOpen,
  history,
  activeHistoryId,
  onSelectEntry,
  onNewSearch,
  taskOpen,
  runningTaskCount,
  onOpenTasks,
  settingsOpen,
  onOpenSettings,
  guideOpen = false,
  onOpenGuide,
  updateAvailableVersion = null,
  updateIsPrerelease = false,
  onOpenUpdate,
  info,
  modeLabel,
}: SearchHistoryDrawerProps) {
  const { t, tPlural, locale } = useI18n();
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [clearModalOpen, setClearModalOpen] = useState(false);
  const [clearIncludePinned, setClearIncludePinned] = useState(false);

  const groups = useMemo(
    () => groupHistoryEntries(history.entries, t),
    [history.entries, locale, t],
  );
  const isMock = info.runtime === "mock";

  const handleConfirmClear = async () => {
    const ok = await history.clearAll(clearIncludePinned);
    if (ok) {
      setClearModalOpen(false);
      setClearIncludePinned(false);
    }
  };

  return (
    <>
      <aside
        className={`history-drawer${open ? " is-open" : " is-collapsed"}`}
        aria-label={t("history.drawerLabel")}
      >
        <div className="history-drawer-top">
          <div className="history-brand-row">
            <button
              type="button"
              className="brand brand-home-btn"
              onClick={onNewSearch}
              title={t("history.brand.homeTitle")}
            >
              <span className="brand-mark" aria-hidden="true">
                <BrandMark size={34} />
              </span>
              {open ? (
                <span className="brand-copy">
                  <span className="brand-title">{t("brand.name")}</span>
                  <span className="brand-subtitle">
                    {t("history.brand.subtitle")}
                  </span>
                </span>
              ) : null}
            </button>

            <button
              type="button"
              className="drawer-icon-btn"
              aria-label={
                open
                  ? t("history.toggle.collapseLabel")
                  : t("history.toggle.expandLabel")
              }
              aria-expanded={open}
              title={
                open
                  ? t("history.toggle.collapseTitle", {
                      shortcut: sidebarToggleShortcutLabel(),
                    })
                  : t("history.toggle.expandTitle", {
                      shortcut: sidebarToggleShortcutLabel(),
                    })
              }
              onClick={onToggleOpen}
            >
              <svg
                viewBox="0 0 24 24"
                width="17"
                height="17"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.7"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <rect x="3" y="4" width="18" height="16" rx="2.5" />
                <path d="M9 4v16" />
              </svg>
            </button>
          </div>

          {open && updateAvailableVersion && onOpenUpdate ? (
            <button
              type="button"
              className="sidebar-update-pill"
              data-testid="sidebar-update-pill"
              onClick={onOpenUpdate}
            >
              <span>
                {updateIsPrerelease
                  ? t("history.update.availablePrerelease", {
                      version: updateAvailableVersion,
                    })
                  : t("history.update.available", {
                      version: updateAvailableVersion,
                    })}
              </span>
              <span>{t("shell.view")}</span>
            </button>
          ) : null}

          {open ? (
            <div className="history-controls">
              <button
                type="button"
                className="new-search-button"
                onClick={onNewSearch}
              >
                <span aria-hidden="true">＋</span>
                <span>{t("history.newSearch")}</span>
              </button>

              <div className="history-filter-wrap">
                <label className="sr-only" htmlFor="history-filter-input">
                  {t("history.filter.label")}
                </label>
                <input
                  id="history-filter-input"
                  type="search"
                  className="history-filter-input"
                  placeholder={t("history.filter.placeholder")}
                  value={history.filter}
                  onChange={(event) => history.setFilter(event.target.value)}
                />
                {history.entries.length > 0 ? (
                  <button
                    type="button"
                    className="history-clear-trigger"
                    title={t("history.clear.title")}
                    onClick={() => setClearModalOpen(true)}
                  >
                    {t("history.clear.button")}
                  </button>
                ) : null}
              </div>
            </div>
          ) : (
            <button
              type="button"
              className="rail-icon-action"
              aria-label={t("history.newSearch")}
              title={t("history.newSearch")}
              onClick={onNewSearch}
            >
              ＋
            </button>
          )}
        </div>

        {open ? (
          <div className="history-list-scroll" aria-label={t("history.listLabel")}>
            {history.error ? (
              <div className="history-error" role="alert">
                <span>{history.error}</span>
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => void history.refresh()}
                >
                  {t("shell.retry")}
                </button>
              </div>
            ) : null}

            {history.loading && history.entries.length === 0 ? (
              <p className="history-empty-note" role="status">
                {t("history.loading")}
              </p>
            ) : null}

            {!history.loading && history.entries.length === 0 ? (
              <div className="history-empty-state">
                <strong>
                  {history.filter.trim()
                    ? t("history.empty.noMatchTitle")
                    : t("history.empty.title")}
                </strong>
                <p>
                  {history.filter.trim()
                    ? t("history.empty.noMatchHint")
                    : t("history.empty.hint")}
                </p>
              </div>
            ) : null}

            {groups.map((group) => (
              <section
                className="history-group"
                key={group.key}
                aria-label={group.label}
              >
                <h2 className="history-group-title">{group.label}</h2>
                <ul className="history-group-list">
                  {group.entries.map((entry) => {
                    const isActive = activeHistoryId === entry.id;
                    const isBusy = history.busyId === entry.id;
                    const isConfirming = confirmDeleteId === entry.id;
                    return (
                      <li
                        key={entry.id}
                        className={`history-item${isActive ? " is-active" : ""}`}
                      >
                        <button
                          type="button"
                          className="history-item-main"
                          onClick={() => onSelectEntry(entry)}
                          title={entry.query}
                        >
                          <span className="history-item-top">
                            <span
                              className={`history-kind-badge is-${entry.kind}`}
                            >
                              {entry.kind === "agent"
                                ? t("history.kind.agent")
                                : t("history.kind.local")}
                            </span>
                            <span className="history-item-time">
                              {formatSessionTime(entry.updatedAt)}
                            </span>
                          </span>
                          <span className="history-item-query">
                            {entry.query}
                          </span>
                          <span className="history-item-meta">
                            {entry.resultCount > 0
                              ? tPlural("history.meta.related", entry.resultCount)
                              : t("history.meta.quickSearch")}
                            {entry.filters.category
                              ? ` · ${displayCategory(entry.filters.category, locale)}`
                              : ""}
                          </span>
                        </button>

                        <div className="history-item-actions">
                          {isConfirming ? (
                            <>
                              <button
                                type="button"
                                className="history-mini-btn is-danger"
                                disabled={isBusy}
                                aria-label={t("history.item.confirmDeleteLabel", {
                                  query: entry.query,
                                })}
                                onClick={async () => {
                                  const ok = await history.remove(entry.id);
                                  if (ok) {
                                    setConfirmDeleteId(null);
                                  }
                                }}
                              >
                                {t("shell.confirm")}
                              </button>
                              <button
                                type="button"
                                className="history-mini-btn"
                                disabled={isBusy}
                                onClick={() => setConfirmDeleteId(null)}
                              >
                                {t("shell.cancel")}
                              </button>
                            </>
                          ) : (
                            <>
                              <button
                                type="button"
                                className={`history-mini-btn${entry.pinned ? " is-pinned" : ""}`}
                                disabled={isBusy}
                                aria-label={
                                  entry.pinned
                                    ? t("history.item.unpinLabel", {
                                        query: entry.query,
                                      })
                                    : t("history.item.pinLabel", {
                                        query: entry.query,
                                      })
                                }
                                title={
                                  entry.pinned
                                    ? t("history.item.unpin")
                                    : t("history.item.pin")
                                }
                                onClick={() => void history.togglePin(entry)}
                              >
                                {entry.pinned ? "★" : "☆"}
                              </button>
                              <button
                                type="button"
                                className="history-mini-btn"
                                disabled={isBusy}
                                aria-label={t("history.item.deleteLabel", {
                                  query: entry.query,
                                })}
                                title={t("history.item.delete")}
                                onClick={() => setConfirmDeleteId(entry.id)}
                              >
                                ×
                              </button>
                            </>
                          )}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              </section>
            ))}
          </div>
        ) : (
          <div className="history-rail-spacer" />
        )}

        <div className="sidebar-footer history-drawer-footer">
          <button
            type="button"
            className="sidebar-action"
            aria-label={t("shell.nav.tasks")}
            aria-haspopup="dialog"
            aria-expanded={taskOpen}
            title={t("shell.nav.tasksTitle")}
            onClick={onOpenTasks}
          >
            <svg
              className="nav-icon"
              viewBox="0 0 24 24"
              width="18"
              height="18"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.75"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M9 6h10M9 12h10M9 18h10" />
              <path d="m4 6 1 1 2-2M4 12l1 1 2-2M4 18l1 1 2-2" />
            </svg>
            {open ? (
              <span className="sidebar-action-label">{t("shell.nav.tasks")}</span>
            ) : null}
            {runningTaskCount > 0 ? (
              <span
                className="task-badge"
                aria-label={tPlural("shell.nav.runningTasks", runningTaskCount)}
              >
                {runningTaskCount}
              </span>
            ) : null}
          </button>

          <button
            type="button"
            className={`sidebar-action${!open && updateAvailableVersion ? " sidebar-action-has-dot" : ""}`}
            aria-label={t("shell.nav.settings")}
            aria-haspopup="dialog"
            aria-expanded={settingsOpen}
            title={
              updateAvailableVersion
                ? t("shell.nav.settingsUpdateTitle", {
                    version: updateAvailableVersion,
                  })
                : t("shell.nav.settingsTitle")
            }
            onClick={onOpenSettings}
          >
            <svg
              className="nav-icon"
              viewBox="0 0 24 24"
              width="18"
              height="18"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.75"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" />
              <circle cx="12" cy="12" r="3" />
            </svg>
            {open ? (
              <span className="sidebar-action-label">
                {t("shell.nav.settings")}
              </span>
            ) : null}
            {!open && updateAvailableVersion ? (
              <span
                className="sidebar-update-dot"
                aria-hidden="true"
                data-testid="sidebar-update-dot"
              />
            ) : null}
          </button>

          {onOpenGuide ? (
            <button
              type="button"
              className="sidebar-action"
              aria-label={t("shell.nav.guide")}
              aria-haspopup="dialog"
              aria-expanded={guideOpen}
              title={t("shell.nav.guideTitle")}
              onClick={onOpenGuide}
            >
              <svg
                className="nav-icon"
                viewBox="0 0 24 24"
                width="18"
                height="18"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.75"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="12" cy="12" r="9" />
                <path d="M9.4 9.2a2.7 2.7 0 0 1 5.2.9c0 1.8-2.6 2.2-2.6 3.7" />
                <circle cx="12" cy="17.1" r="0.6" fill="currentColor" />
              </svg>
              {open ? (
                <span className="sidebar-action-label">
                  {t("shell.nav.guide")}
                </span>
              ) : null}
            </button>
          ) : null}

          {open && updateAvailableVersion && onOpenUpdate ? (
            <button
              type="button"
              className="sidebar-update-pill"
              data-testid="sidebar-update-pill"
              onClick={onOpenUpdate}
            >
              <span>
                {updateIsPrerelease
                  ? t("history.update.availablePrerelease", {
                      version: updateAvailableVersion,
                    })
                  : t("history.update.available", {
                      version: updateAvailableVersion,
                    })}
              </span>
              <span>{t("shell.view")}</span>
            </button>
          ) : null}

          {open ? (
            <div
              className={`runtime-status${isMock ? " runtime-status-mock" : ""}`}
              title={`${info.bridgeName} · ${info.description}`}
            >
              <span className="runtime-dot" aria-hidden="true" />
              <span className="runtime-copy">
                <strong>{modeLabel}</strong>
                <small>
                  {isMock ? t("shell.runtime.mockSubtitle") : info.bridgeName}
                </small>
              </span>
            </div>
          ) : null}
        </div>
      </aside>

      {clearModalOpen ? (
        <div
          className="modal-backdrop"
          role="presentation"
          onClick={() => setClearModalOpen(false)}
        >
          <div
            className="history-clear-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="clear-history-title"
            onClick={(event) => event.stopPropagation()}
          >
            <h3 id="clear-history-title">{t("history.clearDialog.title")}</h3>
            <p>{t("history.clearDialog.body")}</p>
            <label className="history-clear-checkbox">
              <input
                type="checkbox"
                checked={clearIncludePinned}
                onChange={(event) =>
                  setClearIncludePinned(event.target.checked)
                }
              />
              <span>{t("history.clearDialog.includePinned")}</span>
            </label>
            <div className="history-clear-actions">
              <button
                type="button"
                className="ghost-button"
                disabled={history.clearing}
                onClick={() => setClearModalOpen(false)}
              >
                {t("shell.cancel")}
              </button>
              <button
                type="button"
                className="danger-button"
                disabled={history.clearing}
                onClick={() => void handleConfirmClear()}
              >
                {history.clearing
                  ? t("history.clearDialog.clearing")
                  : t("history.clearDialog.confirm")}
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </>
  );
}
