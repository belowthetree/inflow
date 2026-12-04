import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  MemoryClearBehaviorHistoryResult,
  MemoryEntrySummary,
  MemorySettingsInput,
  MemorySettingsView,
} from "../../bridge/types";
import { useRequestGuard } from "../../hooks/useAsyncResource";
import type { AsyncState } from "../../hooks/useAsyncResource";
import { formatShortDate } from "../../lib/format";
import {
  isMemoryRevisionConflict,
  memoryEntryTitle,
  memoryErrorMessage,
  memoryEvidenceLabel,
  memoryKindLabel,
  memoryStatusLabel,
} from "../../lib/memoryText";
import { ErrorNotice } from "../ErrorNotice";

/** 条目列表每页条数，与核心 `memory_find` 的缺省值一致。 */
const MEMORY_ENTRY_PAGE_SIZE = 20;

/** 一次性确认令牌绑定的操作名；清除行为历史只接受这一个。 */
const CLEAR_HISTORY_OPERATION = "memory_clear_behavior_history";

/** 三个开关的草稿；字段与 generated `MemorySettingsInput` 同名。 */
type MemoryDraft = Required<MemorySettingsInput>;

interface MemorySettingsSectionProps {
  /** 非活动分区只保留组件状态，不渲染 DOM，也不发任何桥接请求。 */
  active: boolean;
  bridge: DesktopBridge;
}

function draftFrom(view: MemorySettingsView): MemoryDraft {
  return {
    demandCollectionEnabled: view.demandCollectionEnabled,
    storeQueryText: view.storeQueryText,
    sessionPreferenceCandidates: view.sessionPreferenceCandidates,
  };
}

/** 只提交与已保存视图不同的字段；三个都没改时返回空对象。 */
function changedPatch(
  draft: MemoryDraft,
  view: MemorySettingsView,
): MemorySettingsInput {
  const patch: MemorySettingsInput = {};
  if (draft.demandCollectionEnabled !== view.demandCollectionEnabled) {
    patch.demandCollectionEnabled = draft.demandCollectionEnabled;
  }
  if (draft.storeQueryText !== view.storeQueryText) {
    patch.storeQueryText = draft.storeQueryText;
  }
  if (draft.sessionPreferenceCandidates !== view.sessionPreferenceCandidates) {
    patch.sessionPreferenceCandidates = draft.sessionPreferenceCandidates;
  }
  return patch;
}

/**
 * 设置页「记忆」分区：三个采集开关、清除行为历史与条目查看 / 反馈。
 *
 * 安全边界（勿改）：
 * - 一次性确认令牌只存在于 `confirmationTokenRef`，不写 URL / `localStorage` /
 *   console / DOM 属性，也不拼进任何错误文案；切走分区或卸载即清空。
 * - 条目列表只渲染 `MemoryEntrySummary` 的展示字段，正文只在点击条目后由
 *   `memoryRead` 返回，并停留在组件 state。
 * - 所有写入都带 `expectedRevision`（反馈）或一次性令牌（清除），失败如实展示。
 */
