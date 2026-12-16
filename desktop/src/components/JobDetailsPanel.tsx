import type {
  BackgroundJob,
  JobDetails,
  PipelineLogEntryDetails,
  PipelineRunDetails,
  PipelineStageRunDetails,
} from "../bridge/types";
import { JOB_STATUS_LABELS } from "../bridge/types";
import { displayStageName, useI18n } from "../i18n";
import type { Locale } from "../i18n";
import { formatDateTime } from "../lib/format";
import { jobTypeLabel } from "../lib/jobGroups";
import { ErrorNotice } from "./ErrorNotice";

type TranslateFn = ReturnType<typeof useI18n>["t"];

export type JobDetailsState = "loading" | "ready" | "error";

interface JobDetailsPanelProps {
  details: JobDetails | null;
  state: JobDetailsState;
  error: string | null;
  onRetry: () => void;
}

/**
 * 当前工序的显示名：只在本次运行的阶段投影里查，取最新一次尝试的 `stageName`。
 *
 * 运行记录可能先有 `currentStage`、后落阶段行；找不到对应阶段时按契约回退为
 * “未命名工序”，绝不回显内部 id。
 */
function currentStageName(
  pipeline: PipelineRunDetails,
  t: TranslateFn,
  locale: Locale,
): string {
  if (!pipeline.currentStage) {
    return "—";
  }
  const matching = pipeline.stages.filter(
    (stage) => stage.stageId === pipeline.currentStage,
  );
  if (matching.length === 0) {
    return t("task.stage.unnamed");
  }
  const latest = matching.reduce((best, stage) =>
    stage.attempt > best.attempt ? stage : best,
  );
  return displayStageName(latest.stageId, latest.stageName, locale);
}

function formatDuration(durationMs: number | null): string {
  if (durationMs === null) {
    return "—";
  }
  if (durationMs >= 1000) {
    return `${(durationMs / 1000).toFixed(2)} s`;
  }
  return `${durationMs} ms`;
}

function hasJsonContent(value: Record<string, unknown>): boolean {
  return Object.keys(value).length > 0;
}

/**
 * `pipeline` 为空时的说明。
 *
 * 流水线任务在排队/刚开始运行时，运行记录可能还没落库；这时不能说“不是流水线
 * 任务”，而要说明工序记录会稍后出现。只有真正没有流水线的任务（或流水线任务
 * 已结束却没有记录）才用原来的文案。
 */
function missingPipelineMessage(job: BackgroundJob, t: TranslateFn): string {
  if (job.type === "process_pipeline") {
    if (job.status === "queued" || job.status === "retry_wait") {
      return t("task.pipeline.notStarted");
    }
    if (job.status === "running") {
      return t("task.pipeline.runningNoRecords");
    }
  }
  return t("task.pipeline.notPipeline");
}

