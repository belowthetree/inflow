import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { BackgroundJob, JobCounts } from "../bridge/types";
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
 * - 只在任务从“进行中”变为“已完成”时触发 `onSettled`，用于刷新信息库；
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
    for (const job of next) {
      if (!previous.has(job.id)) {
        // 首次观察到的历史任务不触发“刚完成”回调。
        continue;
      }
      if (previous.get(job.id) !== "succeeded" && job.status === "succeeded") {
        onSettledRef.current?.(job);
      }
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
        setError(describeError(jobsError, "无法读取后台任务。"));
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
        setError(describeError(retryError, "重试任务失败。"));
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
        setError(describeError(cancelError, "取消任务失败。"));
      }
    },
    [bridge, refresh],
  );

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
  };
}

export function isActiveJob(job: BackgroundJob): boolean {
  return ACTIVE_JOB_STATES.has(job.status);
}
