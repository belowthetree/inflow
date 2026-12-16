import { useEffect, useRef } from "react";
import { useI18n } from "../../i18n";
import type { AgentFailure, AgentMessage } from "../../lib/agentText";
import { BrandMark } from "../BrandMark";

const SUGGESTION_KEYS = [
  "agent.suggestion.summarize",
  "agent.suggestion.projectNotes",
  "agent.suggestion.todos",
] as const;

export interface AgentMessageListProps {
  messages: AgentMessage[];
  pending: boolean;
  failure: AgentFailure | null;
  isMock: boolean;
  onOpenCitation: (itemId: string) => void;
  onPickSuggestion: (suggestion: string) => void;
  onRetryFailure: () => void;
}

/**
 * 消息区：空状态示例问题、消息列表（含工具活动/引用/不可用样式）、
 * 本次失败提示与滚动锚点。
 *
 * 只读 props，不持有状态；滚动只在新消息、pending 或 failure 变化时对齐到
 * 最近处，避免流式追加时整页跳动。
 */
export function AgentMessageList({
  messages,
  pending,
  failure,
  isMock,
  onOpenCitation,
  onPickSuggestion,
  onRetryFailure,
}: AgentMessageListProps) {
  const { t, tPlural } = useI18n();
  const messagesEndRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    messagesEndRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [failure, messages, pending]);

  return (
    <div
      className="agent-messages"
      role="log"
      aria-live="polite"
      aria-relevant="additions text"
      aria-busy={pending}
    >
      {messages.length === 0 && !pending ? (
        <div className="agent-welcome">
          <span className="agent-welcome-mark" aria-hidden="true">
            <BrandMark size={54} />
          </span>
          <h2>{t("agent.welcome.title")}</h2>
          <p>
            {t("agent.welcome.description")}
            {isMock ? ` ${t("agent.welcome.mockHint")}` : ""}
          </p>
          <div
            className="agent-suggestions"
            aria-label={t("agent.welcome.suggestionsAriaLabel")}
          >
            {SUGGESTION_KEYS.map((key) => {
              const suggestion = t(key);
              return (
                <button
                  type="button"
                  key={key}
                  onClick={() => onPickSuggestion(suggestion)}
                >
                  {suggestion}
                </button>
              );
            })}
          </div>
        </div>
      ) : null}

      <div className="agent-message-list">
        {messages.map((message) => (
          <article
            key={message.id}
            className={`agent-message agent-message-${message.role}${
              message.unavailable ? " agent-message-unavailable" : ""
            }${message.streaming ? " agent-message-streaming" : ""}`}
            aria-label={
              message.role === "user"
                ? t("agent.message.userAriaLabel")
                : t("agent.message.agentAriaLabel")
            }
          >
            <span
              className={`agent-avatar${message.role === "user" ? "" : " agent-avatar--brand"}`}
              aria-hidden="true"
            >
              {message.role === "user" ? (
                t("agent.message.userName")
              ) : (
                <BrandMark size={30} />
              )}
            </span>
            <div className="agent-message-body">
              <div className="agent-message-meta">
                <strong>
                  {message.role === "user"
                    ? t("agent.message.userName")
                    : t("agent.message.agentName")}
                </strong>
                {message.role === "agent" && message.steps !== undefined ? (
                  <span>
                    {tPlural("agent.message.steps", message.steps, {
                      mode: message.mode ?? "",
                    })}
                  </span>
                ) : message.role === "agent" && message.streaming ? (
                  <span>{t("agent.message.streaming")}</span>
                ) : null}
              </div>
              <div className="agent-message-content">
                {message.content}
                {message.streaming ? (
                  <span className="agent-stream-cursor" aria-hidden="true" />
                ) : null}
              </div>
              {message.streaming && message.activity ? (
                <div className="agent-stream-activity" role="status">
                  <span className="thinking-dots" aria-hidden="true">
                    <i />
                    <i />
                    <i />
                  </span>
                  <span>{message.activity}</span>
                </div>
              ) : null}
              {message.citations && message.citations.length > 0 ? (
                <div className="citation-block">
                  <span className="citation-heading">
                    {t("agent.citations.heading")}
                  </span>
                  <ol
                    className="citation-list"
                    aria-label={t("agent.citations.listAriaLabel")}
                  >
                    {message.citations.map((citation) => (
                      <li key={`${citation.itemId}-${citation.chunkId}`}>
                        <button
                          type="button"
                          className="citation-card"
                          aria-label={t("agent.citations.openAriaLabel", {
                            index: citation.index,
                            title: citation.title,
                          })}
                          onClick={() => onOpenCitation(citation.itemId)}
                        >
                          <span className="citation-index" aria-hidden="true">
                            {citation.index}
                          </span>
                          <span className="citation-copy">
                            <strong>{citation.title}</strong>
                            <span>{citation.snippet}</span>
                            {citation.sourceLocator ? (
                              <small>{citation.sourceLocator}</small>
                            ) : null}
                          </span>
                          <span className="citation-arrow" aria-hidden="true">
                            ↗
                          </span>
                        </button>
                      </li>
                    ))}
                  </ol>
                </div>
              ) : null}
            </div>
          </article>
        ))}
      </div>

      {failure ? (
        <div className="agent-error" role="alert">
          <span className="agent-error-mark" aria-hidden="true">!</span>
          <div>
            <strong>{t("agent.error.title")}</strong>
            <p>{failure.message}</p>
            <button
              type="button"
              className="text-button"
              onClick={onRetryFailure}
            >
              {t("agent.error.retry")}
            </button>
          </div>
        </div>
      ) : null}
      <div ref={messagesEndRef} />
    </div>
  );
}
