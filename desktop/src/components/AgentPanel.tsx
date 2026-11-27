import { useCallback, useEffect, useRef, useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  AgentAskResult,
  AgentCitation,
  AgentSessionMessage,
  AgentSessionSummary,
} from "../bridge/types";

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
  streaming?: boolean;
  activity?: string;
}

interface AgentFailure {
  question: string;
  message: string;
}

const SUGGESTIONS = ["总结我的信息库", "查找项目相关笔记", "有哪些待办事项？"];
const POLL_INTERVAL_MS = 120;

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
    case "cancelled":
      return "已停止生成。";
    default:
      return "Agent 本次没有返回答案，请重试。";
  }
}

function toolActivity(name: string): string {
  switch (name) {
    case "info_search":
      return "正在检索本地信息…";
    case "info_ask":
      return "正在整理引用与回答…";
    default:
      return `正在调用 ${name}…`;
  }
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    window.setTimeout(resolve, ms);
  });
}

function historyMessage(message: AgentSessionMessage): AgentMessage {
  if (message.role === "user") {
    return { id: message.id, role: "user", content: message.content };
  }
  const status = message.status ?? (message.content ? "answered" : "");
  return {
    id: message.id,
    role: "agent",
    content: message.content || answerText(status, null),
    citations: message.citations,
    status,
    steps: message.steps ?? undefined,
    mode: message.mode ?? undefined,
    unavailable:
      status === "llm_unavailable" ||
      status === "empty_reply" ||
      status === "cancelled",
  };
}

function formatSessionTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  return date.toLocaleString("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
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
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyState, setHistoryState] = useState<
    "idle" | "loading" | "ready" | "error"
  >("idle");
  const [sessions, setSessions] = useState<AgentSessionSummary[]>([]);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [loadedSessionId, setLoadedSessionId] = useState<string | null>(null);
  const sessionRef = useRef(sessionId);
  const requestRef = useRef(0);
  const pendingRef = useRef(false);
  const runRef = useRef<string | null>(null);
  const historyRef = useRef<HTMLDivElement | null>(null);
  const historyOpenRef = useRef(false);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const messagesEndRef = useRef<HTMLDivElement>(null);
  const isMock = bridge.info.runtime === "mock";

  useEffect(() => {
    messagesEndRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [failure, messages, pending]);

  useEffect(() => {
    historyOpenRef.current = historyOpen;
  }, [historyOpen]);

  useEffect(() => {
    if (!historyOpen) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (!historyRef.current?.contains(event.target as Node)) {
        setHistoryOpen(false);
      }
    };
    const handleKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        setHistoryOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [historyOpen]);

  useEffect(() => {
    const currentBridge = bridge;
    return () => {
      // 卸载时只请求取消，不再更新任何 React 状态。
      requestRef.current += 1;
      const runId = runRef.current;
      runRef.current = null;
      if (runId) {
        void currentBridge.agentCancel(runId).catch(() => undefined);
      }
    };
  }, [bridge]);

  const loadHistory = useCallback(async () => {
    setHistoryState("loading");
    setHistoryError(null);
    try {
      const list = await bridge.listAgentSessions({ limit: 30, offset: 0 });
      setSessions(list.sessions);
      setHistoryState("ready");
    } catch (loadError) {
      setHistoryState("error");
      setHistoryError(describeError(loadError, "无法读取历史会话。"));
    }
  }, [bridge]);

  const openHistory = useCallback(() => {
    setHistoryOpen(true);
    void loadHistory();
  }, [loadHistory]);

  const toggleHistory = () => {
    if (historyOpen) {
      setHistoryOpen(false);
    } else {
      openHistory();
    }
  };

  const stopActiveRun = useCallback(
    (markStopped: boolean) => {
      requestRef.current += 1;
      pendingRef.current = false;
      setPending(false);
      const runId = runRef.current;
      runRef.current = null;
      if (runId) {
        void bridge.agentCancel(runId).catch(() => undefined);
      }
      if (markStopped) {
        setMessages((current) =>
          current.map((message) =>
            message.streaming
              ? {
                  ...message,
                  streaming: false,
                  activity: undefined,
                  status: "cancelled",
                  unavailable: true,
                  content: message.content.trim()
                    ? message.content
                    : "已停止生成。",
                }
              : message,
          ),
        );
      }
    },
    [bridge],
  );

  const openSession = useCallback(
    async (targetSessionId: string) => {
      stopActiveRun(false);
      setHistoryOpen(false);
      setFailure(null);
      try {
        const detail = await bridge.getAgentSession(targetSessionId);
        setLoadedSessionId(detail.sessionId);
        sessionRef.current = detail.sessionId;
        setSessionId(detail.sessionId);
        setMessages(detail.messages.map(historyMessage));
        setDraft("");
        inputRef.current?.focus();
      } catch (loadError) {
        setHistoryOpen(true);
        setHistoryState("error");
        setHistoryError(describeError(loadError, "无法加载历史会话。"));
      }
    },
    [bridge, stopActiveRun],
  );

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

      const messageId = createAgentId("message");
      setMessages((current) => [
        ...current,
        {
          id: messageId,
          role: "agent",
          content: "",
          streaming: true,
          activity: "正在连接模型…",
          mode: "streaming",
        },
      ]);

      let streamed = "";
      const updateStreaming = (
        patch: Partial<AgentMessage> | ((message: AgentMessage) => AgentMessage),
      ) => {
        setMessages((current) =>
          current.map((message) => {
            if (message.id !== messageId) {
              return message;
            }
            return typeof patch === "function"
              ? patch(message)
              : { ...message, ...patch };
          }),
        );
      };

      try {
        const started = await bridge.agentStart({
          question,
          sessionId: questionSessionId,
        });
        if (requestId !== requestRef.current) {
          void bridge.agentCancel(started.runId).catch(() => undefined);
          return;
        }
        runRef.current = started.runId;
        sessionRef.current = started.sessionId;
        setSessionId(started.sessionId);
        setLoadedSessionId(started.sessionId);

        let cursor = 0;
        while (requestId === requestRef.current) {
          const page = await bridge.agentEvents(started.runId, cursor);
          if (requestId !== requestRef.current) {
            return;
          }
          cursor = page.cursor;
          for (const event of page.events) {
            if (event.type === "text" && typeof event.text === "string") {
              streamed += event.text;
              const content = streamed;
              updateStreaming({ content, activity: undefined });
            } else if (
              event.type === "tool" &&
              event.phase === "start" &&
              event.name
            ) {
              updateStreaming({ activity: toolActivity(event.name) });
            } else if (event.type === "tool" && event.phase === "end") {
              updateStreaming({ activity: undefined });
            }
          }

          if (page.done) {
            const result: AgentAskResult | null = page.result;
            const finalText = streamed.trim()
              ? streamed
              : (result?.answer ?? "");
            const status =
              result?.status ??
              (finalText ? "answered" : "empty_reply");
            updateStreaming((message) => ({
              ...message,
              content: finalText || answerText(status, null),
              citations: result?.citations ?? [],
              status,
              steps: result?.steps,
              mode: result?.mode,
              streaming: false,
              activity: undefined,
              unavailable:
                status === "llm_unavailable" ||
                status === "empty_reply" ||
                status === "cancelled",
            }));
            if (historyOpenRef.current) {
              void loadHistory();
            }
            return;
          }
          await delay(POLL_INTERVAL_MS);
        }
      } catch (askError) {
        if (requestId === requestRef.current) {
          updateStreaming((message) => ({
            ...message,
            streaming: false,
            activity: undefined,
            unavailable: true,
            content: message.content.trim() || "回答中断。",
          }));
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
          runRef.current = null;
        }
      }
    },
    [bridge, loadHistory],
  );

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

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    void ask(draft);
  };

  const startNewConversation = () => {
    // 让未完成的旧请求失效，避免其答案误入新会话。
    stopActiveRun(false);
    const nextSessionId = createAgentId("session");
    sessionRef.current = nextSessionId;
    setSessionId(nextSessionId);
    setLoadedSessionId(null);
    setHistoryOpen(false);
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
        <div className="agent-header-actions" ref={historyRef}>
          <button
            type="button"
            className="ghost-button agent-history-button"
            aria-label="查看历史会话"
            aria-expanded={historyOpen}
            aria-controls="agent-history-panel"
            onClick={toggleHistory}
          >
            历史会话
          </button>
          <button
            type="button"
            className="ghost-button new-chat-button"
            onClick={startNewConversation}
          >
            <span aria-hidden="true">＋</span>
            新对话
          </button>
          {historyOpen ? (
            <div className="agent-history-panel" id="agent-history-panel">
              <div className="agent-history-head">
                <strong>历史会话</strong>
                <span>{sessions.length} 个</span>
              </div>
              {historyState === "loading" ? (
                <p className="agent-history-status" role="status">
                  正在读取历史会话…
                </p>
              ) : null}
              {historyError ? (
                <div className="agent-history-error" role="alert">
                  <p>{historyError}</p>
                  <button
                    type="button"
                    className="text-button"
                    onClick={() => void loadHistory()}
                  >
                    重试
                  </button>
                </div>
              ) : null}
              {historyState === "ready" && sessions.length === 0 ? (
                <p className="agent-history-status">
                  还没有历史会话。发送第一个问题后会出现在这里。
                </p>
              ) : null}
              {sessions.length > 0 ? (
                <ul className="agent-history-list">
                  {sessions.map((session) => (
                    <li key={session.sessionId}>
                      <button
                        type="button"
                        className={`agent-history-item${
                          session.sessionId === loadedSessionId
                            ? " is-active"
                            : ""
                        }`}
                        onClick={() => void openSession(session.sessionId)}
                      >
                        <strong>{session.title}</strong>
                        <span>
                          {formatSessionTime(session.updatedAt)} ·{" "}
                          {session.messageCount} 条消息
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </div>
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
              }${message.streaming ? " agent-message-streaming" : ""}`}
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
                  ) : message.role === "agent" && message.streaming ? (
                    <span>正在生成</span>
                  ) : null}
                </div>
                <div className="agent-message-content">
                  {message.content}
                  {message.streaming ? (
                    <span
                      className="agent-stream-cursor"
                      aria-hidden="true"
                    />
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
          <div className="agent-composer-actions">
            {pending ? (
              <button
                type="button"
                className="ghost-button agent-stop-button"
                onClick={() => stopActiveRun(true)}
              >
                停止生成
              </button>
            ) : null}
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
        </div>
      </form>
    </section>
  );
}
