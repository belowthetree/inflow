/**
 * 记忆界面用到的纯函数：kind/status/evidence 文案、条目标题与错误文案映射。
 *
 * 数据形状仍来自 `../bridge/generated` 的 `MemoryEntrySummary`；这里只做展示
 * 映射，不新增 DTO 字段，也不把正文（`content`）带进列表。
 */
import type { MemoryEntrySummary } from "../bridge/types";
import { describeErrorText, dynamicLabelMap, t } from "../i18n";

/** 核心 `MemoryKind` 的展示文案；未知取值原样显示。 */
const MEMORY_KIND_LABELS: Record<string, string> = dynamicLabelMap({
  preference: "memory.kind.preference",
  demand: "memory.kind.demand",
  note: "memory.kind.note",
});

/** 核心 `MemoryStatus` 的展示文案。 */
const MEMORY_STATUS_LABELS: Record<string, string> = dynamicLabelMap({
  candidate: "memory.status.candidate",
  active: "memory.status.active",
  rejected: "memory.status.rejected",
  archived: "memory.status.archived",
});

/** 核心 `MemoryEvidenceState` 的展示文案。 */
const MEMORY_EVIDENCE_LABELS: Record<string, string> = dynamicLabelMap({
  supported: "memory.evidence.supported",
  stale: "memory.evidence.stale",
  missing: "memory.evidence.missing",
  quarantined: "memory.evidence.quarantined",
});

/** 核心 `MemoryIntent` 的展示文案；只用于没有正文时的条目标题。 */
const MEMORY_INTENT_LABELS: Record<string, string> = dynamicLabelMap({
  retrieve: "memory.intent.retrieve",
  summarize: "memory.intent.summarize",
  organize: "memory.intent.organize",
  track_completion: "memory.intent.track_completion",
  convert: "memory.intent.convert",
  capture: "memory.intent.capture",
  maintain: "memory.intent.maintain",
  export: "memory.intent.export",
  unknown: "memory.intent.unknown",
});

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
  return label(MEMORY_KIND_LABELS, kind) ?? t("memory.kind.fallback");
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
  return intent ? t("memory.entryTitle", { intent, kind }) : kind;
}

function errorCode(error: unknown): string | null {
  if (typeof error !== "object" || error === null) {
    return null;
  }
  const code = (error as { code?: unknown }).code;
  return typeof code === "string" ? code : null;
}

/** 稳定码是否为记忆条目版本冲突（界面据此自动重读该条）。 */
export function isMemoryRevisionConflict(error: unknown): boolean {
  return errorCode(error) === "memory_revision_conflict";
}

/**
 * 记忆相关错误的可读文案。
 *
 * 委托统一 `describeErrorText`（开启记忆专属 `validation_error` 字段级映射），
 * 仅在稳定码或已知字段命中时使用专用文案，其余按统一错误码/回退规则展示。
 */
export function memoryErrorMessage(error: unknown, fallback: string): string {
  return describeErrorText(error, fallback, undefined, {
    includeMemoryFields: true,
  });
}
