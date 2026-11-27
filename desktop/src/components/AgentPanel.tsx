import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { AgentCitation } from "../bridge/types";

interface AgentPanelProps {
  bridge: DesktopBridge;
  modeLabel: string;
  onOpenCitation: (itemId: string) => void;
}

interface AgentMessage {
  id: string;
  role: "user" | "agent";
  content: string;
  citations?: AgentCitation[];
  status?: string;
  steps?: number;
  mode?: string;
  unavailable?: boolean;
}

interface AgentFailure {
  question: string;
  message: string;
}

const SUGGESTIONS = ["总结我的信息库", "查找项目相关笔记", "有哪些待办事项？" ];

function createAgentId(prefix: string): string {
  const id =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return `${prefix}-${id}`;
}

function answerText(status: string, answer: string | null): string {
  if (answer?.trim()) {
    return answer;
  }
  switch (status) {
    case "llm_unavailable":
      return "模型当前不可用。请检查设置中的提供商与 API Key 后重试。";
    case "empty_reply":
      return "模型没有返回可显示的回答，请稍后重试。";
    case "no_answer":
      return "当前信息库没有足够的依据回答这个问题。";
    default:
      return "Agent 本次没有返回答案，请重试。";
  }
}

/** React 内保存本轮消息；不会暗示刷新后仍能恢复聊天历史。 */
export function AgentPanel({
  bridge,
  modeLabel,
  onOpenCitation,
}: AgentPanelProps) {
  const [sessionId, setSessionId] = useState(() => createAgentId("session"));
  const [messages, setMessages] = useState<AgentMessage[]>([]);
  const [draft, setDraft] = useState("");
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<AgentFailure | null>(null);
  const sessionRef = useRef(sessionId);
  const requestRef = useRef(0);
  const pendingRef = useRef(false);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const messagesEndRef = useRef<HTMLDivElement>(null);
  const isMock = bridge.info.runtime === "mock";

  useEffect(() => {
    messagesEndRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [failure, messages, pending]);

  const ask = useCallback(
    async (rawQuestion: string, appendUser = true) => {
      const question = rawQuestion.trim();
      if (!question || pendingRef.current) {
        return;
      }

      const requestId = ++requestRef.current;
      const questionSessionId = sessionRef.current;
      pendingRef.current = true;
      setPending(true);
      setFailure(null);
      if (appendUser) {
        setMessages((current) => [
          ...current,
          { id: createAgentId("message"), role: "user", content: question },
        ]);
        setDraft("");
      }

      try {
        const result = await bridge.agentAsk({
          question,
          sessionId: questionSessionId,
        });
        if (requestId !== requestRef.current) {
          return;
        }
        sessionRef.current = result.sessionId;
        setSessionId(result.sessionId);
        const unavailable =
          result.status === "llm_unavailable" ||
          result.status === "empty_reply";
        setMessages((current) => [
          ...current,
          {
            id: createAgentId("message"),
            role: "agent",
            content: answerText(result.status, result.answer),
            citations: result.citations,
            status: result.status,
            steps: result.steps,
            mode: result.mode,
            unavailable,
          },
        ]);
      } catch (askError) {
        if (requestId === requestRef.current) {
          setFailure({
            question,
            message: describeError(
              askError,
              "Agent 暂时无法回答，请稍后重试。",
            ),
          });
        }
      } finally {
        if (requestId === requestRef.current) {
          pendingRef.current = false;
          setPending(false);
        }
      }
    },
    [bridge],
  );

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void ask(draft);
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      void ask(draft);
    }
  };

  const startNewConversation = () => {
    // 让未完成的旧请求失效，避免其答案误入新会话。
    requestRef.current += 1;
    pendingRef.current = false;
    const nextSessionId = createAgentId("session");
    sessionRef.current = nextSessionId;
    setSessionId(nextSessionId);
    setPending(false);
    setMessages([]);
    setFailure(null);
    setDraft("");
    inputRef.current?.focus();
  };

  return (
    <section className="agent-panel" aria-label="Agent 对话工作区">
      <header className="agent-header">
        <div>
          <div className="agent-title-row">
            <h1>Agent 对话</h1>
            <span className={`mode-pill${isMock ? " mode-pill-dev" : ""}`}>
              {modeLabel}
            </span>
          </div>
          <p>基于你的本地信息库检索、综合并标注来源。</p>
        </div>
        <button
          type="button"
          className="ghost-button new-chat-button"
          onClick={startNewConversation}
        >
          <span aria-hidden="true">＋</span>
          新对话
        </button>
      </header>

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
              IW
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
                  onClick={() => {
                    setDraft(suggestion);
                    inputRef.current?.focus();
                  }}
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
              }`}
              aria-label={message.role === "user" ? "你的消息" : "Agent 的回答"}
            >
              <span className="agent-avatar" aria-hidden="true">
                {message.role === "user" ? "你" : "IW"}
              </span>
              <div className="agent-message-body">
                <div className="agent-message-meta">
                  <strong>{message.role === "user" ? "你" : "InfoWorld Agent"}</strong>
                  {message.role === "agent" && message.steps !== undefined ? (
                    <span>
                      {message.mode} · {message.steps} 步
                    </span>
                  ) : null}
                </div>
                <div className="agent-message-content">{message.content}</div>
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

        {pending ? (
          <div className="agent-pending" role="status">
            <span className="agent-avatar" aria-hidden="true">IW</span>
            <div>
              <strong>正在检索并整理回答</strong>
              <span className="thinking-dots" aria-hidden="true">
                <i />
                <i />
                <i />
              </span>
            </div>
          </div>
        ) : null}

        {failure ? (
          <div className="agent-error" role="alert">
            <span className="agent-error-mark" aria-hidden="true">!</span>
            <div>
              <strong>这次提问没有完成</strong>
              <p>{failure.message}</p>
              <button
                type="button"
                className="text-button"
                onClick={() => void ask(failure.question, false)}
              >
                重试上一条问题
              </button>
            </div>
          </div>
        ) : null}
        <div ref={messagesEndRef} />
      </div>

      <form className="agent-composer" onSubmit={handleSubmit}>
        <label className="sr-only" htmlFor="agent-question">
          向 Agent 提问
        </label>
        <textarea
          ref={inputRef}
          id="agent-question"
          rows={3}
          value={draft}
          placeholder="询问你的信息库…"
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={handleKeyDown}
        />
        <div className="agent-composer-footer">
          <span>
            Enter 发送 · Shift + Enter 换行
            <small>{isMock ? "内存演示 · 刷新后对话清空" : "本轮对话不保存聊天历史"}</small>
          </span>
          <button
            type="submit"
            className="primary-button agent-send-button"
            aria-label="发送问题"
            disabled={pending || !draft.trim()}
          >
            {pending ? "思考中…" : "发送"}
            {!pending ? <span aria-hidden="true">↑</span> : null}
          </button>
        </div>
      </form>
    </section>
  );
}
