/**
 * Agent 对话工作区的纯函数与消息形状。
 *
 * 这里只放不依赖 React 的部分：消息/失败的数据形状、ID 与轮询间隔、
 * 状态到文案的映射、历史消息到面板消息的转换与时间格式化。数据来源仍是
 * `../bridge/generated` 的 ts-rs 生成物，本文件不新增 DTO 字段。
 */
import type { AgentCitation, AgentSessionMessage } from "../bridge/types";
import { getLocale, t } from "../i18n";

/** 单次工具调用步骤，用于 Perplexity 风格思考轨迹展示。 */
export interface AgentToolStep {
  id: string;
  name: string;
  label: string;
  done: boolean;
  ok?: boolean;
}

/** 面板内一条消息；流式期间由增量事件补齐 content/activity/presentation。 */
export interface AgentMessage {
  id: string;
  role: "user" | "agent";
  content: string;
  citations?: AgentCitation[];
  presentation?: Record<string, unknown>;
  toolSteps?: AgentToolStep[];
  status?: string;
  steps?: number;
  mode?: string;
  unavailable?: boolean;
  streaming?: boolean;
  activity?: string;
}

/** 一次失败的提问；保留问题原文供“重试上一条问题”复用。 */
export interface AgentFailure {
  question: string;
  message: string;
}

/** 流式事件轮询间隔（毫秒）。 */
export const AGENT_POLL_INTERVAL_MS = 120;

/**
 * 「允许本次写入」勾选后传给 `agentStart` 的写工具白名单。
 *
 * 与核心 `WRITE_TOOLS` 一致：四个写工具之外的取值会被核心拒绝为
 * `validation_error(field=confirmed_tools)`，因此界面不提供自定义入口。
 */
export const AGENT_CONFIRMED_TOOLS: readonly string[] = [
  "info_capture",
  "info_update",
  "memory_upsert",
  "memory_feedback",
];

const UNAVAILABLE_STATUSES = new Set([
  "llm_unavailable",
  "empty_reply",
  "cancelled",
]);

/** 生成本地唯一 ID；浏览器没有 crypto.randomUUID 时退回时间戳+随机串。 */
export function createAgentId(prefix: string): string {
  const id =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return `${prefix}-${id}`;
}

/** 核心状态在没有任何回答文本时的诚实说明。 */
export function answerText(status: string, answer: string | null): string {
  if (answer?.trim()) {
    return answer;
  }
  switch (status) {
    case "llm_unavailable":
      return t("agentText.status.llm_unavailable");
    case "empty_reply":
      return t("agentText.status.empty_reply");
    case "no_answer":
      return t("agentText.status.no_answer");
    case "max_steps":
      return t("agentText.status.max_steps");
    case "cancelled":
      return t("agentText.status.cancelled");
    default:
      return t("agentText.status.default");
  }
}

/** 工具事件对应的进度文案。 */
export function toolActivity(name: string): string {
  switch (name) {
    case "info_search":
      return t("agentText.tool.info_search");
    case "info_ask":
      return t("agentText.tool.info_ask");
    case "info_entity_search":
      return t("agentText.tool.info_entity_search");
    case "info_categories":
      return t("agentText.tool.info_categories");
    case "info_narratives_for_item":
      return t("agentText.tool.info_narratives_for_item");
    case "info_relations_for_item":
      return t("agentText.tool.info_relations_for_item");
    case "info_folder_entries":
      return t("agentText.tool.info_folder_entries");
    case "info_view_image":
      return t("agentText.tool.info_view_image");
    case "ui_present":
      return t("agentText.tool.ui_present");
    case "memory_upsert":
      // 写工具的参数里可能有标题与正文：这里只按工具名给固定文案。
      return t("agentText.tool.memory_upsert");
    case "memory_feedback":
      return t("agentText.tool.memory_feedback");
    default:
      return t("agentText.tool.default", { name });
  }
}

/** 让出事件循环；清理逻辑只认 request 序号，不依赖这个延迟被取消。 */
export function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    window.setTimeout(resolve, ms);
  });
}

/** 把这些状态视为“没有可用回答”，界面据此显示不可用样式。 */
export function isUnavailableStatus(status: string): boolean {
  return UNAVAILABLE_STATUSES.has(status);
}

/** 把持久化的历史消息还原成面板消息。 */
export function historyMessage(message: AgentSessionMessage): AgentMessage {
  if (message.role === "user") {
    return { id: message.id, role: "user", content: message.content };
  }
  const status = message.status ?? (message.content ? "answered" : "");
  return {
    id: message.id,
    role: "agent",
    content: message.content || answerText(status, null),
    citations: message.citations,
    ...(message.presentation ? { presentation: message.presentation } : {}),
    status,
    steps: message.steps ?? undefined,
    mode: message.mode ?? undefined,
    unavailable: isUnavailableStatus(status),
  };
}

/** 历史列表里的会话时间；无效时间返回空串而不是 “Invalid Date”。 */
export function formatSessionTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  return date.toLocaleString(getLocale(), {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}
