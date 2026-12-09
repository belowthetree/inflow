import type {
  BackgroundJob,
  JobDetails,
  PipelineLogEntryDetails,
  PipelineRunDetails,
  PipelineStageRunDetails,
} from "../bridge/types";
import { JOB_STATUS_LABELS } from "../bridge/types";
import { formatDateTime } from "../lib/format";
import { jobTypeLabel } from "../lib/jobGroups";
import { ErrorNotice } from "./ErrorNotice";

export type JobDetailsState = "loading" | "ready" | "error";

/** 核心对未知历史工序的正式回退文案；不得把内部 stage id 当显示名。 */
const UNNAMED_STAGE = "未命名工序";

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
function currentStageName(pipeline: PipelineRunDetails): string {
  if (!pipeline.currentStage) {
    return "—";
  }
  const matching = pipeline.stages.filter(
    (stage) => stage.stageId === pipeline.currentStage,
  );
  if (matching.length === 0) {
    return UNNAMED_STAGE;
  }
  const latest = matching.reduce((best, stage) =>
    stage.attempt > best.attempt ? stage : best,
  );
  return latest.stageName || UNNAMED_STAGE;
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
function missingPipelineMessage(job: BackgroundJob): string {
  if (job.type === "process_pipeline") {
    if (job.status === "queued" || job.status === "retry_wait") {
      return "流水线任务尚未开始，工序记录会在开始后出现。";
    }
    if (job.status === "running") {
      return "流水线任务正在运行，工序记录会在完成后出现。";
    }
  }
  return "该任务不是流水线任务，没有工序记录。";
}

function LogList({ logs }: { logs: PipelineLogEntryDetails[] }) {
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
          <p className="job-log-message">{log.message || "（无消息）"}</p>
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
  const stageLogs = logs.filter((log) => log.stageRunId === stage.id);
  return (
    <details className="job-stage" open>
      <summary>
        <span className={`job-stage-status job-stage-status-${stage.status}`}>
          {stage.status}
        </span>
        <span className="job-stage-name">
          阶段 {stage.ordinal} · {stage.stageName}
        </span>
        <span className="job-stage-attempt">尝试 {stage.attempt}</span>
      </summary>

      <dl className="job-details-meta">
        <div>
          <dt>状态</dt>
          <dd>{stage.status}</dd>
        </div>
        <div>
          <dt>决策</dt>
          <dd>{stage.decision ?? "—"}</dd>
        </div>
        <div>
          <dt>耗时</dt>
          <dd>{formatDuration(stage.durationMs)}</dd>
        </div>
        <div>
          <dt>输入修订</dt>
          <dd>rev {inputRevision}</dd>
        </div>
        <div>
          <dt>开始</dt>
          <dd>{stage.startedAt ? formatDateTime(stage.startedAt) : "—"}</dd>
        </div>
        <div>
          <dt>结束</dt>
          <dd>{stage.finishedAt ? formatDateTime(stage.finishedAt) : "—"}</dd>
        </div>
      </dl>

      {stage.errorCode ? (
        <div className="task-error" role="alert">
          <code>{stage.errorCode}</code>
          <span>{stage.errorMessage ?? "阶段失败，没有更多信息。"}</span>
        </div>
      ) : null}

      {hasJsonContent(stage.result) ? (
        <details className="job-json">
          <summary>结果 JSON</summary>
          <pre className="job-json-block">
            {JSON.stringify(stage.result, null, 2)}
          </pre>
        </details>
      ) : (
        <p className="job-details-empty">没有结构化结果。</p>
      )}

      <h6>本阶段日志</h6>
      {stageLogs.length > 0 ? (
        <LogList logs={stageLogs} />
      ) : (
        <p className="job-details-empty">该阶段没有日志。</p>
      )}
    </details>
  );
}

function PipelineDetails({ pipeline }: { pipeline: PipelineRunDetails }) {
  const stages = [...pipeline.stages].sort(
    (left, right) =>
      left.attempt - right.attempt ||
      left.ordinal - right.ordinal ||
      left.id.localeCompare(right.id),
  );
  const globalLogs = pipeline.logs.filter((log) => log.stageRunId === null);

  return (
    <section className="job-pipeline" aria-label="流水线运行详情">
      <div className="job-pipeline-head">
        <h5>流水线运行</h5>
        <span className="job-pipeline-outcome">
          {pipeline.outcome ?? "进行中"}
        </span>
      </div>

      <dl className="job-details-meta">
        <div>
          <dt>运行状态</dt>
          <dd>{pipeline.status}</dd>
        </div>
        <div>
          <dt>输入修订</dt>
          <dd>rev {pipeline.inputRevision}</dd>
        </div>
        <div>
          <dt>当前工序</dt>
          <dd>{currentStageName(pipeline)}</dd>
        </div>
        <div>
          <dt>开始时间</dt>
          <dd>
            {pipeline.startedAt ? formatDateTime(pipeline.startedAt) : "尚未开始"}
          </dd>
        </div>
      </dl>

      {pipeline.errorCode ? (
        <div className="task-error" role="alert">
          <code>{pipeline.errorCode}</code>
          <span>{pipeline.errorMessage ?? "流水线失败，没有更多信息。"}</span>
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
        <p className="job-details-empty">还没有工序记录。</p>
      )}

      <h6>全局日志</h6>
      {globalLogs.length > 0 ? (
        <LogList logs={globalLogs} />
      ) : (
        <p className="job-details-empty">没有全局日志。</p>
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
  if (state === "loading") {
    return (
      <div className="job-details" data-testid="job-details">
        <p className="settings-loading" role="status">
          正在读取任务详情…
        </p>
      </div>
    );
  }

  if (state === "error" || !details) {
    return (
      <div className="job-details" data-testid="job-details">
        <ErrorNotice
          compact
          message={error ?? "无法读取任务详情。"}
          retryLabel="重试读取"
          onRetry={onRetry}
        />
      </div>
    );
  }

  const { job, pipeline } = details;

  return (
    <div className="job-details" data-testid="job-details">
      <div className="job-details-head">
        <h5>任务详情</h5>
        <span className={`task-status task-status-${job.status}`}>
          {JOB_STATUS_LABELS[job.status]}
        </span>
      </div>

      <dl className="job-details-meta">
        <div>
          <dt>任务类型</dt>
          <dd>{jobTypeLabel(job.type)}</dd>
        </div>
        <div>
          <dt>任务 ID</dt>
          <dd>
            <code>{job.id}</code>
          </dd>
        </div>
        <div>
          <dt>尝试</dt>
          <dd>
            {job.attempts}/{job.maxAttempts}
          </dd>
        </div>
        <div>
          <dt>更新时间</dt>
          <dd>{formatDateTime(job.updatedAt)}</dd>
        </div>
      </dl>

      {job.errorCode ? (
        <div className="task-error" role="alert">
          <code>{job.errorCode}</code>
          <span>{job.errorMessage ?? "任务失败，没有更多信息。"}</span>
        </div>
      ) : null}

      {pipeline ? (
        <PipelineDetails pipeline={pipeline} />
      ) : (
        <p className="job-details-empty">{missingPipelineMessage(job)}</p>
      )}
    </div>
  );
}
