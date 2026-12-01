import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type {
  BackgroundJob,
  JobCounts,
  JobDetails,
  JobStatus,
  NarrativeSummary,
} from "../bridge/types";
import { JOB_STATUS_LABELS } from "../bridge/types";
import type { JobsState } from "../hooks/useJobs";
import { isActiveJob } from "../hooks/useJobs";
import { formatDateTime } from "../lib/format";
import { ErrorNotice } from "./ErrorNotice";
import { JobDetailsPanel } from "./JobDetailsPanel";
import type { JobDetailsState } from "./JobDetailsPanel";

type TaskFilter = "active" | "failed" | "all";

interface TaskCenterProps {
  open: boolean;
  jobs: BackgroundJob[];
  counts: JobCounts;
  state: JobsState;
  error: string | null;
  onClose: () => void;
  onRefresh: () => void;
  onRetry: (jobId: string) => Promise<void>;
  onCancel: (jobId: string) => Promise<void>;
  onOpenItem: (itemId: string) => void;
  /** 只读取一个任务的详情；不重试任务、不执行模型。 */
  onLoadDetails: (jobId: string) => Promise<JobDetails>;
  /** 只读取一个条目的叙事摘要；不重建叙事、不调用模型。 */
  onLoadNarratives: (itemId: string) => Promise<NarrativeSummary[]>;
}

/** 聚合卡片上按任务类型折叠的徽标状态：failed > active > succeeded > cancelled。 */
type ChipStatus = "failed" | "active" | "succeeded" | "cancelled";

interface JobTypeChip {
  type: string;
  label: string;
  count: number;
  status: ChipStatus;
}

/** 同一 item 的任务聚合；itemId 为空的维护任务每个 job 单独成组。 */
interface JobGroup {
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

interface DetailView {
  state: JobDetailsState;
  details: JobDetails | null;
  error: string | null;
}

interface DetailsModal {
  groupKey: string;
  selectedJobId: string;
  /** 按 jobId 缓存已读取的详情；切换任务命中缓存时不再请求。 */
  cache: Record<string, DetailView>;
}

type NarrativeLoadState = "loading" | "ready" | "error";

/** 模态窗所属条目的叙事读取结果；与选中任务无关。 */
interface NarrativesView {
  itemId: string;
  state: NarrativeLoadState;
  narratives: NarrativeSummary[];
  error: string | null;
}

const FILTERS: { id: TaskFilter; label: string }[] = [
  { id: "active", label: "进行中" },
  { id: "failed", label: "失败" },
  { id: "all", label: "全部" },
];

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
const GROUP_STATUS_LABELS: Record<JobStatus, string> = {
  queued: "排队中",
  running: "进行中",
  retry_wait: "等待重试",
  succeeded: "已完成",
  failed: "失败",
  cancelled: "已取消",
};

const CHIP_STATUS_RANK: Record<ChipStatus, number> = {
  failed: 4,
  active: 3,
  succeeded: 2,
  cancelled: 1,
};

/** 类型徽标固定顺序；其余类型按字母排序。 */
const JOB_TYPE_ORDER = [
  "parse_document",
  "embed_document",
  "process_pipeline",
];

/** 类型徽标短标签；未知类型原样显示 `type`。 */
const JOB_TYPE_CHIP_LABELS: Record<string, string> = {
  parse_document: "解析",
  embed_document: "嵌入",
  process_pipeline: "流水线",
  memory_bootstrap: "记忆维护",
  memory_rebuild: "记忆维护",
  memory_verify: "记忆维护",
  memory_cleanup: "记忆维护",
  other: "其他",
};

/** 无 itemTitle 时用类型中文名做组标题。 */
const JOB_TYPE_LABELS: Record<string, string> = {
  parse_document: "解析文档",
  embed_document: "嵌入文档",
  process_pipeline: "流水线处理",
  memory_bootstrap: "记忆维护",
  memory_rebuild: "记忆维护",
  memory_verify: "记忆维护",
  memory_cleanup: "记忆维护",
  other: "其他",
};

function jobTypeLabel(type: string): string {
  return JOB_TYPE_LABELS[type] ?? type;
}

function jobTypeChipLabel(type: string): string {
  return JOB_TYPE_CHIP_LABELS[type] ?? type;
}

/** 单个任务在模态窗中的状态文案；运行中不区分解析/嵌入/流水线。 */
function jobStatusLabel(job: BackgroundJob): string {
  return job.status === "running" ? "进行中" : JOB_STATUS_LABELS[job.status];
}

interface NarrativeSectionProps {
  itemId: string | null;
  view: NarrativesView | null;
  onRetry: () => void;
}

/**
 * 模态窗右侧顶部的叙事区：展示该条目的全部叙事摘要，与当前选中的任务无关。
 *
 * 只渲染摘要字段（标题、用途、状态、成员数），不渲染叙事正文，也不提供
 * 重建入口；读取失败只重试叙事，不重试任务。
 */
function NarrativeSection({ itemId, view, onRetry }: NarrativeSectionProps) {
  if (!itemId) {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <p className="task-narratives-empty">
          该任务不属于信息条目，没有叙事。
        </p>
      </section>
    );
  }

