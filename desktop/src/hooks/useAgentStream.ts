import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { AgentSearchContext } from "../bridge/types";
import { t } from "../i18n";
import type { AgentFailure, AgentMessage } from "../lib/agentText";
import {
  AGENT_CONFIRMED_TOOLS,
  AGENT_POLL_INTERVAL_MS,
  answerText,
  createAgentId,
  delay,
  isUnavailableStatus,
  toolActivity,
} from "../lib/agentText";
import { mergePresentationRecords } from "../lib/presentationTypes";

/**
 * 流式一问一答的耦合点，由面板注入。
 *
 * 用回调而不是把草稿/历史状态塞进本 hook，避免 hook 之间互相持有对方：
 * - `clearDraft`：追加用户消息后清空输入框；
 * - `isHistoryOpen` / `onRunFinished`：本轮结束且历史面板打开时刷新会话列表。
 */
export interface AgentStreamOptions {
  clearDraft?: () => void;
  isHistoryOpen?: () => boolean;
  onRunFinished?: () => void;
}

export interface AgentStreamController {
  messages: AgentMessage[];
  pending: boolean;
  failure: AgentFailure | null;
  /** 当前会话 ID；`agentStart` 会把它换成核心分配的 ID。 */
  sessionId: string;
  /**
   * 本次发送是否允许 Agent 写入（「允许本次写入」复选框）。
   *
   * 只是逐次授权：每次真正发出提问后立即复位，缺省关闭；关闭时
   * `agentStart` 不携带 `confirmedTools`，保持只读。
   */
  allowWrites: boolean;
  setAllowWrites: (value: boolean) => void;
  /** 提问并发起流式轮询；`appendUser=false` 用于重试上一条问题。 */
  ask: (
    rawQuestion: string,
    appendUser?: boolean,
    searchContext?: AgentSearchContext,
  ) => Promise<void>;
  /** 让当前运行失效并可选择把流式消息标记为已停止。 */
  stop: (markStopped: boolean) => void;
  clearFailure: () => void;
  /** 载入历史会话的消息，并把后续提问接到该会话。 */
  applySession: (sessionId: string, messages: AgentMessage[]) => void;
  /** 新对话：让旧请求失效、换新 ID 并清空消息与错误。 */
  startNewSession: () => void;
}

/**
 * Agent 流式轮询。
 *
 * 关键不变量（勿改）：
 * - 每次提问先自增 `requestRef` 作为代次；所有 await 之后都要重新比对，
 *   迟到的事件与结果一律丢弃，避免把旧答案写进新会话；
 * - `pendingRef` 与 `pending` 同步，保证流式期间 Enter/发送按钮不会重复提交；
 * - 停止只发取消请求并让代次失效，已经收到的部分文本保留为“已停止生成”；
 * - 卸载时只请求取消并自增代次，不再更新任何 React 状态。
 */
