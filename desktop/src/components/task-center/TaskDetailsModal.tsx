import type { RefObject } from "react";
import type { BackgroundJob } from "../../bridge/types";
import { JOB_STATUS_LABELS } from "../../bridge/types";
import type { DetailView } from "../../hooks/useJobDetailsCache";
import type { NarrativesView } from "../../hooks/useNarratives";
import { useI18n } from "../../i18n";
import { formatDateTime } from "../../lib/format";
import type { JobGroup } from "../../lib/jobGroups";
import { jobTypeLabel } from "../../lib/jobGroups";
import { JobDetailsPanel } from "../JobDetailsPanel";
import { NarrativeSection } from "./NarrativeSection";

type TranslateFn = ReturnType<typeof useI18n>["t"];

/** 单个任务在模态窗中的状态文案；运行中不区分解析/嵌入/流水线。 */
function jobStatusLabel(job: BackgroundJob, t: TranslateFn): string {
  return job.status === "running"
    ? t("jobStatus.runningGroup")
    : JOB_STATUS_LABELS[job.status];
}

interface TaskDetailsModalProps {
  group: JobGroup;
  selectedJobId: string | null;
  selectedDetail: DetailView | null;
  narratives: NarrativesView | null;
  /** 关闭按钮引用：模态窗打开时父层让它获得焦点。 */
  closeButtonRef: RefObject<HTMLButtonElement | null>;
  onClose: () => void;
  onSelectJob: (jobId: string) => void;
  /** 只在任务详情读取失败时重试当前任务。 */
  onRetryDetails: (jobId: string) => void;
  /** 只重新读取叙事，不重试任务。 */
  onRetryNarratives: (itemId: string) => void;
}

/**
 * 任务详情模态窗：左侧列出该条目的全部任务，右侧展示叙事摘要与选中任务的
 * 只读详情。遮罩点击与 Escape 由父层决定关闭顺序。
 */
export function TaskDetailsModal({
  group,
  selectedJobId,
  selectedDetail,
  narratives,
  closeButtonRef,
  onClose,
  onSelectJob,
  onRetryDetails,
  onRetryNarratives,
}: TaskDetailsModalProps) {
  const { t, tPlural } = useI18n();
  return (
    <div
      className="task-details-backdrop"
      data-testid="task-details-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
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
            <h3 id="task-details-title">
              {t("task.modal.title", { title: group.title })}
            </h3>
            <p>{tPlural("task.modal.subtitle", group.jobs.length)}</p>
          </div>
          <button
            ref={closeButtonRef}
            type="button"
            className="task-details-close"
            aria-label={t("task.modal.closeAriaLabel")}
            title={t("task.close")}
            onClick={onClose}
          >
            ×
          </button>
        </header>

        <div className="task-details-body">
          <nav
            className="task-details-jobs"
            aria-label={t("task.modal.jobsNavAriaLabel")}
          >
            {group.jobs.map((job) => {
              const selected = job.id === selectedJobId;
              return (
                <button
                  key={job.id}
                  type="button"
                  className={`task-details-job${selected ? " is-selected" : ""}`}
                  aria-pressed={selected}
                  onClick={() => onSelectJob(job.id)}
                >
                  <span className="task-details-job-head">
                    <span className="task-details-job-type">
                      {jobTypeLabel(job.type)}
                    </span>
                    <span className={`task-status task-status-${job.status}`}>
                      {jobStatusLabel(job, t)}
                    </span>
                  </span>
                  <span className="task-details-job-meta">
                    {t("task.attempts", {
                      attempts: job.attempts,
                      maxAttempts: job.maxAttempts,
                    })}{" "}
                    · {formatDateTime(job.updatedAt)}
                  </span>
                </button>
              );
            })}
          </nav>

          <div className="task-details-panel">
            <NarrativeSection
              itemId={group.itemId}
              view={narratives}
              onRetry={() => {
                if (group.itemId) {
                  onRetryNarratives(group.itemId);
                }
              }}
            />
            <JobDetailsPanel
              details={selectedDetail?.details ?? null}
              state={selectedDetail?.state ?? "loading"}
              error={selectedDetail?.error ?? null}
              onRetry={() => {
                if (selectedJobId) {
                  onRetryDetails(selectedJobId);
                }
              }}
            />
          </div>
        </div>
      </div>
    </div>
  );
}
