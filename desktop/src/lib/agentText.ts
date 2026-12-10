/**
 * Agent 对话工作区的纯函数与消息形状。
 *
 * 这里只放不依赖 React 的部分：消息/失败的数据形状、ID 与轮询间隔、
 * 状态到文案的映射、历史消息到面板消息的转换与时间格式化。数据来源仍是
 * `../bridge/generated` 的 ts-rs 生成物，本文件不新增 DTO 字段。
 */
import type { AgentCitation, AgentSessionMessage } from "../bridge/types";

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
      return "模型当前不可用。请检查设置中的提供商与 API Key 后重试。";
    case "empty_reply":
      return "模型没有返回可显示的回答，请稍后重试。";
    case "no_answer":
      return "当前信息库没有足够的依据回答这个问题。";
    case "max_steps":
      return "本次检索步骤已达上限，暂未生成完整回答，请尝试细化问题或重试。";
    case "cancelled":
      return "已停止生成。";
    default:
      return "Agent 本次没有返回答案，请重试。";
  }
}

/** 工具事件对应的进度文案。 */
export function toolActivity(name: string): string {
  switch (name) {
    case "info_search":
      return "正在检索本地信息…";
    case "info_ask":
      return "正在整理引用与回答…";
    case "info_entity_search":
      return "正在按分类/标签拓展语义关联…";
    case "info_categories":
      return "正在读取信息库分类概览…";
    case "info_narratives_for_item":
      return "正在查找相关叙事脉络…";
    case "info_relations_for_item":
      return "正在追踪条目关联关系…";
    case "info_folder_entries":
      return "正在浏览文件夹子项…";
    case "info_view_image":
      return "正在查看图片预览…";
    case "ui_present":
      return "正在编排结构化推荐视图…";
    case "memory_upsert":
      // 写工具的参数里可能有标题与正文：这里只按工具名给固定文案。
      return "正在写入记忆条目…";
    case "memory_feedback":
      return "正在确认记忆条目…";
    default:
      return `正在调用 ${name}…`;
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
  return date.toLocaleString("zh-CN", {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}
