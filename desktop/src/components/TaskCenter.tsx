import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { BackgroundJob, JobCounts, JobDetails } from "../bridge/types";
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
  /** 只读取一张卡片的详情；不重试任务、不执行模型。 */
  onLoadDetails: (jobId: string) => Promise<JobDetails>;
}

interface DetailView {
  jobId: string;
  state: JobDetailsState;
  details: JobDetails | null;
  error: string | null;
}

const FILTERS: { id: TaskFilter; label: string }[] = [
  { id: "active", label: "进行中" },
  { id: "failed", label: "失败" },
  { id: "all", label: "全部" },
];

/**
 * 后台任务中心：展示解析进度、失败原因，并提供取消、重试与定位条目。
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
}: TaskCenterProps) {
  const [filter, setFilter] = useState<TaskFilter>("active");
  const [pendingId, setPendingId] = useState<string | null>(null);
  const [detail, setDetail] = useState<DetailView | null>(null);
  const detailRequestRef = useRef(0);

  useEffect(() => {
    if (!open) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose, open]);

  useEffect(() => {
    if (!open) {
      // 关闭任务中心后丢弃详情，避免下次打开时看到旧任务或旧错误。
      detailRequestRef.current += 1;
      setDetail(null);
    }
  }, [open]);

  const loadDetails = useCallback(
    async (jobId: string) => {
      const requestId = ++detailRequestRef.current;
      setDetail({ jobId, state: "loading", details: null, error: null });
      try {
        const next = await onLoadDetails(jobId);
        if (requestId !== detailRequestRef.current) {
          return;
        }
        setDetail({ jobId, state: "ready", details: next, error: null });
      } catch (detailError) {
        if (requestId !== detailRequestRef.current) {
          return;
        }
        setDetail({
          jobId,
          state: "error",
          details: null,
          error: describeError(detailError, "无法读取任务详情。"),
        });
      }
    },
    [onLoadDetails],
  );

  const toggleDetails = (jobId: string) => {
    if (detail?.jobId === jobId) {
      detailRequestRef.current += 1;
      setDetail(null);
      return;
    }
    void loadDetails(jobId);
  };

  const activeCount = counts.queued + counts.running + counts.retry_wait;
  const visibleJobs = useMemo(() => {
    if (filter === "active") {
      return jobs.filter(isActiveJob);
    }
    if (filter === "failed") {
      return jobs.filter(
        (job) => job.status === "failed" || job.status === "cancelled",
      );
    }
    return jobs;
  }, [filter, jobs]);

  if (!open) {
    return null;
  }

  const runAction = async (jobId: string, action: () => Promise<void>) => {
    setPendingId(jobId);
    try {
      await action();
    } finally {
      setPendingId(null);
    }
  };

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
      >
        <header className="task-center-header">
          <div>
            <h2 id="task-center-title">任务中心</h2>
            <p>
              {activeCount > 0
                ? `${activeCount} 个任务正在后台处理`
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

        <div className="task-counts" aria-label="任务统计">
          <span>
            排队 <strong>{counts.queued}</strong>
          </span>
          <span>
            解析中 <strong>{counts.running}</strong>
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
          {FILTERS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={filter === item.id}
              className={`task-filter${filter === item.id ? " is-active" : ""}`}
              onClick={() => setFilter(item.id)}
            >
              {item.label}
              {item.id === "active" && activeCount > 0 ? (
                <span className="task-filter-count">{activeCount}</span>
              ) : null}
              {item.id === "failed" && counts.failed > 0 ? (
                <span className="task-filter-count">{counts.failed}</span>
              ) : null}
            </button>
          ))}
        </div>

        {error ? (
          <ErrorNotice compact message={error} onRetry={onRefresh} />
        ) : null}

        <div className="task-list" aria-live="polite">
          {state === "loading" && jobs.length === 0 ? (
            <p className="task-empty">正在读取任务…</p>
          ) : null}
          {state !== "loading" && visibleJobs.length === 0 ? (
            <p className="task-empty">
              {filter === "active"
                ? "当前没有进行中的任务。拖入文件后，解析进度会显示在这里。"
                : filter === "failed"
                  ? "没有失败或已取消的任务。"
                  : "还没有后台任务。"}
            </p>
          ) : null}

          {visibleJobs.map((job) => {
            const active = isActiveJob(job);
            const pending = pendingId === job.id;
            const expanded = detail?.jobId === job.id;
            return (
              <article
                key={job.id}
                className={`task-row task-row-${job.status}`}
                data-testid="task-row"
              >
                <div className="task-row-head">
                  <span className={`task-status task-status-${job.status}`}>
                    {JOB_STATUS_LABELS[job.status]}
                  </span>
                  <span className="task-progress-label">
                    {job.progress}%
                  </span>
                </div>
                <h3>{job.itemTitle ?? "未命名条目"}</h3>
                <div
                  className="task-progress"
                  role="progressbar"
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={job.progress}
                  aria-label="解析进度"
                >
                  <span style={{ width: `${job.progress}%` }} />
                </div>
                <p className="task-meta">
                  <span>尝试 {job.attempts}/{job.maxAttempts}</span>
                  <span>更新于 {formatDateTime(job.updatedAt)}</span>
                </p>
                {job.errorCode ? (
                  <div className="task-error" role="alert">
                    <code>{job.errorCode}</code>
                    <span>{job.errorMessage ?? "任务失败，没有更多信息。"}</span>
                  </div>
                ) : null}
                <div className="task-actions">
                  {job.itemId ? (
                    <button
                      type="button"
                      className="text-button"
                      onClick={() => onOpenItem(job.itemId)}
                    >
                      查看条目
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="text-button"
                    aria-expanded={expanded}
                    aria-controls={expanded ? `job-details-${job.id}` : undefined}
                    onClick={() => toggleDetails(job.id)}
                  >
                    {expanded ? "收起详情" : "详情"}
                  </button>
                  {active ? (
                    <button
                      type="button"
                      className="text-button"
                      disabled={pending}
                      onClick={() =>
                        void runAction(job.id, () => onCancel(job.id))
                      }
                    >
                      取消
                    </button>
                  ) : null}
                  {job.status === "failed" || job.status === "cancelled" ? (
                    <button
                      type="button"
                      className="text-button text-button-strong"
                      disabled={pending}
                      onClick={() =>
                        void runAction(job.id, () => onRetry(job.id))
                      }
                    >
                      重试
                    </button>
                  ) : null}
                </div>
                {expanded && detail ? (
                  <div id={`job-details-${job.id}`}>
                    <JobDetailsPanel
                      details={detail.details}
                      state={detail.state}
                      error={detail.error}
                      onRetry={() => void loadDetails(job.id)}
                    />
                  </div>
                ) : null}
              </article>
            );
          })}
        </div>

        <footer className="task-center-footer">
          <span>任务由本地核心持久化，关闭窗口不会丢失</span>
          <span>开启文件解析后自动刷新</span>
        </footer>
      </aside>
    </div>
  );
}
