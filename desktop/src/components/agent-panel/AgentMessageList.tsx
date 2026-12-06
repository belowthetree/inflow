import { useEffect, useRef } from "react";
import type { AgentFailure, AgentMessage } from "../../lib/agentText";
import { VortexIcon } from "../VortexIcon";

const SUGGESTIONS = ["总结我的信息库", "查找项目相关笔记", "有哪些待办事项？"];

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
            <VortexIcon size={54} animated={false} />
          </span>
          <h2>从自己的信息里找到答案</h2>
          <p>
            提问后，Agent 会检索本地条目并给出可点击的引用。
            {isMock ? " 当前为内存演示，回答不代表真实模型结果。" : ""}
          </p>
          <div className="agent-suggestions" aria-label="示例问题">
            {SUGGESTIONS.map((suggestion) => (
              <button
                type="button"
                key={suggestion}
                onClick={() => onPickSuggestion(suggestion)}
              >
                {suggestion}
              </button>
            ))}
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
            aria-label={message.role === "user" ? "你的消息" : "Agent 的回答"}
          >
            <span
              className={`agent-avatar${message.role === "user" ? "" : " agent-avatar--brand"}`}
              aria-hidden="true"
            >
              {message.role === "user" ? (
                "你"
              ) : (
                <VortexIcon size={30} animated={false} />
              )}
            </span>
            <div className="agent-message-body">
              <div className="agent-message-meta">
                <strong>
                  {message.role === "user" ? "你" : "InfoWorld Agent"}
                </strong>
                {message.role === "agent" && message.steps !== undefined ? (
                  <span>
                    {message.mode} · {message.steps} 步
                  </span>
                ) : message.role === "agent" && message.streaming ? (
                  <span>正在生成</span>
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
                  <span className="citation-heading">引用来源</span>
                  <ol className="citation-list" aria-label="回答引用">
                    {message.citations.map((citation) => (
                      <li key={`${citation.itemId}-${citation.chunkId}`}>
                        <button
                          type="button"
                          className="citation-card"
                          aria-label={`打开引用 ${citation.index}：${citation.title}`}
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
            <strong>这次提问没有完成</strong>
            <p>{failure.message}</p>
            <button
              type="button"
              className="text-button"
              onClick={onRetryFailure}
            >
              重试上一条问题
            </button>
          </div>
        </div>
      ) : null}
      <div ref={messagesEndRef} />
    </div>
  );
}
