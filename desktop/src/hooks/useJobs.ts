import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { BackgroundJob, JobCounts } from "../bridge/types";
import { t } from "../i18n";
import { useRequestGuard } from "./useAsyncResource";

export type JobsState = "idle" | "loading" | "ready" | "error";

export interface JobsController {
  jobs: BackgroundJob[];
  counts: JobCounts;
  state: JobsState;
  error: string | null;
  activeCount: number;
  /** 当前真正处于 running 的任务数（不含排队/待重试）。 */
  runningCount: number;
  failedCount: number;
  /** 立即重新读取任务列表与计数。 */
  refresh: () => void;
  retry: (jobId: string) => Promise<void>;
  cancel: (jobId: string) => Promise<void>;
  deleteJob: (jobId: string) => Promise<void>;
  clearJobs: () => Promise<void>;
}

export const EMPTY_JOB_COUNTS: JobCounts = {
  queued: 0,
  running: 0,
  retry_wait: 0,
  succeeded: 0,
  failed: 0,
  cancelled: 0,
};

const ACTIVE_JOB_STATES = new Set(["queued", "running", "retry_wait"]);
const PANEL_POLL_MS = 1500;
const BACKGROUND_POLL_MS = 4000;
const JOB_LIST_LIMIT = 100;

/**
 * 任务中心的轮询状态。
 *
 * - 面板打开时 1.5 秒刷新一次；关闭时 4 秒刷新标题栏徽标即可；
 * - 每轮轮询后，只要有任务“刚完成”就触发 `onSettled`，用于刷新信息库：
 *   既包括状态跃迁（非 succeeded → succeeded），也包括首次观察到时就已经是
 *   succeeded 的任务（流水线可能在两次轮询之间就跑完）。同一轮里不管有几个
 *   刚完成的任务，都只回调一次，参数取列表顺序里的第一个；稳定状态（同一 id
 *   连续多轮 succeeded）不重复触发，failed / cancelled 不触发；
 * - 浏览器 Mock 模式不轮询，也没有真实后台任务。
 */
export function useJobs(
  bridge: DesktopBridge,
  options: {
    enabled?: boolean;
    onSettled?: (job: BackgroundJob) => void;
  } = {},
): JobsController {
  const enabled = options.enabled ?? false;
  const [jobs, setJobs] = useState<BackgroundJob[]>([]);
  const [counts, setCounts] = useState<JobCounts>(EMPTY_JOB_COUNTS);
  const [state, setState] = useState<JobsState>("idle");
  const [error, setError] = useState<string | null>(null);

  const requestGuard = useRequestGuard();
  const statusRef = useRef(new Map<string, BackgroundJob["status"]>());
  const onSettledRef = useRef(options.onSettled);

  useEffect(() => {
    onSettledRef.current = options.onSettled;
  }, [options.onSettled]);

  const applyJobs = useCallback((next: BackgroundJob[]) => {
    const previous = statusRef.current;
    // 上一轮没见过这个 id（首次观察即已完成）或上一轮不是 succeeded（状态跃迁）
    // 都算“刚完成”；`previous.get` 对未记录的 id 返回 undefined，两种情况一并覆盖。
    const settled = next.find(
      (job) =>
        job.status === "succeeded" && previous.get(job.id) !== "succeeded",
    );
    if (settled) {
      // 每轮至多回调一次：同一轮多个刚完成的任务只通知第一个。
      onSettledRef.current?.(settled);
    }
    statusRef.current = new Map(next.map((job) => [job.id, job.status]));
    setJobs(next);
  }, []);

  const refresh = useCallback(() => {
    if (bridge.info.runtime !== "tauri") {
      setJobs([]);
      setCounts(EMPTY_JOB_COUNTS);
      setState("ready");
      setError(null);
      return;
    }

    const requestId = requestGuard.next();
    setState((current) => (current === "idle" ? "loading" : current));
    void Promise.all([
      bridge.listJobs({ limit: JOB_LIST_LIMIT }),
      bridge.jobCounts(),
    ])
      .then(([nextJobs, nextCounts]) => {
        if (!requestGuard.isCurrent(requestId)) {
          return;
        }
        applyJobs(nextJobs);
        setCounts(nextCounts);
        setState("ready");
        setError(null);
      })
      .catch((jobsError: unknown) => {
        if (!requestGuard.isCurrent(requestId)) {
          return;
        }
        setState("error");
        setError(describeError(jobsError, t("hook.jobs.loadFailed")));
      });
  }, [applyJobs, bridge, requestGuard]);

  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      setState("ready");
      return;
    }
    refresh();
    const interval = window.setInterval(
      refresh,
      enabled ? PANEL_POLL_MS : BACKGROUND_POLL_MS,
    );
    return () => window.clearInterval(interval);
  }, [bridge, enabled, refresh]);

  const retry = useCallback(
    async (jobId: string) => {
      try {
        await bridge.retryJob(jobId);
        refresh();
      } catch (retryError) {
        setError(describeError(retryError, t("hook.jobs.retryFailed")));
      }
    },
    [bridge, refresh],
  );

  const cancel = useCallback(
    async (jobId: string) => {
      try {
        await bridge.cancelJob(jobId);
        refresh();
      } catch (cancelError) {
        setError(describeError(cancelError, t("hook.jobs.cancelFailed")));
      }
    },
    [bridge, refresh],
  );

  const deleteJob = useCallback(
    async (jobId: string) => {
      try {
        await bridge.deleteJob(jobId);
        refresh();
      } catch (deleteError) {
        setError(describeError(deleteError, t("hook.jobs.deleteFailed")));
        throw deleteError;
      }
    },
    [bridge, refresh],
  );

  const clearJobs = useCallback(async () => {
    try {
      await bridge.clearJobs();
      refresh();
    } catch (clearError) {
      setError(describeError(clearError, t("hook.jobs.clearFailed")));
      throw clearError;
    }
  }, [bridge, refresh]);

  const activeCount =
    counts.queued + counts.running + counts.retry_wait;

  return {
    jobs,
    counts,
    state,
    error,
    activeCount,
    runningCount: counts.running,
    failedCount: counts.failed,
    refresh,
    retry,
    cancel,
    deleteJob,
    clearJobs,
  };
}

export function isActiveJob(job: BackgroundJob): boolean {
  return ACTIVE_JOB_STATES.has(job.status);
}