function LogList({ logs }: { logs: PipelineLogEntryDetails[] }) {
  const { t } = useI18n();
  return (
    <ul className="job-log-list">
      {logs.map((log) => (
        <li key={log.id} className={`job-log job-log-${log.level}`}>
          <div className="job-log-head">
            <span className={`job-log-level job-log-level-${log.level}`}>
              {log.level}
            </span>
            <code className="job-log-event">{log.event}</code>
            <span className="job-log-time">{formatDateTime(log.createdAt)}</span>
          </div>
          <p className="job-log-message">
            {log.message || t("task.log.emptyMessage")}
          </p>
          {hasJsonContent(log.data) ? (
            <pre className="job-json-block">
              {JSON.stringify(log.data, null, 2)}
            </pre>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

function StageDetails({
  stage,
  inputRevision,
  logs,
}: {
  stage: PipelineStageRunDetails;
  inputRevision: number;
  logs: PipelineLogEntryDetails[];
}) {
  const { t, locale } = useI18n();
  const stageLogs = logs.filter((log) => log.stageRunId === stage.id);
  return (
    <details className="job-stage" open>
      <summary>
        <span className={`job-stage-status job-stage-status-${stage.status}`}>
          {stage.status}
        </span>
        <span className="job-stage-name">
          {t("task.stage.heading", {
            ordinal: stage.ordinal,
            name: displayStageName(stage.stageId, stage.stageName, locale),
          })}
        </span>
        <span className="job-stage-attempt">
          {t("task.stage.attempt", { attempt: stage.attempt })}
        </span>
      </summary>

      <dl className="job-details-meta">
        <div>
          <dt>{t("task.stage.status")}</dt>
          <dd>{stage.status}</dd>
        </div>
        <div>
          <dt>{t("task.stage.decision")}</dt>
          <dd>{stage.decision ?? "—"}</dd>
        </div>
        <div>
          <dt>{t("task.stage.duration")}</dt>
          <dd>{formatDuration(stage.durationMs)}</dd>
        </div>
        <div>
          <dt>{t("task.details.inputRevision")}</dt>
          <dd>rev {inputRevision}</dd>
        </div>
        <div>
          <dt>{t("task.stage.startedAt")}</dt>
          <dd>{stage.startedAt ? formatDateTime(stage.startedAt) : "—"}</dd>
        </div>
        <div>
          <dt>{t("task.stage.finishedAt")}</dt>
          <dd>{stage.finishedAt ? formatDateTime(stage.finishedAt) : "—"}</dd>
        </div>
      </dl>

      {stage.errorCode ? (
        <div className="task-error" role="alert">
          <code>{stage.errorCode}</code>
          <span>{stage.errorMessage ?? t("task.stage.failedFallback")}</span>
        </div>
      ) : null}

      {hasJsonContent(stage.result) ? (
        <details className="job-json">
          <summary>{t("task.stage.resultJson")}</summary>
          <pre className="job-json-block">
            {JSON.stringify(stage.result, null, 2)}
          </pre>
        </details>
      ) : (
        <p className="job-details-empty">{t("task.stage.noResult")}</p>
      )}

      <h6>{t("task.stage.logsHeading")}</h6>
      {stageLogs.length > 0 ? (
        <LogList logs={stageLogs} />
      ) : (
        <p className="job-details-empty">{t("task.stage.noLogs")}</p>
      )}
    </details>
  );
}

function PipelineDetails({ pipeline }: { pipeline: PipelineRunDetails }) {
  const { t, locale } = useI18n();
  const stages = [...pipeline.stages].sort(
    (left, right) =>
      left.attempt - right.attempt ||
      left.ordinal - right.ordinal ||
      left.id.localeCompare(right.id),
  );
  const globalLogs = pipeline.logs.filter((log) => log.stageRunId === null);

  return (
    <section className="job-pipeline" aria-label={t("task.pipeline.ariaLabel")}>
      <div className="job-pipeline-head">
        <h5>{t("task.pipeline.heading")}</h5>
        <span className="job-pipeline-outcome">
          {pipeline.outcome ?? t("jobStatus.runningGroup")}
        </span>
      </div>

      <dl className="job-details-meta">
        <div>
          <dt>{t("task.pipeline.status")}</dt>
          <dd>{pipeline.status}</dd>
        </div>
        <div>
          <dt>{t("task.details.inputRevision")}</dt>
          <dd>rev {pipeline.inputRevision}</dd>
        </div>
        <div>
          <dt>{t("task.pipeline.currentStage")}</dt>
          <dd>{currentStageName(pipeline, t, locale)}</dd>
        </div>
        <div>
          <dt>{t("task.pipeline.startedAt")}</dt>
          <dd>
            {pipeline.startedAt
              ? formatDateTime(pipeline.startedAt)
              : t("task.pipeline.pendingStart")}
          </dd>
        </div>
      </dl>

      {pipeline.errorCode ? (
        <div className="task-error" role="alert">
          <code>{pipeline.errorCode}</code>
          <span>
            {pipeline.errorMessage ?? t("task.pipeline.failedFallback")}
          </span>
        </div>
      ) : null}

      {stages.length > 0 ? (
        <div className="job-stage-list">
          {stages.map((stage) => (
            <StageDetails
              key={stage.id}
              stage={stage}
              inputRevision={pipeline.inputRevision}
              logs={pipeline.logs}
            />
          ))}
        </div>
      ) : (
        <p className="job-details-empty">{t("task.pipeline.noStages")}</p>
      )}

      <h6>{t("task.pipeline.globalLogsHeading")}</h6>
      {globalLogs.length > 0 ? (
        <LogList logs={globalLogs} />
      ) : (
        <p className="job-details-empty">{t("task.pipeline.noGlobalLogs")}</p>
      )}
    </section>
  );
}

/**
 * 任务卡片内的详情区域。
 *
 * 只展示 `getJobDetails` 的只读结果：任务状态/类型/错误，以及可选的流水线
 * 运行、按 attempt/ordinal 排序的阶段结果与日志。这里不会重试任务或调用模型。
 */
export function JobDetailsPanel({
  details,
  state,
  error,
  onRetry,
}: JobDetailsPanelProps) {
  const { t } = useI18n();

  if (state === "loading") {
    return (
      <div className="job-details" data-testid="job-details">
        <p className="settings-loading" role="status">
          {t("task.details.loading")}
        </p>
      </div>
    );
  }

  if (state === "error" || !details) {
    return (
      <div className="job-details" data-testid="job-details">
        <ErrorNotice
          compact
          message={error ?? t("task.details.loadFailed")}
          retryLabel={t("task.details.retryLoad")}
          onRetry={onRetry}
        />
      </div>
    );
  }

  const { job, pipeline } = details;

  return (
    <div className="job-details" data-testid="job-details">
      <div className="job-details-head">
        <h5>{t("task.details.heading")}</h5>
        <span className={`task-status task-status-${job.status}`}>
          {JOB_STATUS_LABELS[job.status]}
        </span>
      </div>

      <dl className="job-details-meta">
        <div>
          <dt>{t("task.details.jobType")}</dt>
          <dd>{jobTypeLabel(job.type)}</dd>
        </div>
        <div>
          <dt>{t("task.details.jobId")}</dt>
          <dd>
            <code>{job.id}</code>
          </dd>
        </div>
        <div>
          <dt>{t("task.details.attemptsLabel")}</dt>
          <dd>
            {job.attempts}/{job.maxAttempts}
          </dd>
        </div>
        <div>
          <dt>{t("task.details.updatedAt")}</dt>
          <dd>{formatDateTime(job.updatedAt)}</dd>
        </div>
      </dl>

      {job.errorCode ? (
        <div className="task-error" role="alert">
          <code>{job.errorCode}</code>
          <span>{job.errorMessage ?? t("task.details.jobFailedFallback")}</span>
        </div>
      ) : null}

      {pipeline ? (
        <PipelineDetails pipeline={pipeline} />
      ) : (
        <p className="job-details-empty">{missingPipelineMessage(job, t)}</p>
      )}
    </div>
  );
}
