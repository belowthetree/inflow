import { useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import type { BridgeRuntime } from "../../bridge/types";
import type { AgentStreamController } from "../../hooks/useAgentStream";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useI18n } from "../../i18n";
import { PresentationHost } from "../agent-presentation/PresentationHost";
import { ErrorNotice } from "../ErrorNotice";
import { SafeMarkdown } from "../presenters/SafeMarkdown";

export interface AgentRecommendSectionProps {
  agent: AgentStreamController;
  runtime: BridgeRuntime;
  surface?: "main" | "quick-search";
  restoringHistory: boolean;
  restoreError: string | null;
  onOpenItem: (itemId: string) => void;
  onOpenUrl?: (itemId: string) => void;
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
 * - 内嵌语义化呈现宿主 `<PresentationHost>`，由应用按展示界面自适应布局；
 * - 底部提供同一会话的继续追问输入框与逐次复位写授权复选框。
 */
export function AgentRecommendSection({
  agent,
  runtime,
  surface = "main",
  restoringHistory,
  restoreError,
  onOpenItem,
  onOpenUrl,
  onFollowUp,
  onFillSearch,
  onRetryLast,
  onReanalyze,
  reanalyzeStates,
}: AgentRecommendSectionProps) {
  const { t, tPlural } = useI18n();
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
      aria-label={t("search.agent.aria")}
      data-testid="agent-recommend-section"
    >
      <header className="agent-recommend-header">
        <div className="agent-recommend-title">
          <span className="agent-sparkle" aria-hidden="true">
            ✦
          </span>
          <div>
            <h2>{t("search.agent.title")}</h2>
            <p className="agent-recommend-sub">
              {agent.pending
                ? latestAgentMessage?.activity || t("search.agent.sub.thinking")
                : restoringHistory
                  ? t("search.agent.sub.restoring")
                  : latestAgentMessage?.status === "max_steps"
                    ? tPlural(
                        "search.agent.sub.maxSteps",
                        latestAgentMessage.steps ?? toolSteps.length,
                      )
                    : latestAgentMessage?.steps
                      ? tPlural(
                          "search.agent.sub.done",
                          latestAgentMessage.steps,
                        )
                      : t("search.agent.sub.idle")}
            </p>
          </div>
        </div>

        <div className="agent-recommend-controls">
          {agent.pending ? (
            <button
              type="button"
              className="ghost-button compact-btn"
              onClick={() => agent.stop(true)}
            >
              {t("search.agent.stop")}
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
              {t(
                agent.pending
                  ? "search.agent.stepsThinking"
                  : "search.agent.stepsTrace",
              )}{" "}
              · {tPlural("search.agent.stepCount", toolSteps.length)}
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
                <span className="followup-badge">
                  {t("search.agent.followUpBadge")}
                </span>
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
                  {message.activity || t("search.agent.streamingPlaceholder")}
                </p>
              ) : null}

              {message.presentation ? (
                <PresentationHost
                  raw={message.presentation}
                  runtime={runtime}
                  surface={surface}
                  onOpenItem={onOpenItem}
                  onOpenUrl={onOpenUrl}
                  onRunFollowup={(followupQuery) => onFollowUp(followupQuery)}
                  onFillSearch={onFillSearch}
                  onReanalyze={onReanalyze}
                  reanalyzeStates={reanalyzeStates}
                />
              ) : null}

              {message.citations && message.citations.length > 0 ? (
                <div
                  className="agent-citations-bar"
                  aria-label={t("search.agent.citationsAria")}
                >
                  <span className="agent-citations-label">
                    {t("search.agent.citationsLabel")}
                  </span>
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
        aria-label={t("search.agent.followUpFormAria")}
        onSubmit={handleFollowUpSubmit}
      >
        <div className="agent-followup-row">
          <label className="sr-only" htmlFor="agent-followup-input">
            {t("search.agent.followUpLabel")}
          </label>
          <input
            id="agent-followup-input"
            type="text"
            className="agent-followup-input"
            placeholder={t("search.agent.followUpPlaceholder")}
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
            {t("search.agent.followUpSubmit")}
          </button>
        </div>

        <label className="agent-write-grant">
          <input
            type="checkbox"
            checked={agent.allowWrites}
            disabled={agent.pending}
            onChange={(event) => agent.setAllowWrites(event.target.checked)}
          />
          <span>{t("search.agent.allowWrites")}</span>
        </label>
      </form>
    </section>
  );
}
