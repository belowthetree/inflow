/**
 * 记忆界面用到的纯函数：kind/status/evidence 文案、条目标题与错误文案映射。
 *
 * 数据形状仍来自 `../bridge/generated` 的 `MemoryEntrySummary`；这里只做展示
 * 映射，不新增 DTO 字段，也不把正文（`content`）带进列表。
 */
import type { MemoryEntrySummary } from "../bridge/types";
import { describeError } from "../bridge/DesktopBridge";

/** 核心 `MemoryKind` 的展示文案；未知取值原样显示。 */
const MEMORY_KIND_LABELS: Record<string, string> = {
  preference: "偏好",
  demand: "需求",
  note: "笔记",
};

/** 核心 `MemoryStatus` 的展示文案。 */
const MEMORY_STATUS_LABELS: Record<string, string> = {
  candidate: "候选",
  active: "生效",
  rejected: "已拒绝",
  archived: "已归档",
};

/** 核心 `MemoryEvidenceState` 的展示文案。 */
const MEMORY_EVIDENCE_LABELS: Record<string, string> = {
  supported: "证据充分",
  stale: "证据过期",
  missing: "证据缺失",
  quarantined: "证据隔离",
};

/** 核心 `MemoryIntent` 的展示文案；只用于没有正文时的条目标题。 */
const MEMORY_INTENT_LABELS: Record<string, string> = {
  retrieve: "检索",
  summarize: "总结",
  organize: "整理",
  track_completion: "跟踪完成",
  convert: "转换",
  capture: "收入",
  maintain: "维护",
  export: "导出",
  unknown: "未知",
};

/** `validation_error` 的 `details.field` → 字段级提示。 */
const MEMORY_VALIDATION_MESSAGES: Record<string, string> = {
  settings: "记忆设置至少需要改动一项。",
  limit: "条目数量必须是 1–100 的整数。",
  operation: "不支持的一次性确认操作。",
  action: "不支持的反馈动作。",
  confirmed_tools: "Agent 写工具不在允许名单内。",
};

function label(
  labels: Record<string, string>,
  token: string | null | undefined,
): string | null {
  const value = token?.trim();
  if (!value) {
    return null;
  }
  return labels[value] ?? value;
}

export function memoryKindLabel(kind: string): string {
  return label(MEMORY_KIND_LABELS, kind) ?? "记忆";
}

export function memoryStatusLabel(status: string): string {
  return label(MEMORY_STATUS_LABELS, status) ?? status;
}

export function memoryEvidenceLabel(evidenceState: string): string {
  return label(MEMORY_EVIDENCE_LABELS, evidenceState) ?? evidenceState;
}

/**
 * 列表里一条记忆条目的标题。
 *
 * 核心的列表投影刻意不含正文与 subject，`intent` 是唯一有语义的可读字段；
 * 没有 intent 时用 kind 作标题。标题里不出现正文、条目 id 或任何引用值。
 */
export function memoryEntryTitle(entry: MemoryEntrySummary): string {
  const kind = memoryKindLabel(entry.kind);
  const intent = label(MEMORY_INTENT_LABELS, entry.intent);
  return intent ? `${intent}${kind}` : kind;
}

function errorCode(error: unknown): string | null {
  if (typeof error !== "object" || error === null) {
    return null;
  }
  const code = (error as { code?: unknown }).code;
  return typeof code === "string" ? code : null;
}

function errorField(error: unknown): string | null {
  if (typeof error !== "object" || error === null) {
    return null;
  }
  const details = (error as { details?: unknown }).details;
  if (typeof details !== "object" || details === null) {
    return null;
  }
  const field = (details as { field?: unknown }).field;
  return typeof field === "string" ? field : null;
}

/** 稳定码是否为记忆条目版本冲突（界面据此自动重读该条）。 */
export function isMemoryRevisionConflict(error: unknown): boolean {
  return errorCode(error) === "memory_revision_conflict";
}

/**
 * 记忆相关错误的可读文案。
 *
 * 只有稳定码命中时才用固定文案；其余（含 `validation_error` 的未知字段）
 * 一律退回 `describeError`，不吞掉核心的真实错误。
 */
export function memoryErrorMessage(error: unknown, fallback: string): string {
  switch (errorCode(error)) {
    case "memory_not_found":
      return "条目不存在或已被遗忘";
    case "memory_suppressed":
      return "该主题已被遗忘";
    case "memory_invalid_ref":
      return "引用已失效";
    case "memory_cursor_expired":
      return "列表已过期，请重新加载";
    case "memory_confirmation_required":
      return "确认已过期，请重新发起";
    case "memory_revision_conflict":
      return "条目已被修改，请重新读取";
    case "validation_error": {
      const field = errorField(error);
      const fieldMessage = field
        ? MEMORY_VALIDATION_MESSAGES[field]
        : undefined;
      return fieldMessage ?? describeError(error, fallback);
    }
    default:
      return describeError(error, fallback);
  }
}