export function MemorySettingsSection({
  active,
  bridge,
}: MemorySettingsSectionProps) {
  const [view, setView] = useState<MemorySettingsView | null>(null);
  const [draft, setDraft] = useState<MemoryDraft | null>(null);
  const [settingsState, setSettingsState] = useState<AsyncState>("idle");
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saveNotice, setSaveNotice] = useState<string | null>(null);

  const [entries, setEntries] = useState<MemoryEntrySummary[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [entriesState, setEntriesState] = useState<AsyncState>("idle");
  const [entriesError, setEntriesError] = useState<string | null>(null);
  const [loadingMore, setLoadingMore] = useState(false);

  const [selected, setSelected] = useState<MemoryEntrySummary | null>(null);
  const [content, setContent] = useState("");
  const [detailCurrent, setDetailCurrent] = useState(true);
  const [nextOffset, setNextOffset] = useState<number | null>(null);
  const [detailState, setDetailState] = useState<AsyncState>("idle");
  const [detailError, setDetailError] = useState<string | null>(null);
  const [loadingMoreContent, setLoadingMoreContent] = useState(false);
  const [feedbackBusy, setFeedbackBusy] = useState<string | null>(null);
  const [feedbackError, setFeedbackError] = useState<string | null>(null);
  const [feedbackNotice, setFeedbackNotice] = useState<string | null>(null);

  const [confirmingClear, setConfirmingClear] = useState(false);
  const [requestingConfirmation, setRequestingConfirmation] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [clearError, setClearError] = useState<string | null>(null);
  const [clearResult, setClearResult] =
    useState<MemoryClearBehaviorHistoryResult | null>(null);

  // 一次性令牌只在内存：ref 不参与渲染，组件卸载或切走分区即丢弃。
  const confirmationTokenRef = useRef<string | null>(null);
  const settingsGuard = useRequestGuard();
  const entriesGuard = useRequestGuard();
  const detailGuard = useRequestGuard();

  const loadSettings = useCallback(async () => {
    const requestId = settingsGuard.next();
    setSettingsState("loading");
    setSettingsError(null);
    try {
      const next = await bridge.getMemorySettings();
      if (!settingsGuard.isCurrent(requestId)) {
        return;
      }
      setView(next);
      setDraft(draftFrom(next));
      setSettingsState("ready");
    } catch (error) {
      if (!settingsGuard.isCurrent(requestId)) {
        return;
      }
      setSettingsState("error");
      setSettingsError(memoryErrorMessage(error, "无法读取记忆设置。"));
    }
  }, [bridge, settingsGuard]);

  const loadEntries = useCallback(async () => {
    const requestId = entriesGuard.next();
    setEntriesState("loading");
    setEntriesError(null);
    // 重新读取第一页时放弃旧列表与旧详情：列表里的 ref 已可能过期。
    setSelected(null);
    setContent("");
    setNextOffset(null);
    setDetailState("idle");
    setDetailError(null);
    setFeedbackError(null);
    setFeedbackNotice(null);
    detailGuard.invalidate();
    try {
      const page = await bridge.memoryFind({ limit: MEMORY_ENTRY_PAGE_SIZE });
      if (!entriesGuard.isCurrent(requestId)) {
        return;
      }
      setEntries(page.entries);
      setCursor(page.cursor);
      setEntriesState("ready");
    } catch (error) {
      if (!entriesGuard.isCurrent(requestId)) {
        return;
      }
      setEntriesState("error");
      setEntriesError(memoryErrorMessage(error, "无法读取记忆条目。"));
    }
  }, [bridge, detailGuard, entriesGuard]);

  useEffect(() => {
    if (!active) {
      return;
    }
    void loadSettings();
    void loadEntries();
  }, [active, loadEntries, loadSettings]);

  // 切走分区（关闭设置对话框）时丢掉一次性令牌与确认步骤。
  useEffect(() => {
    if (active) {
      return;
    }
    confirmationTokenRef.current = null;
    setConfirmingClear(false);
  }, [active]);

  useEffect(() => {
    return () => {
      // 卸载：令牌随组件内存一起丢弃，并作废在途读取。
      confirmationTokenRef.current = null;
      settingsGuard.invalidate();
      entriesGuard.invalidate();
      detailGuard.invalidate();
    };
  }, [detailGuard, entriesGuard, settingsGuard]);

  const readDetail = useCallback(
    async (entry: MemoryEntrySummary) => {
      setSelected(entry);
      setContent("");
      setNextOffset(null);
      setDetailError(null);
      setDetailState("loading");
      const requestId = detailGuard.next();
      try {
        const detail = await bridge.memoryRead(entry.ref);
        if (!detailGuard.isCurrent(requestId)) {
          return;
        }
        setSelected(detail.entry);
        setContent(detail.content);
        setDetailCurrent(detail.current);
        setNextOffset(detail.nextOffset);
        setDetailState("ready");
      } catch (error) {
        if (!detailGuard.isCurrent(requestId)) {
          return;
        }
        setDetailState("error");
        setDetailError(memoryErrorMessage(error, "无法读取记忆正文。"));
      }
    },
    [bridge, detailGuard],
  );

  const handleSave = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!view || !draft || saving) {
      return;
    }
    const patch = changedPatch(draft, view);
    if (Object.keys(patch).length === 0) {
      return;
    }
    setSaving(true);
    setSaveError(null);
    setSaveNotice(null);
    try {
      const next = await bridge.updateMemorySettings(patch);
      setView(next);
      setDraft(draftFrom(next));
      setSaveNotice(`记忆设置已保存（版本 ${next.settingsRevision}）。`);
    } catch (error) {
      setSaveError(memoryErrorMessage(error, "无法保存记忆设置。"));
    } finally {
      setSaving(false);
    }
  };

  const requestClear = async () => {
    if (requestingConfirmation || clearing) {
      return;
    }
    setClearError(null);
    setClearResult(null);
    setRequestingConfirmation(true);
    try {
      const issued = await bridge.memoryRequestConfirmation({
        operation: CLEAR_HISTORY_OPERATION,
      });
      // 令牌只进 ref：不渲染、不写 URL / localStorage / console。
      confirmationTokenRef.current = issued.token;
      setConfirmingClear(true);
    } catch (error) {
      setClearError(memoryErrorMessage(error, "无法申请清除确认。"));
    } finally {
      setRequestingConfirmation(false);
    }
  };

  const cancelClear = () => {
    confirmationTokenRef.current = null;
    setConfirmingClear(false);
  };

  const confirmClear = async () => {
    const confirmationToken = confirmationTokenRef.current;
    if (!confirmationToken) {
      setConfirmingClear(false);
      setClearError("确认已过期，请重新发起");
      return;
    }
    setClearing(true);
    setClearError(null);
    try {
      const result = await bridge.memoryClearBehaviorHistory({
        confirmationToken,
      });
      setClearResult(result);
      setConfirmingClear(false);
      await loadEntries();
    } catch (error) {
      setClearError(memoryErrorMessage(error, "无法清除行为历史。"));
      // 令牌是一次性的：失败后不再复用，用户需要重新发起。
      setConfirmingClear(false);
    } finally {
      confirmationTokenRef.current = null;
      setClearing(false);
    }
  };

  const loadMoreEntries = async () => {
    if (loadingMore || cursor === null) {
      return;
    }
    const requestId = entriesGuard.next();
    setLoadingMore(true);
    setEntriesError(null);
    try {
      const page = await bridge.memoryFind({
        limit: MEMORY_ENTRY_PAGE_SIZE,
        cursor,
      });
      if (!entriesGuard.isCurrent(requestId)) {
        return;
      }
      setEntries((current) => [...current, ...page.entries]);
      setCursor(page.cursor);
      setEntriesState("ready");
    } catch (error) {
      if (!entriesGuard.isCurrent(requestId)) {
        return;
      }
      setEntriesError(memoryErrorMessage(error, "无法加载更多记忆条目。"));
    } finally {
      setLoadingMore(false);
    }
  };

  const loadMoreContent = async () => {
    if (!selected || nextOffset === null || loadingMoreContent) {
      return;
    }
    const requestId = detailGuard.next();
    setLoadingMoreContent(true);
    setDetailError(null);
    try {
      const detail = await bridge.memoryRead(selected.ref, nextOffset);
      if (!detailGuard.isCurrent(requestId)) {
        return;
      }
      setSelected(detail.entry);
      setDetailCurrent(detail.current);
      // 追加而不是覆盖：长正文分页读取时不能丢已读内容。
      setContent((current) => current + detail.content);
      setNextOffset(detail.nextOffset);
    } catch (error) {
      if (!detailGuard.isCurrent(requestId)) {
        return;
      }
      setDetailError(memoryErrorMessage(error, "无法加载更多正文。"));
    } finally {
      setLoadingMoreContent(false);
    }
  };

  const submitFeedback = async (action: string) => {
    if (!selected || feedbackBusy) {
      return;
    }
    setFeedbackBusy(action);
    setFeedbackError(null);
    setFeedbackNotice(null);
    try {
      const updated = await bridge.memoryFeedback({
        entryId: selected.entryId,
        action,
        expectedRevision: selected.revision,
      });
      // 用返回的摘要替换列表里的那一条，不重读整页。
      setEntries((current) =>
        current.map((entry) =>
          entry.entryId === updated.entryId ? updated : entry,
        ),
      );
      setSelected(updated);
      setFeedbackNotice("已更新条目反馈。");
    } catch (error) {
      setFeedbackError(memoryErrorMessage(error, "无法提交条目反馈。"));
      if (isMemoryRevisionConflict(error)) {
        // 列表里的 revision 已过期：自动按当前引用重读该条。
        void readDetail(selected);
      }
    } finally {
      setFeedbackBusy(null);
    }
  };

  if (!active) {
    return null;
  }

  const patch = view && draft ? changedPatch(draft, view) : {};
  const dirty = Object.keys(patch).length > 0;

  return (
    <div
      id="settings-panel-memory"
      role="tabpanel"
      aria-labelledby="settings-tab-memory"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>记忆</h3>
          <p>
            控制行为采集与记忆条目。行为事件、条目与正文都只保存在本地核心；
            查询文本默认只保存规范化哈希。
          </p>
        </div>
        {view?.defaults === true ? (
          <span
            className="availability-badge is-available"
            data-testid="memory-settings-defaults-badge"
          >
            默认设置
          </span>
        ) : null}
      </div>

      <form className="memory-settings" onSubmit={handleSave}>
        {settingsState === "loading" ? (
          <p className="settings-loading" role="status">
            正在读取记忆设置…
          </p>
        ) : null}
        {settingsError ? (
          <ErrorNotice
            compact
            message={settingsError}
            onRetry={() => void loadSettings()}
          />
        ) : null}

        {view && draft ? (
          <>
            <div className="memory-toggles">
              <label className="memory-toggle" htmlFor="memory-demand-collection">
                <input
                  id="memory-demand-collection"
                  data-testid="memory-demand-collection"
                  type="checkbox"
                  checked={draft.demandCollectionEnabled}
                  disabled={saving}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      demandCollectionEnabled: event.target.checked,
                    })
                  }
                />
                <span>
                  <strong>行为采集</strong>
                  <small>记录检索、提问与打开条目的行为，用于推断需求。</small>
                </span>
              </label>

              <label className="memory-toggle" htmlFor="memory-store-query-text">
                <input
                  id="memory-store-query-text"
                  data-testid="memory-store-query-text"
                  type="checkbox"
                  checked={draft.storeQueryText}
                  disabled={saving}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      storeQueryText: event.target.checked,
                    })
                  }
                />
                <span>
                  <strong>保存查询文本</strong>
                  <small>默认关闭；关闭时只保存规范化哈希，不保留原文。</small>
                </span>
              </label>

              <label
                className="memory-toggle"
                htmlFor="memory-session-preferences"
              >
                <input
                  id="memory-session-preferences"
                  data-testid="memory-session-preferences"
                  type="checkbox"
                  checked={draft.sessionPreferenceCandidates}
                  disabled={saving}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      sessionPreferenceCandidates: event.target.checked,
                    })
                  }
                />
                <span>
                  <strong>会话后候选偏好</strong>
                  <small>会话结束后生成候选偏好，等待你确认后才生效。</small>
                </span>
              </label>
            </div>

            {saveError ? <ErrorNotice compact message={saveError} /> : null}
            {saveNotice ? (
              <p
                className="settings-saved"
                role="status"
                data-testid="memory-settings-saved"
              >
                {saveNotice}
              </p>
            ) : null}

            <div className="memory-settings-footer">
              <span
                className="settings-hint"
                data-testid="memory-settings-revision"
              >
                设置版本 {view.settingsRevision}
                {view.defaults ? " · 尚未保存过" : ""}
              </span>
              <button
                type="submit"
                className="primary-button primary-button-small"
                data-testid="memory-settings-save"
                disabled={!dirty || saving}
              >
                {saving ? "保存中…" : "保存记忆设置"}
              </button>
            </div>
          </>
        ) : null}
      </form>

      <div className="memory-block">
        <h4>清除行为历史</h4>
        <p className="settings-hint">
          删除采集到的行为事件与据此生成的派生需求，你手写的记忆条目会保留。
          操作不可撤销。
        </p>
        {!confirmingClear ? (
          <button
            type="button"
            className="text-button"
            data-testid="memory-clear-history"
            disabled={requestingConfirmation || clearing}
            onClick={() => void requestClear()}
          >
            {requestingConfirmation ? "正在申请确认…" : "清除行为历史"}
          </button>
        ) : (
          <div
            className="memory-clear-confirm"
            role="group"
            aria-label="确认清除行为历史"
          >
            <p>确认清除采集到的行为历史？派生需求会被删除，用户条目保留。</p>
            <div className="memory-clear-actions">
              <button
                type="button"
                className="primary-button primary-button-small"
                data-testid="memory-clear-history-confirm"
                disabled={clearing}
                onClick={() => void confirmClear()}
              >
                {clearing ? "正在清除…" : "确认清除"}
              </button>
              <button
                type="button"
                className="text-button"
                disabled={clearing}
                onClick={cancelClear}
              >
                取消
              </button>
            </div>
          </div>
        )}
        {clearError ? <ErrorNotice compact message={clearError} /> : null}
        {clearResult ? (
          <p
            className="settings-saved"
            role="status"
            data-testid="memory-clear-result"
          >
            已清除 {clearResult.clearedEvents} 条行为事件与{" "}
            {clearResult.clearedDerivedDemands} 条派生需求，保留了{" "}
            {clearResult.keptEntries} 条用户条目。
          </p>
        ) : null}
      </div>

      <div className="memory-block">
        <div className="memory-block-heading">
          <div>
            <h4>记忆条目</h4>
            <p className="settings-hint">
              列表只显示条目元数据；正文在你点开条目后才从核心读取。
            </p>
          </div>
          <button
            type="button"
            className="text-button"
            disabled={entriesState === "loading"}
            onClick={() => void loadEntries()}
          >
            重新读取条目
          </button>
        </div>

        {entriesState === "loading" ? (
          <p className="settings-loading" role="status">
            正在读取记忆条目…
          </p>
        ) : null}
        {entriesError ? (
          <ErrorNotice
            compact
            message={entriesError}
            onRetry={() => void loadEntries()}
          />
        ) : null}
        {entriesState === "ready" && entries.length === 0 ? (
          <p className="settings-hint">还没有记忆条目。</p>
        ) : null}

        {entries.length > 0 ? (
          <ul className="memory-entry-list" data-testid="memory-entry-list">
            {entries.map((entry) => (
              <li
                key={entry.entryId}
                className={`memory-entry${
                  selected?.entryId === entry.entryId ? " is-selected" : ""
                }`}
                data-testid="memory-entry"
              >
                <button
                  type="button"
                  className="memory-entry-button"
                  aria-pressed={selected?.entryId === entry.entryId}
                  onClick={() => void readDetail(entry)}
                >
                  <strong>{memoryEntryTitle(entry)}</strong>
                  <span className="memory-entry-badges">
                    <span className="memory-badge">
                      {memoryKindLabel(entry.kind)}
                    </span>
                    <span className="memory-badge">
                      {memoryStatusLabel(entry.status)}
                    </span>
                    {entry.pinned ? (
                      <span className="memory-badge">已固定</span>
                    ) : null}
                    <span className="memory-badge">
                      {entry.userConfirmed ? "已确认" : "未确认"}
                    </span>
                    <span className="memory-badge">
                      {memoryEvidenceLabel(entry.evidenceState)}
                    </span>
                  </span>
                  <small>{formatShortDate(entry.updatedAt)}</small>
                </button>
              </li>
            ))}
          </ul>
        ) : null}

        {cursor !== null ? (
          <button
            type="button"
            className="ghost-button"
            data-testid="memory-load-more"
            disabled={loadingMore}
            onClick={() => void loadMoreEntries()}
          >
            {loadingMore ? "正在加载…" : "加载更多条目"}
          </button>
        ) : null}
      </div>

      {selected ? (
        <div className="memory-block memory-detail" aria-label="记忆条目详情">
          <div className="memory-detail-heading">
            <h4>{memoryEntryTitle(selected)}</h4>
            <span className="memory-entry-badges">
              <span className="memory-badge">
                {memoryStatusLabel(selected.status)}
              </span>
              {detailCurrent ? null : (
                <span className="memory-badge">保留的历史版本</span>
              )}
            </span>
          </div>

          {detailState === "loading" ? (
            <p className="settings-loading" role="status">
              正在读取正文…
            </p>
          ) : null}
          {detailError ? (
            <ErrorNotice
              compact
              message={detailError}
              onRetry={() => void readDetail(selected)}
            />
          ) : null}
          {detailState === "ready" ? (
            <>
              <pre
                className="memory-entry-content"
                data-testid="memory-entry-content"
              >
                {content}
              </pre>
              {nextOffset !== null ? (
                <button
                  type="button"
                  className="text-button"
                  data-testid="memory-entry-content-more"
                  disabled={loadingMoreContent}
                  onClick={() => void loadMoreContent()}
                >
                  {loadingMoreContent ? "正在加载…" : "加载更多正文"}
                </button>
              ) : null}
            </>
          ) : null}

          {feedbackError ? (
            <ErrorNotice compact message={feedbackError} />
          ) : null}
          {feedbackNotice ? (
            <p className="settings-saved" role="status">
              {feedbackNotice}
            </p>
          ) : null}

          <div className="memory-feedback-actions">
            <button
              type="button"
              className="text-button"
              data-testid="memory-feedback-confirm"
              disabled={feedbackBusy !== null}
              onClick={() => void submitFeedback("confirm")}
            >
              确认
            </button>
            <button
              type="button"
              className="text-button"
              data-testid="memory-feedback-reject"
              disabled={feedbackBusy !== null}
              onClick={() => void submitFeedback("reject")}
            >
              拒绝
            </button>
            <button
              type="button"
              className="text-button"
              data-testid="memory-feedback-pin"
              disabled={feedbackBusy !== null}
              onClick={() =>
                void submitFeedback(selected.pinned ? "unpin" : "pin")
              }
            >
              {selected.pinned ? "取消固定" : "固定"}
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
