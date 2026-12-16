import type { BackgroundJob, JobStatus } from "../bridge/types";
import { isActiveJob } from "../hooks/useJobs";
import { dynamicLabelMap, t } from "../i18n";

/** 聚合卡片上按任务类型折叠的徽标状态：failed > active > succeeded > cancelled。 */
export type ChipStatus = "failed" | "active" | "succeeded" | "cancelled";

export interface JobTypeChip {
  type: string;
  label: string;
  count: number;
  status: ChipStatus;
}

/** 同一 item 的任务聚合；itemId 为空的维护任务每个 job 单独成组。 */
export interface JobGroup {
  key: string;
  itemId: string | null;
  title: string;
  /** 组内任务，按 updatedAt 倒序、再按 id 倒序。 */
  jobs: BackgroundJob[];
  status: JobStatus;
  statusLabel: string;
  progress: number;
  attempts: number;
  maxAttempts: number;
  updatedAt: string;
  /** 最新一个带 errorCode 的任务，用于卡片错误摘要。 */
  errorJob: BackgroundJob | null;
  failedCount: number;
  activeJobs: BackgroundJob[];
  retryJobs: BackgroundJob[];
  chips: JobTypeChip[];
}

/** 聚合状态优先级：running > queued > retry_wait > failed > cancelled > succeeded。 */
const GROUP_STATUS_PRIORITY: JobStatus[] = [
  "running",
  "queued",
  "retry_wait",
  "failed",
  "cancelled",
  "succeeded",
];

/** 聚合卡片的状态文案；running 用“进行中”，不复用单任务的“解析中”。 */
const GROUP_STATUS_LABELS: Record<JobStatus, string> = dynamicLabelMap({
  queued: "jobStatus.queued",
  running: "jobStatus.runningGroup",
  retry_wait: "jobStatus.retry_wait",
  succeeded: "jobStatus.succeeded",
  failed: "jobStatus.failed",
  cancelled: "jobStatus.cancelled",
});

const CHIP_STATUS_RANK: Record<ChipStatus, number> = {
  failed: 4,
  active: 3,
  succeeded: 2,
  cancelled: 1,
};

/** 类型徽标固定顺序；其余类型按字母排序。 */
const JOB_TYPE_ORDER = [
  "fetch_webpage",
  "parse_document",
  "analyze_folder",
  "embed_document",
  "process_pipeline",
];

/** 类型徽标短标签；未知类型原样显示 `type`。 */
const JOB_TYPE_CHIP_LABELS: Record<string, string> = dynamicLabelMap({
  fetch_webpage: "jobType.chip.fetch_webpage",
  parse_document: "jobType.chip.parse_document",
  analyze_folder: "jobType.chip.analyze_folder",
  embed_document: "jobType.chip.embed_document",
  process_pipeline: "jobType.chip.process_pipeline",
  memory_bootstrap: "jobType.chip.memory",
  memory_rebuild: "jobType.chip.memory",
  memory_verify: "jobType.chip.memory",
  memory_cleanup: "jobType.chip.memory",
  other: "jobType.chip.other",
});

/** 无 itemTitle 时用类型名称做组标题。 */
const JOB_TYPE_LABELS: Record<string, string> = dynamicLabelMap({
  fetch_webpage: "jobType.full.fetch_webpage",
  parse_document: "jobType.full.parse_document",
  analyze_folder: "jobType.full.analyze_folder",
  embed_document: "jobType.full.embed_document",
  process_pipeline: "jobType.full.process_pipeline",
  memory_bootstrap: "jobType.full.memory",
  memory_rebuild: "jobType.full.memory",
  memory_verify: "jobType.full.memory",
  memory_cleanup: "jobType.full.memory",
  other: "jobType.full.other",
});

export function jobTypeLabel(type: string): string {
  return JOB_TYPE_LABELS[type] ?? type;
}

export function jobTypeChipLabel(type: string): string {
  return JOB_TYPE_CHIP_LABELS[type] ?? type;
}

export function compareJobsByUpdatedAt(
  left: BackgroundJob,
  right: BackgroundJob,
): number {
  const leftTime = Date.parse(left.updatedAt) || 0;
  const rightTime = Date.parse(right.updatedAt) || 0;
  if (leftTime !== rightTime) {
    return rightTime - leftTime;
  }
  return right.id.localeCompare(left.id);
}