  if (!view || view.state === "loading") {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <p className="settings-loading" role="status">
          正在读取该条目的叙事…
        </p>
      </section>
    );
  }

  if (view.state === "error") {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <ErrorNotice
          compact
          message={view.error ?? "无法读取该条目的叙事。"}
          onRetry={onRetry}
        />
      </section>
    );
  }

  if (view.narratives.length === 0) {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <p className="task-narratives-empty">
          该条目还没有叙事：需要允许云端、配置可用的流水线模型，并重跑流水线。
        </p>
      </section>
    );
  }

  return (
    <section className="task-narratives" aria-label="叙事">
      <h5>叙事（{view.narratives.length}）</h5>
      <ul className="task-narrative-list">
        {view.narratives.map((narrative) => (
          <li key={narrative.id} className="task-narrative">
            <div className="task-narrative-head">
              <strong>{narrative.title}</strong>
              <span className="task-narrative-status">{narrative.status}</span>
            </div>
            {narrative.purpose ? (
              <p className="task-narrative-purpose" title={narrative.purpose}>
                {narrative.purpose}
              </p>
            ) : null}
            <span className="task-narrative-meta">
              {narrative.itemIds.length} 个条目
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

function compareJobsByUpdatedAt(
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

function chipStatus(job: BackgroundJob): ChipStatus {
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

function buildTypeChips(jobs: BackgroundJob[]): JobTypeChip[] {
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

function groupStatus(jobs: BackgroundJob[]): JobStatus {
  for (const status of GROUP_STATUS_PRIORITY) {
    if (jobs.some((job) => job.status === status)) {
      return status;
    }
  }
  return "succeeded";
}

function groupTitle(jobs: BackgroundJob[]): string {
  const titled = jobs.find(
    (job) => job.itemTitle && job.itemTitle.trim().length > 0,
  );
  if (titled?.itemTitle) {
    return titled.itemTitle;
  }
  const type = jobs[0]?.type?.trim();
  return type ? jobTypeLabel(type) : "后台任务";
}

/**
 * 按 item 聚合任务：同一信息（itemId 非空）的解析、嵌入与流水线任务合成一张
 * 卡片；记忆维护等 itemId 为空的全局任务每个 job 单独成组，避免互相掩盖状态。
 */
function buildJobGroups(jobs: BackgroundJob[]): JobGroup[] {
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

/**
 * 后台任务中心：按信息聚合解析/嵌入/流水线任务，展示聚合进度与状态，
 * 并提供取消、重试、定位条目，以及展示该信息全部任务详情的模态窗。
 *
 * 任务状态来自核心的持久化队列，桌面端只负责展示和发起操作；刷新由
 * `useJobs` 轮询完成，因此 Worker 在后台完成解析后这里会自动更新。
 */
export function TaskCenter({
  open,
  jobs,
  counts,
  state,
  error,
  onClose,
  onRefresh,
  onRetry,
  onCancel,
  onOpenItem,
  onLoadDetails,
  onLoadNarratives,
}: TaskCenterProps) {
  const [filter, setFilter] = useState<TaskFilter>("active");
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [modal, setModal] = useState<DetailsModal | null>(null);
  const [narratives, setNarratives] = useState<NarrativesView | null>(null);
  const modalRef = useRef<DetailsModal | null>(null);
  const detailRequestRef = useRef(0);
  const activeDetailJobRef = useRef<string | null>(null);
  const narrativeRequestRef = useRef(0);
  const activeNarrativeItemRef = useRef<string | null>(null);
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);
  const returnFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    modalRef.current = modal;
  }, [modal]);

  const groups = useMemo(() => buildJobGroups(jobs), [jobs]);
  const activeGroups = useMemo(
    () => groups.filter((group) => group.activeJobs.length > 0),
    [groups],
  );
  const failedGroups = useMemo(
    () => groups.filter((group) => group.retryJobs.length > 0),
    [groups],
  );

  const closeModal = useCallback(() => {
    // 递增请求序号，关闭后迟到的详情与叙事响应一律丢弃。
    detailRequestRef.current += 1;
    activeDetailJobRef.current = null;
    narrativeRequestRef.current += 1;
    activeNarrativeItemRef.current = null;
    setNarratives(null);
    modalRef.current = null;
    setModal(null);
    const target = returnFocusRef.current;
    returnFocusRef.current = null;
    if (target?.isConnected) {
      target.focus();
    }
  }, []);

  const loadNarratives = useCallback(
    async (itemId: string) => {
      const requestId = ++narrativeRequestRef.current;
      activeNarrativeItemRef.current = itemId;
      setNarratives({ itemId, state: "loading", narratives: [], error: null });
      try {
        const list = await onLoadNarratives(itemId);
        // 关闭模态窗、组消失或切换到其他条目后，迟到响应不得写入。
        if (
          requestId !== narrativeRequestRef.current ||
          activeNarrativeItemRef.current !== itemId
        ) {
          return;
        }
        setNarratives({ itemId, state: "ready", narratives: list, error: null });
      } catch (narrativeError) {
        if (
          requestId !== narrativeRequestRef.current ||
          activeNarrativeItemRef.current !== itemId
        ) {
          return;
        }
        setNarratives({
          itemId,
          state: "error",
          narratives: [],
          error: describeError(narrativeError, "无法读取该条目的叙事。"),
        });
      }
    },
    [onLoadNarratives],
  );

  const loadJobDetails = useCallback(
    async (jobId: string, options: { force?: boolean } = {}) => {
      const cached = modalRef.current?.cache[jobId];
      if (
        !options.force &&
        cached &&
        (cached.state === "ready" || cached.state === "error")
      ) {
        return;
      }
      const requestId = ++detailRequestRef.current;
      setModal((current) =>
        current
          ? {
              ...current,
              cache: {
                ...current.cache,
                [jobId]: {
                  state: "loading",
                  details: current.cache[jobId]?.details ?? null,
                  error: null,
                },
              },
            }
          : current,
      );
      try {
        const details = await onLoadDetails(jobId);
        // 切换任务或关闭模态窗后，迟到响应不得写入。
        if (
          requestId !== detailRequestRef.current ||
          activeDetailJobRef.current !== jobId
        ) {
          return;
        }
        setModal((current) =>
          current
            ? {
                ...current,
                cache: {
                  ...current.cache,
                  [jobId]: { state: "ready", details, error: null },
                },
              }
            : current,
        );
      } catch (detailError) {
        if (
          requestId !== detailRequestRef.current ||
          activeDetailJobRef.current !== jobId
        ) {
          return;
        }
        setModal((current) =>
          current
            ? {
                ...current,
                cache: {
                  ...current.cache,
                  [jobId]: {
                    state: "error",
                    details: null,
                    error: describeError(detailError, "无法读取任务详情。"),
                  },
                },
              }
            : current,
        );
      }
    },
    [onLoadDetails],
  );

  const openDetails = (group: JobGroup, trigger: HTMLElement) => {
    const latest = group.jobs[0];
    if (!latest) {
      return;
    }
    returnFocusRef.current = trigger;
    activeDetailJobRef.current = latest.id;
    const next: DetailsModal = {
      groupKey: group.key,
      selectedJobId: latest.id,
      cache: {},
    };
    modalRef.current = next;
    setModal(next);
    void loadJobDetails(latest.id);

    // 叙事属于条目而不是任务：模态窗打开时按 itemId 读取一次，切换任务不再请求。
    const itemId = group.itemId;
    activeNarrativeItemRef.current = itemId;
    setNarratives(null);
    if (itemId) {
      void loadNarratives(itemId);
    }
  };

  const selectJob = (jobId: string) => {
    const current = modalRef.current;
    if (!current || current.selectedJobId === jobId) {
      return;
    }
    const cached = current.cache[jobId];
    activeDetailJobRef.current = jobId;
    const next: DetailsModal = {
      ...current,
      selectedJobId: jobId,
      cache: current.cache,
    };
    modalRef.current = next;
    setModal(next);
    if (!cached || cached.state === "loading") {
      void loadJobDetails(jobId);
    }
  };

  useEffect(() => {
    if (!open) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      // 模态窗打开时先关模态窗，任务中心保持打开；再次 Escape 才关中心。
      if (modalRef.current) {
        closeModal();
        return;
      }
      onClose();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [closeModal, onClose, open]);

  useEffect(() => {
    if (!open) {
      // 关闭任务中心后丢弃详情与叙事，避免下次打开时看到旧任务或旧错误。
      detailRequestRef.current += 1;
      activeDetailJobRef.current = null;
      narrativeRequestRef.current += 1;
      activeNarrativeItemRef.current = null;
      modalRef.current = null;
      setModal(null);
      setNarratives(null);
    }
  }, [open]);

  const modalGroupKey = modal?.groupKey ?? null;

  useEffect(() => {
    if (!modalGroupKey) {
      return;
    }
    // 组（条目）已从任务列表消失时关闭模态窗，避免展示过期数据。
    if (!groups.some((group) => group.key === modalGroupKey)) {
      closeModal();
    }
  }, [closeModal, groups, modalGroupKey]);

  useEffect(() => {
    if (modalGroupKey) {
      closeButtonRef.current?.focus();
    }
  }, [modalGroupKey]);

  const visibleGroups = useMemo(() => {
    if (filter === "active") {
      return groups.filter((group) => group.activeJobs.length > 0);
    }
    if (filter === "failed") {
      return groups.filter((group) => group.retryJobs.length > 0);
    }
    return groups;
  }, [filter, groups]);

  if (!open) {
    return null;
  }

  /**
   * 批量操作按 updatedAt 顺序依次执行；任一操作 reject 就停止后续任务，
   * 交给父层（`useJobs`）的错误处理，这里只保证 pending 状态复位。
   */
  const runGroupAction = (
    groupKey: string,
    targets: BackgroundJob[],
    action: (jobId: string) => Promise<void>,
  ) => {
    if (targets.length === 0) {
      return;
    }
    setPendingKey(groupKey);
    void (async () => {
      try {
        for (const target of targets) {
          await action(target.id);
        }
      } catch {
        // 具体错误由父层 `useJobs` 写入 error；这里只保证 pending 复位，
        // 并避免批量操作产生未处理的 Promise rejection。
      } finally {
        setPendingKey(null);
      }
    })();
  };

  const modalGroup = modal
    ? groups.find((group) => group.key === modal.groupKey) ?? null
    : null;
  const selectedJobId = modal?.selectedJobId ?? null;
  const selectedDetail: DetailView | null =
    (selectedJobId ? modal?.cache[selectedJobId] : undefined) ?? null;

  return (
    <div
      className="task-center-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <aside
        className="task-center"
        role="dialog"
        aria-modal="true"
        aria-labelledby="task-center-title"
        aria-hidden={modalGroup ? true : undefined}
      >
        <header className="task-center-header">
          <div>
            <h2 id="task-center-title">任务中心</h2>
            <p>
              {activeGroups.length > 0
                ? `${activeGroups.length} 个条目正在后台处理`
                : "后台任务均已处理完毕"}
            </p>
          </div>
          <div className="task-center-header-actions">
            <button
              type="button"
              className="text-button"
              onClick={onRefresh}
              title="立即刷新任务列表"
            >
              刷新
            </button>
            <button
              type="button"
              className="task-center-close"
              aria-label="关闭任务中心"
              title="关闭"
              onClick={onClose}
            >
              ×
            </button>
          </div>
        </header>

        <div
          className="task-counts"
          aria-label="任务统计（按任务计）"
          title="按任务计的状态统计；同一条目的解析、嵌入与流水线任务会合并为一张卡片"
        >
          <span>
            排队 <strong>{counts.queued}</strong>
          </span>
          <span>
            进行中 <strong>{counts.running}</strong>
          </span>
          <span>
            待重试 <strong>{counts.retry_wait}</strong>
          </span>
          <span>
            失败 <strong>{counts.failed}</strong>
          </span>
          <span>
            完成 <strong>{counts.succeeded}</strong>
          </span>
        </div>

        <div className="task-filters" role="tablist" aria-label="任务筛选">
          {FILTERS.map((item) => {
            const count =
              item.id === "active"
                ? activeGroups.length
                : item.id === "failed"
                  ? failedGroups.length
                  : 0;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={filter === item.id}
                className={`task-filter${filter === item.id ? " is-active" : ""}`}
                onClick={() => setFilter(item.id)}
              >
                {item.label}
                {count > 0 ? (
                  <span className="task-filter-count">{count}</span>
                ) : null}
              </button>
            );
          })}
        </div>

        {error ? (
          <ErrorNotice compact message={error} onRetry={onRefresh} />
        ) : null}

        <div className="task-list" aria-live="polite">
          {state === "loading" && jobs.length === 0 ? (
            <p className="task-empty">正在读取任务…</p>
          ) : null}
          {state !== "loading" && visibleGroups.length === 0 ? (
            <p className="task-empty">
              {filter === "active"
                ? "当前没有进行中的信息处理任务。拖入文件后，解析进度会显示在这里。"
                : filter === "failed"
                  ? "没有失败或已取消的任务。"
                  : "还没有后台任务。"}
            </p>
          ) : null}

          {visibleGroups.map((group) => {
            const pending = pendingKey === group.key;
            const itemId = group.itemId;
            return (
              <article
                key={group.key}
                className={`task-row task-row-${group.status}`}
                data-testid="task-row"
              >
                <div className="task-row-head">
                  <span className={`task-status task-status-${group.status}`}>
                    {group.statusLabel}
                  </span>
                  <span className="task-progress-label">
                    {group.progress}%
                  </span>
                </div>
                <h3>{group.title}</h3>
                <div className="task-type-chips" aria-label="任务类型">
                  {group.chips.map((chip) => (
                    <span
                      key={chip.type}
                      className={`task-type-chip task-type-chip-${chip.status}`}
                    >
                      {chip.label}
                      {chip.count > 1 ? (
                        <span className="task-type-chip-count">
                          ×{chip.count}
                        </span>
                      ) : null}
                    </span>
                  ))}
                </div>
                <div
                  className="task-progress"
                  role="progressbar"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={group.progress}
                  aria-label="任务进度"
                >
                  <span style={{ width: `${group.progress}%` }} />
                </div>
                <p className="task-meta">
                  <span>{group.jobs.length} 个任务</span>
                  <span>
                    尝试 {group.attempts}/{group.maxAttempts}
                  </span>
                  <span>更新于 {formatDateTime(group.updatedAt)}</span>
                </p>
                {group.errorJob ? (
                  <div className="task-error" role="alert">
                    <code>{group.errorJob.errorCode}</code>
                    <span>
                      {group.errorJob.errorMessage ?? "任务失败，没有更多信息。"}
                    </span>
                    {group.failedCount > 1 ? (
                      <span className="task-error-more">
                        等 {group.failedCount} 个失败任务，详情查看全部
                      </span>
                    ) : null}
                  </div>
                ) : null}
                <div className="task-actions">
                  {itemId ? (
                    <button
                      type="button"
                      className="text-button"
                      onClick={() => onOpenItem(itemId)}
                    >
                      查看条目
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="text-button"
                    onClick={(event) => openDetails(group, event.currentTarget)}
                  >
                    详情
                  </button>
                  {group.activeJobs.length > 0 ? (
                    <button
                      type="button"
                      className="text-button"
                      disabled={pending}
                      title={`取消该信息 ${group.activeJobs.length} 个进行中任务`}
                      onClick={() =>
                        runGroupAction(group.key, group.activeJobs, onCancel)
                      }
                    >
                      取消
                    </button>
                  ) : null}
                  {group.retryJobs.length > 0 ? (
                    <button
                      type="button"
                      className="text-button text-button-strong"
                      disabled={pending}
                      onClick={() =>
                        runGroupAction(group.key, group.retryJobs, onRetry)
                      }
                    >
                      重试
                    </button>
                  ) : null}
                </div>
              </article>
            );
          })}
        </div>

        <footer className="task-center-footer">
          <span>任务由本地核心持久化，关闭窗口不会丢失</span>
          <span>开启文件解析后自动刷新</span>
          <span>
            同一条目的解析、嵌入与流水线任务已合并为一张卡片；上方统计按任务计。
          </span>
        </footer>
      </aside>

      {modalGroup ? (
        <div
          className="task-details-backdrop"
          data-testid="task-details-backdrop"
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) {
              closeModal();
            }
          }}
        >
          <div
            className="task-details-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="task-details-title"
          >
            <header className="task-details-header">
              <div>
                <h3 id="task-details-title">任务详情 · {modalGroup.title}</h3>
                <p>
                  {modalGroup.jobs.length} 个任务，点选左侧任务查看该任务的阶段与日志。
                </p>
              </div>
              <button
                ref={closeButtonRef}
                type="button"
                className="task-details-close"
                aria-label="关闭任务详情"
                title="关闭"
                onClick={closeModal}
              >
                ×
              </button>
            </header>

            <div className="task-details-body">
              <nav className="task-details-jobs" aria-label="该信息的全部任务">
                {modalGroup.jobs.map((job) => {
                  const selected = job.id === selectedJobId;
                  return (
                    <button
                      key={job.id}
                      type="button"
                      className={`task-details-job${selected ? " is-selected" : ""}`}
                      aria-pressed={selected}
                      onClick={() => selectJob(job.id)}
                    >
                      <span className="task-details-job-head">
                        <span className="task-details-job-type">
                          {jobTypeLabel(job.type)}
                        </span>
                        <span
                          className={`task-status task-status-${job.status}`}
                        >
                          {jobStatusLabel(job)}
                        </span>
                      </span>
                      <span className="task-details-job-meta">
                        尝试 {job.attempts}/{job.maxAttempts} ·{" "}
                        {formatDateTime(job.updatedAt)}
                      </span>
                    </button>
                  );
                })}
              </nav>

              <div className="task-details-panel">
                <NarrativeSection
                  itemId={modalGroup.itemId}
                  view={narratives}
                  onRetry={() => {
                    if (modalGroup.itemId) {
                      void loadNarratives(modalGroup.itemId);
                    }
                  }}
                />
                <JobDetailsPanel
                  details={selectedDetail?.details ?? null}
                  state={selectedDetail?.state ?? "loading"}
                  error={selectedDetail?.error ?? null}
                  onRetry={() => {
                    if (selectedJobId) {
                      void loadJobDetails(selectedJobId, { force: true });
                    }
                  }}
                />
              </div>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
