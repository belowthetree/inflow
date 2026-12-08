import { useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type { BridgeRuntime } from "../../bridge/types";
import type { AgentStreamController } from "../../hooks/useAgentStream";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { PresentationHost } from "../agent-presentation/PresentationHost";
import { ErrorNotice } from "../ErrorNotice";
import { SafeMarkdown } from "../presenters/SafeMarkdown";

export interface AgentRecommendSectionProps {
  agent: AgentStreamController;
  runtime: BridgeRuntime;
  allowWidgets: boolean;
  onToggleAllowWidgets: (next: boolean) => void;
  restoringHistory: boolean;
  restoreError: string | null;
  onOpenItem: (itemId: string) => void;
  onFollowUp: (question: string) => void;
  onFillSearch: (query: string) => void;
  onRetryLast: () => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

/**
 * Perplexity / Google AI Overview 风格 Agent 深度推荐面板：
 * - 展示可折叠的思考轨迹（工具调用步骤）；
 * - 流式渲染 Markdown 总结 + 可点击 `[1]` 引用；
 * - 内嵌双轨 `<PresentationHost>`（Track A 声明式结构块 + Track B 离线沙箱即时视图）；
 * - 底部提供同一会话的继续追问输入框与逐次复位写授权复选框。
 */
export function AgentRecommendSection({
  agent,
  runtime,
  allowWidgets,
  onToggleAllowWidgets,
  restoringHistory,
  restoreError,
  onOpenItem,
  onFollowUp,
  onFillSearch,
  onRetryLast,
  onReanalyze,
  reanalyzeStates,
}: AgentRecommendSectionProps) {
  const [followUpDraft, setFollowUpDraft] = useState("");
  const [stepsExpanded, setStepsExpanded] = useState(false);

  const handleFollowUpSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const cleaned = followUpDraft.trim();
    if (!cleaned || agent.pending) return;
    setFollowUpDraft("");
    onFollowUp(cleaned);
  };

  const handleFollowUpKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229) {
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      const cleaned = followUpDraft.trim();
      if (!cleaned || agent.pending) return;
      setFollowUpDraft("");
      onFollowUp(cleaned);
    }
  };

  // 将所有消息整理为展示序列（首条 user 查询已在顶部搜索框体现，追问 user 消息正常展示）
  const latestAgentMessage = [...agent.messages]
    .reverse()
    .find((message) => message.role === "agent");
  const toolSteps = latestAgentMessage?.toolSteps ?? [];

  return (
    <section
      className="agent-recommend-card"
      aria-label="Agent 深度推荐"
      data-testid="agent-recommend-section"
    >
      <header className="agent-recommend-header">
        <div className="agent-recommend-title">
          <span className="agent-sparkle" aria-hidden="true">
            ✦
          </span>
          <div>
            <h2>Agent 深度推荐与视图编排</h2>
            <p className="agent-recommend-sub">
              {agent.pending
                ? latestAgentMessage?.activity || "正在结合本地检索结果思考与拓展推荐…"
                : restoringHistory
                  ? "正在恢复历史推荐会话…"
                  : latestAgentMessage?.steps
                    ? `已完成推理（${latestAgentMessage.steps} 步）· 所有推荐条目均经本地库核验`
                    : "基于本地信息库结合上下文拓展推荐"}
            </p>
          </div>
        </div>

        <div className="agent-recommend-controls">
          <button
            type="button"
            className={`widget-toggle-pill${allowWidgets ? " is-on" : ""}`}
            aria-pressed={allowWidgets}
            title="允许 Agent 通过离线沙箱即时生成自定义交互图表与视图"
            onClick={() => onToggleAllowWidgets(!allowWidgets)}
          >
            即时沙箱视图：{allowWidgets ? "开启" : "关闭"}
          </button>

          {agent.pending ? (
            <button
              type="button"
              className="ghost-button compact-btn"
              onClick={() => agent.stop(true)}
            >
              停止生成
            </button>
          ) : null}
        </div>
      </header>

      {restoreError ? (
        <div className="agent-inline-notice" role="alert">
          {restoreError}
        </div>
      ) : null}

      {toolSteps.length > 0 ? (
        <div className="agent-steps-panel">
          <button
            type="button"
            className="agent-steps-toggle"
            aria-expanded={stepsExpanded}
            onClick={() => setStepsExpanded((open) => !open)}
          >
            <span>
              {agent.pending ? "思考过程（进行中）" : "思考轨迹"} ·{" "}
              {toolSteps.length} 步
            </span>
            <span aria-hidden="true">{stepsExpanded ? "▴" : "▾"}</span>
          </button>
          {stepsExpanded ? (
            <ol className="agent-steps-list">
              {toolSteps.map((step) => (
                <li key={step.id} className={step.done ? "is-done" : "is-active"}>
                  <span className="step-dot" aria-hidden="true">
                    {step.done ? (step.ok === false ? "!" : "✓") : "…"}
                  </span>
                  <span className="step-label">{step.label}</span>
                  <code className="step-name">{step.name}</code>
                </li>
              ))}
            </ol>
          ) : null}
        </div>
      ) : null}

      <div className="agent-turns">
        {agent.messages.map((message, index) => {
          // 第一条 user 问题与顶部搜索框一致，避免重复占屏；追问轮次完整显示。
          if (message.role === "user" && index === 0) {
            return null;
          }
          if (message.role === "user") {
            return (
              <div key={message.id} className="agent-followup-bubble">
                <span className="followup-badge">追问</span>
                <span>{message.content}</span>
              </div>
            );
          }

          return (
            <div
              key={message.id}
              className={`agent-answer-turn${message.unavailable ? " is-unavailable" : ""}`}
            >
              {message.content ? (
                <SafeMarkdown
                  text={message.content}
                  citations={message.citations}
                  onOpenCitation={onOpenItem}
                  className="agent-answer-markdown"
                />
              ) : message.streaming ? (
                <p className="agent-streaming-placeholder" role="status">
                  {message.activity || "正在思考并检索关联条目…"}
                </p>
              ) : null}

              {message.presentation ? (
                <PresentationHost
                  raw={message.presentation}
                  runtime={runtime}
                  allowWidgets={allowWidgets}
                  onEnableWidgets={() => onToggleAllowWidgets(true)}
                  onOpenItem={onOpenItem}
                  onRunFollowup={(followupQuery) => onFollowUp(followupQuery)}
                  onFillSearch={onFillSearch}
                  onReanalyze={onReanalyze}
                  reanalyzeStates={reanalyzeStates}
                />
              ) : null}

              {message.citations && message.citations.length > 0 ? (
                <div className="agent-citations-bar" aria-label="引用来源">
                  <span className="agent-citations-label">核验依据</span>
                  <div className="agent-citations-chips">
                    {message.citations.map((citation) => (
                      <button
                        key={`${citation.itemId}-${citation.index}`}
                        type="button"
                        className="citation-pill"
                        onClick={() => onOpenItem(citation.itemId)}
                        title={citation.snippet}
                      >
                        <span className="citation-num">[{citation.index}]</span>
                        <span>{citation.title}</span>
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}
            </div>
          );
        })}
      </div>

      {agent.failure ? (
        <div className="agent-failure-box">
          <ErrorNotice
            compact
            message={agent.failure.message}
            onRetry={onRetryLast}
          />
        </div>
      ) : null}

      <form
        className="agent-followup-form"
        aria-label="继续追问 Agent"
        onSubmit={handleFollowUpSubmit}
      >
        <div className="agent-followup-row">
          <label className="sr-only" htmlFor="agent-followup-input">
            继续追问
          </label>
          <input
            id="agent-followup-input"
            type="text"
            className="agent-followup-input"
            placeholder="基于以上结果继续追问，例如：对比异同、按时间线整理、用图表展示…"
            value={followUpDraft}
            disabled={agent.pending}
            onChange={(event) => setFollowUpDraft(event.target.value)}
            onKeyDown={handleFollowUpKeyDown}
          />
          <button
            type="submit"
            className="primary-button compact-btn"
            disabled={!followUpDraft.trim() || agent.pending}
          >
            追问
          </button>
        </div>

        <label className="agent-write-grant">
          <input
            type="checkbox"
            checked={agent.allowWrites}
            disabled={agent.pending}
            onChange={(event) => agent.setAllowWrites(event.target.checked)}
          />
          <span>允许本次写入（单次生效，发送后自动回到只读）</span>
        </label>
      </form>
    </section>
  );
}
