import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { JobDetails, JobStatus } from "../bridge/types";
import type { JobDetailsState } from "../components/JobDetailsPanel";
import { t } from "../i18n";

export interface DetailView {
  state: JobDetailsState;
  details: JobDetails | null;
  error: string | null;
}

export interface DetailsModal {
  groupKey: string;
  selectedJobId: string;
  /** 按 jobId 缓存已读取的详情；切换任务命中缓存时不再请求。 */
  cache: Record<string, DetailView>;
}

export interface JobDetailsCacheController {
  modal: DetailsModal | null;
  /** 打开详情：清空缓存并读取组内第一个（最新）任务。 */
  open: (groupKey: string, jobId: string) => void;
  /** 切换选中任务；未读取过或仍在加载时发起读取，命中缓存则不再请求。 */
  select: (jobId: string) => void;
  /**
   * 读取任务详情；`force` 用于错误重试。
   *
   * `silent: true` 用于轮询刷新：不把视图切到 `loading`，已有详情保持到新结果
   * 到达；轮询失败也保留已有详情（不写 `error`），交给下一轮重试。
   */
  load: (jobId: string, options?: { force?: boolean; silent?: boolean }) => void;
  /** 丢弃缓存并让在途请求失效（关闭模态窗或任务中心时调用）。 */
  reset: () => void;
  /** 是否有打开的详情；Escape 处理用它读取最新值，避免闭包过期。 */
  hasModal: () => boolean;
}

/** 进行中的任务按此间隔重读详情：流水线运行记录可能在详情打开之后才落库。 */
export const JOB_DETAILS_POLL_MS = 1500;

/** 只有这三种状态还会继续变化，终态任务不再轮询。 */
const POLLED_JOB_STATUSES: ReadonlySet<JobStatus> = new Set<JobStatus>([
  "queued",
  "running",
  "retry_wait",
]);

interface InFlightDetailRequest {
  jobId: string;
  requestId: number;
}

/**
 * 任务详情模态窗的缓存状态。
 *
 * 只读取 `onLoadDetails` 的结果：不重试任务、不执行模型。请求序号与在途任务
 * id 双重校验，切换任务或关闭模态窗后迟到的响应一律丢弃。
 *
 * 打开详情那一刻任务可能还没产生流水线运行记录（排队或刚开始运行），因此选中
 * 任务处于进行中且详情已到达时，按 `JOB_DETAILS_POLL_MS` 静默重读，直到任务
 * 进入终态、模态窗关闭、切换任务或组件卸载。
 */
export function useJobDetailsCache(
  onLoadDetails: (jobId: string) => Promise<JobDetails>,
): JobDetailsCacheController {
  const [modal, setModal] = useState<DetailsModal | null>(null);
  const modalRef = useRef<DetailsModal | null>(null);
  const detailRequestRef = useRef(0);
  const activeDetailJobRef = useRef<string | null>(null);
  /** 在途详情请求（同一任务同一时刻只允许一个）；记录 jobId 与请求序号。 */
  const inFlightDetailRef = useRef<InFlightDetailRequest | null>(null);
  /** 轮询定时器；`reset()` 需要在状态更新之外立刻清掉它。 */
  const pollTimerRef = useRef<number | null>(null);
  /** 最新一次 `load`；轮询定时器通过它取值，避免父层重建回调时重置计时。 */
  const loadRef = useRef<
    (jobId: string, options?: { force?: boolean; silent?: boolean }) => void
  >(() => {});

  useEffect(() => {
    modalRef.current = modal;
  }, [modal]);

  const load = useCallback(
    (
      jobId: string,
      options: { force?: boolean; silent?: boolean } = {},
    ) => {
      const cached = modalRef.current?.cache[jobId];
      if (
        !options.force &&
        cached &&
        (cached.state === "ready" || cached.state === "error")
      ) {
        return;
      }
      // 同一任务同一时刻最多一个在途请求：上一轮没返回就跳过本轮。
      if (inFlightDetailRef.current?.jobId === jobId) {
        return;
      }
      const requestId = ++detailRequestRef.current;
      inFlightDetailRef.current = { jobId, requestId };
      if (!options.silent) {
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
      }
      const settle = () => {
        // 只清掉自己的在途标记；切换任务后可能已有更新的请求。
        if (inFlightDetailRef.current?.requestId === requestId) {
          inFlightDetailRef.current = null;
        }
      };
      void onLoadDetails(jobId)
        .then((details) => {
          settle();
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
        })
        .catch((detailError: unknown) => {
          settle();
          if (
            requestId !== detailRequestRef.current ||
            activeDetailJobRef.current !== jobId
          ) {
            return;
          }
          // 轮询期间的瞬时失败保留上一份详情，由下一轮重试。
          if (options.silent) {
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
                      error: describeError(
                        detailError,
                        t("task.details.loadFailed"),
                      ),
                    },
                  },
                }
              : current,
          );
        });
    },
    [onLoadDetails],
  );

  useEffect(() => {
    loadRef.current = load;
  }, [load]);

  const open = useCallback(
    (groupKey: string, jobId: string) => {
      activeDetailJobRef.current = jobId;
      const next: DetailsModal = {
        groupKey,
        selectedJobId: jobId,
        cache: {},
      };
      modalRef.current = next;
      setModal(next);
      load(jobId);
    },
    [load],
  );

  const select = useCallback(
    (jobId: string) => {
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
        load(jobId);
      }
    },
    [load],
  );

  const reset = useCallback(() => {
    // 递增请求序号，关闭后迟到的详情响应一律丢弃。
    detailRequestRef.current += 1;
    activeDetailJobRef.current = null;
    inFlightDetailRef.current = null;
    if (pollTimerRef.current !== null) {
      window.clearInterval(pollTimerRef.current);
      pollTimerRef.current = null;
    }
    modalRef.current = null;
    setModal(null);
  }, []);

  const hasModal = useCallback(() => modalRef.current !== null, []);

  const selectedJobId = modal?.selectedJobId ?? null;
  const selectedView = selectedJobId ? modal?.cache[selectedJobId] : undefined;
  // 只有“详情已到达且任务仍会变化”才轮询；首次读取未返回时不轮询，避免叠加请求。
  const polledJobId =
    selectedJobId &&
    selectedView?.state === "ready" &&
    selectedView.details &&
    POLLED_JOB_STATUSES.has(selectedView.details.job.status)
      ? selectedJobId
      : null;

  useEffect(() => {
    if (!polledJobId) {
      return;
    }
    const timer = window.setInterval(() => {
      // 上一轮仍在途就跳过本轮；不叠加请求也不让界面闪回 loading。
      if (inFlightDetailRef.current?.jobId === polledJobId) {
        return;
      }
      loadRef.current(polledJobId, { force: true, silent: true });
    }, JOB_DETAILS_POLL_MS);
    pollTimerRef.current = timer;
    return () => {
      window.clearInterval(timer);
      if (pollTimerRef.current === timer) {
        pollTimerRef.current = null;
      }
    };
  }, [polledJobId]);

  useEffect(
    () => () => {
      // 卸载时让在途请求失效，避免卸载后的状态写入。
      detailRequestRef.current += 1;
      activeDetailJobRef.current = null;
      inFlightDetailRef.current = null;
    },
    [],
  );

  return { modal, open, select, load, reset, hasModal };
}
