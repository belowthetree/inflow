import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { JobDetails } from "../bridge/types";
import type { JobDetailsState } from "../components/JobDetailsPanel";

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
  /** 读取任务详情；`force` 用于错误重试。 */
  load: (jobId: string, options?: { force?: boolean }) => void;
  /** 丢弃缓存并让在途请求失效（关闭模态窗或任务中心时调用）。 */
  reset: () => void;
  /** 是否有打开的详情；Escape 处理用它读取最新值，避免闭包过期。 */
  hasModal: () => boolean;
}

/**
 * 任务详情模态窗的缓存状态。
 *
 * 只读取 `onLoadDetails` 的结果：不重试任务、不执行模型。请求序号与在途任务
 * id 双重校验，切换任务或关闭模态窗后迟到的响应一律丢弃。
 */
export function useJobDetailsCache(
  onLoadDetails: (jobId: string) => Promise<JobDetails>,
): JobDetailsCacheController {
  const [modal, setModal] = useState<DetailsModal | null>(null);
  const modalRef = useRef<DetailsModal | null>(null);
  const detailRequestRef = useRef(0);
  const activeDetailJobRef = useRef<string | null>(null);

  useEffect(() => {
    modalRef.current = modal;
  }, [modal]);

  const load = useCallback(
    (jobId: string, options: { force?: boolean } = {}) => {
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
      void onLoadDetails(jobId)
        .then((details) => {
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
        });
    },
    [onLoadDetails],
  );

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
    modalRef.current = null;
    setModal(null);
  }, []);

  const hasModal = useCallback(() => modalRef.current !== null, []);

  return { modal, open, select, load, reset, hasModal };
}
