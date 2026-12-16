import type { AgentSessionSummary } from "../../bridge/types";
import type { AgentHistoryState } from "../../hooks/useAgentHistory";
import { useI18n } from "../../i18n";
import { formatSessionTime } from "../../lib/agentText";

export interface AgentHistoryPanelProps {
  sessions: AgentSessionSummary[];
  historyState: AgentHistoryState;
  historyError: string | null;
  loadedSessionId: string | null;
  onOpenSession: (sessionId: string) => void;
  onReload: () => void;
}

/**
 * 历史会话下拉：加载中、错误重试、空列表与可点击的会话行。
 *
 * 当前载入的会话用 `is-active` 标记；点击会话由面板负责停止正在生成的运行
 * 并载入消息，本组件不知道流式状态。
 */
export function AgentHistoryPanel({
  sessions,
  historyState,
  historyError,
  loadedSessionId,
  onOpenSession,
  onReload,
}: AgentHistoryPanelProps) {
  const { t, tPlural } = useI18n();
  return (
    <div className="agent-history-panel" id="agent-history-panel">
      <div className="agent-history-head">
        <strong>{t("agent.history.title")}</strong>
        <span>{tPlural("agent.history.count", sessions.length)}</span>
      </div>
      {historyState === "loading" ? (
        <p className="agent-history-status" role="status">
          {t("agent.history.loading")}
        </p>
      ) : null}
      {historyError ? (
        <div className="agent-history-error" role="alert">
          <p>{historyError}</p>
          <button type="button" className="text-button" onClick={onReload}>
            {t("agent.history.retry")}
          </button>
        </div>
      ) : null}
      {historyState === "ready" && sessions.length === 0 ? (
        <p className="agent-history-status">{t("agent.history.empty")}</p>
      ) : null}
      {sessions.length > 0 ? (
        <ul className="agent-history-list">
          {sessions.map((session) => (
            <li key={session.sessionId}>
              <button
                type="button"
                className={`agent-history-item${
                  session.sessionId === loadedSessionId ? " is-active" : ""
                }`}
                onClick={() => onOpenSession(session.sessionId)}
              >
                <strong>{session.title}</strong>
                <span>
                  {formatSessionTime(session.updatedAt)} ·{" "}
                  {tPlural("agent.history.messageCount", session.messageCount)}
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