export function chipStatus(job: BackgroundJob): ChipStatus {
  if (job.status === "failed") {
    return "failed";
  }
  if (isActiveJob(job)) {
    return "active";
  }
  if (job.status === "succeeded") {
    return "succeeded";
  }
  return "cancelled";
}

export function buildTypeChips(jobs: BackgroundJob[]): JobTypeChip[] {
  const chips = new Map<string, JobTypeChip>();
  for (const job of jobs) {
    const type = job.type || "other";
    const status = chipStatus(job);
    const existing = chips.get(type);
    if (!existing) {
      chips.set(type, {
        type,
        label: jobTypeChipLabel(type),
        count: 1,
        status,
      });
      continue;
    }
    existing.count += 1;
    if (CHIP_STATUS_RANK[status] > CHIP_STATUS_RANK[existing.status]) {
      existing.status = status;
    }
  }
  return [...chips.values()].sort((left, right) => {
    const leftIndex = JOB_TYPE_ORDER.indexOf(left.type);
    const rightIndex = JOB_TYPE_ORDER.indexOf(right.type);
    if (leftIndex !== -1 || rightIndex !== -1) {
      if (leftIndex === -1) {
        return 1;
      }
      if (rightIndex === -1) {
        return -1;
      }
      return leftIndex - rightIndex;
    }
    return left.type.localeCompare(right.type);
  });
}

export function groupStatus(jobs: BackgroundJob[]): JobStatus {
  for (const status of GROUP_STATUS_PRIORITY) {
    if (jobs.some((job) => job.status === status)) {
      return status;
    }
  }
  return "succeeded";
}

export function groupTitle(jobs: BackgroundJob[]): string {
  const titled = jobs.find(
    (job) => job.itemTitle && job.itemTitle.trim().length > 0,
  );
  if (titled?.itemTitle) {
    return titled.itemTitle;
  }
  const type = jobs[0]?.type?.trim();
  return type ? jobTypeLabel(type) : t("jobType.backgroundFallback");
}

/**
 * 按 item 聚合任务：同一信息（itemId 非空）的解析、嵌入与流水线任务合成一张
 * 卡片；记忆维护等 itemId 为空的全局任务每个 job 单独成组，避免互相掩盖状态。
 */
export function buildJobGroups(jobs: BackgroundJob[]): JobGroup[] {
  const buckets = new Map<string, BackgroundJob[]>();
  for (const job of jobs) {
    const key = job.itemId ? `item:${job.itemId}` : `job:${job.id}`;
    const bucket = buckets.get(key);
    if (bucket) {
      bucket.push(job);
    } else {
      buckets.set(key, [job]);
    }
  }

  const groups: JobGroup[] = [];
  for (const [key, bucket] of buckets) {
    const sorted = [...bucket].sort(compareJobsByUpdatedAt);
    const latest = sorted[0];
    const status = groupStatus(sorted);
    groups.push({
      key,
      itemId: latest.itemId ? latest.itemId : null,
      title: groupTitle(sorted),
      jobs: sorted,
      status,
      statusLabel: GROUP_STATUS_LABELS[status],
      progress: Math.round(
        sorted.reduce((sum, job) => sum + job.progress, 0) / sorted.length,
      ),
      attempts: Math.max(...sorted.map((job) => job.attempts)),
      maxAttempts: Math.max(...sorted.map((job) => job.maxAttempts)),
      updatedAt: latest.updatedAt,
      errorJob: sorted.find((job) => job.errorCode) ?? null,
      failedCount: sorted.filter((job) => job.status === "failed").length,
      activeJobs: sorted.filter(isActiveJob),
      retryJobs: sorted.filter(
        (job) => job.status === "failed" || job.status === "cancelled",
      ),
      chips: buildTypeChips(sorted),
    });
  }

  groups.sort((left, right) => {
    const leftTime = Date.parse(left.updatedAt) || 0;
    const rightTime = Date.parse(right.updatedAt) || 0;
    if (leftTime !== rightTime) {
      return rightTime - leftTime;
    }
    return left.key.localeCompare(right.key);
  });
  return groups;
}
