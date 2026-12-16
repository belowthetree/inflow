import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { useAgentHistory } from "../hooks/useAgentHistory";
import type { AgentHistoryController } from "../hooks/useAgentHistory";
import { useAgentStream } from "../hooks/useAgentStream";
import { useI18n } from "../i18n";
import { historyMessage } from "../lib/agentText";
import { AgentComposer } from "./agent-panel/AgentComposer";
import { AgentHistoryPanel } from "./agent-panel/AgentHistoryPanel";
import { AgentMessageList } from "./agent-panel/AgentMessageList";

interface AgentPanelProps {
  bridge: DesktopBridge;
  modeLabel: string;
  onOpenCitation: (itemId: string) => void;
}

/**
 * Agent 对话工作区：状态组合、布局与事件接线。
 *
 * - 流式轮询（发送、停止、迟到事件失效）在 `useAgentStream`；
 * - 历史列表与面板开关在 `useAgentHistory`；
 * - 纯函数（ID、状态文案、历史消息转换）在 `lib/agentText`；
 * - 消息区/输入区/历史面板是 `agent-panel/` 下的只读展示组件。
 *
 * 两个 hook 的耦合只留在本文件：流式结束时刷新历史列表（用 ref 传动作，
 * 避免构造顺序上的循环依赖），以及切换会话前必须先停止正在生成的运行。
 * 会话消息只保存在 React 内；界面不会暗示刷新后仍能恢复聊天历史。
 */
export function AgentPanel({
  bridge,
  modeLabel,
  onOpenCitation,
}: AgentPanelProps) {
  const { t } = useI18n();
  const [draft, setDraft] = useState("");
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const historyRef = useRef<HTMLDivElement | null>(null);
  const historyPortRef = useRef<AgentHistoryController | null>(null);
  const isMock = bridge.info.runtime === "mock";

  const stream = useAgentStream(bridge, {
    clearDraft: () => setDraft(""),
    // 本轮结束且历史面板打开时，让历史列表跟上新会话。
    isHistoryOpen: () => historyPortRef.current?.isOpen() ?? false,
    onRunFinished: () => {
      void historyPortRef.current?.reload();
    },
  });
  const history = useAgentHistory(bridge, { containerRef: historyRef });

  const {
    messages,
    pending,
    failure,
    allowWrites,
    setAllowWrites,
    ask,
    stop: stopActiveRun,
    clearFailure,
    applySession,
    startNewSession,
  } = stream;
  const {
    historyOpen,
    historyState,
    sessions,
    historyError,
    loadedSessionId,
    toggle: toggleHistory,
    close: closeHistory,
    reload: reloadHistory,
    markLoaded,
    reportLoadError,
  } = history;

  // 流式完成回调要读到历史 hook 的最新动作；动作本身是稳定引用，这里只换端口。
  useEffect(() => {
    historyPortRef.current = history;
  }, [history]);

  const openSession = useCallback(
    async (targetSessionId: string) => {
      // 先让正在生成的运行失效，避免旧答案写进刚载入的会话。
      stopActiveRun(false);
      closeHistory();
      clearFailure();
      try {
        const detail = await bridge.getAgentSession(targetSessionId);
        applySession(detail.sessionId, detail.messages.map(historyMessage));
        markLoaded(detail.sessionId);
        setDraft("");
        inputRef.current?.focus();
      } catch (loadError) {
        reportLoadError(loadError);
      }
    },
    [
      applySession,
      bridge,
      clearFailure,
      closeHistory,
      markLoaded,
      reportLoadError,
      stopActiveRun,
    ],
  );

  const startNewConversation = () => {
    startNewSession();
    markLoaded(null);
    closeHistory();
    setDraft("");
    inputRef.current?.focus();
  };

  return (
    <section className="agent-panel" aria-label={t("agent.panel.ariaLabel")}>
      <header className="agent-header">
        <div>
          <div className="agent-title-row">
            <h1>{t("agent.panel.title")}</h1>
            <span className={`mode-pill${isMock ? " mode-pill-dev" : ""}`}>
              {modeLabel}
            </span>
          </div>
          <p>{t("agent.panel.subtitle")}</p>
        </div>
        <div className="agent-header-actions" ref={historyRef}>
          <button
            type="button"
            className="ghost-button agent-history-button"
            aria-label={t("agent.panel.historyAriaLabel")}
            aria-expanded={historyOpen}
            aria-controls="agent-history-panel"
            onClick={toggleHistory}
          >
            {t("agent.panel.history")}
          </button>
          <button
            type="button"
            className="ghost-button new-chat-button"
            onClick={startNewConversation}
          >
            <span aria-hidden="true">＋</span>
            {t("agent.panel.newChat")}
          </button>
          {historyOpen ? (
            <AgentHistoryPanel
              sessions={sessions}
              historyState={historyState}
              historyError={historyError}
              loadedSessionId={loadedSessionId}
              onOpenSession={(sessionId) => void openSession(sessionId)}
              onReload={() => void reloadHistory()}
            />
          ) : null}
        </div>
      </header>

      <AgentMessageList
        messages={messages}
        pending={pending}
        failure={failure}
        isMock={isMock}
        onOpenCitation={onOpenCitation}
        onPickSuggestion={(suggestion) => {
          setDraft(suggestion);
          inputRef.current?.focus();
        }}
        onRetryFailure={() => {
          if (failure) {
            void ask(failure.question, false);
          }
        }}
      />

      <AgentComposer
        draft={draft}
        pending={pending}
        isMock={isMock}
        allowWrites={allowWrites}
        inputRef={inputRef}
        onDraftChange={setDraft}
        onAllowWritesChange={setAllowWrites}
        onSubmit={() => void ask(draft)}
        onStop={() => stopActiveRun(true)}
      />
    </section>
  );
}