export function useAgentStream(
  bridge: DesktopBridge,
  options: AgentStreamOptions = {},
): AgentStreamController {
  const [sessionId, setSessionId] = useState(() => createAgentId("session"));
  const [messages, setMessages] = useState<AgentMessage[]>([]);
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<AgentFailure | null>(null);
  const [allowWrites, setAllowWritesState] = useState(false);
  const sessionRef = useRef(sessionId);
  const requestRef = useRef(0);
  const pendingRef = useRef(false);
  const runRef = useRef<string | null>(null);
  const allowWritesRef = useRef(false);
  const optionsRef = useRef(options);

  const setAllowWrites = useCallback((value: boolean) => {
    allowWritesRef.current = value;
    setAllowWritesState(value);
  }, []);

  useEffect(() => {
    optionsRef.current = options;
  });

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

  const stop = useCallback(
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
                    : t("agentText.status.cancelled"),
                }
              : message,
          ),
        );
      }
    },
    [bridge],
  );

  const clearFailure = useCallback(() => {
    setFailure(null);
  }, []);

  const applySession = useCallback(
    (targetSessionId: string, nextMessages: AgentMessage[]) => {
      sessionRef.current = targetSessionId;
      setSessionId(targetSessionId);
      setMessages(nextMessages);
    },
    [],
  );

  const startNewSession = useCallback(() => {
    // 让未完成的旧请求失效，避免其答案误入新会话。
    stop(false);
    const nextSessionId = createAgentId("session");
    sessionRef.current = nextSessionId;
    setSessionId(nextSessionId);
    setMessages([]);
    setFailure(null);
  }, [stop]);

  const ask = useCallback(
    async (
      rawQuestion: string,
      appendUser = true,
      searchContext?: AgentSearchContext,
    ) => {
      const question = rawQuestion.trim();
      if (!question || pendingRef.current) {
        return;
      }

      const requestId = ++requestRef.current;
      const questionSessionId = sessionRef.current;
      // 逐次写授权：只对这一次提问生效，发送后立即复位，下一次回到只读。
      const confirmedTools = allowWritesRef.current
        ? [...AGENT_CONFIRMED_TOOLS]
        : null;
      allowWritesRef.current = false;
      setAllowWritesState(false);
      pendingRef.current = true;
      setPending(true);
      setFailure(null);
      if (appendUser) {
        setMessages((current) => [
          ...current,
          { id: createAgentId("message"), role: "user", content: question },
        ]);
        optionsRef.current.clearDraft?.();
      }

      const messageId = createAgentId("message");
      setMessages((current) => [
        ...current,
        {
          id: messageId,
          role: "agent",
          content: "",
          toolSteps: [],
          streaming: true,
          activity: t("agent.stream.connecting"),
          mode: "streaming",
        },
      ]);

      let streamed = "";
      let streamedPresentation: Record<string, unknown> | undefined;
      const updateStreaming = (
        patch:
          | Partial<AgentMessage>
          | ((message: AgentMessage) => AgentMessage),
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
          // 未勾选「允许本次写入」时不出现该字段，保持旧的只读参数形状。
          ...(confirmedTools ? { confirmedTools } : {}),
          ...(searchContext ? { searchContext } : {}),
        });
        if (requestId !== requestRef.current) {
          void bridge.agentCancel(started.runId).catch(() => undefined);
          return;
        }
        runRef.current = started.runId;
        sessionRef.current = started.sessionId;
        setSessionId(started.sessionId);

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
              streamed = "";
              const name = event.name;
              const label = toolActivity(name);
              updateStreaming((message) => ({
                ...message,
                content: "",
                activity: label,
                toolSteps: [
                  ...(message.toolSteps ?? []),
                  {
                    id: createAgentId("step"),
                    name,
                    label,
                    done: false,
                  },
                ],
              }));
            } else if (event.type === "tool" && event.phase === "end") {
              const name = event.name;
              const ok = event.ok;
              updateStreaming((message) => {
                const steps = [...(message.toolSteps ?? [])];
                for (let index = steps.length - 1; index >= 0; index -= 1) {
                  if (!steps[index].done && (!name || steps[index].name === name)) {
                    steps[index] = { ...steps[index], done: true, ok };
                    break;
                  }
                }
                return { ...message, activity: undefined, toolSteps: steps };
              });
            } else if (
              event.type === "presentation" &&
              event.presentation &&
              typeof event.presentation === "object"
            ) {
              streamedPresentation = mergePresentationRecords(
                streamedPresentation,
                event.presentation,
              );
              const nextPresentation = streamedPresentation;
              updateStreaming({ presentation: nextPresentation });
            }
          }

          if (page.done) {
            const result = page.result;
            const canonicalAnswer = result?.answer?.trim() ? result.answer : "";
            const finalText =
              result?.status === "no_answer"
                ? canonicalAnswer
                : canonicalAnswer || (streamed.trim() ? streamed : "");
            const status =
              result?.status ?? (finalText ? "answered" : "empty_reply");
            const finalPresentation =
              streamedPresentation ?? result?.presentation ?? undefined;
            updateStreaming((message) => ({
              ...message,
              content: finalText || answerText(status, null),
              citations: result?.citations ?? [],
              ...(finalPresentation ? { presentation: finalPresentation } : {}),
              status,
              steps: result?.steps,
              mode: result?.mode,
              streaming: false,
              activity: undefined,
              unavailable: isUnavailableStatus(status),
            }));
            if (optionsRef.current.isHistoryOpen?.() ?? true) {
              optionsRef.current.onRunFinished?.();
            }
            return;
          }
          await delay(AGENT_POLL_INTERVAL_MS);
        }
      } catch (askError) {
        if (requestId === requestRef.current) {
          updateStreaming((message) => ({
            ...message,
            streaming: false,
            activity: undefined,
            unavailable: true,
            content: message.content.trim() || t("agent.stream.interrupted"),
          }));
          setFailure({
            question,
            message: describeError(askError, t("agent.stream.failed")),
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
    [bridge],
  );

  return {
    messages,
    pending,
    failure,
    sessionId,
    allowWrites,
    setAllowWrites,
    ask,
    stop,
    clearFailure,
    applySession,
    startNewSession,
  };
}
