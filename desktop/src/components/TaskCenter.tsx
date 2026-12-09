import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  BackgroundJob,
  JobCounts,
  JobDetails,
  NarrativeSummary,
} from "../bridge/types";
import type { DetailView } from "../hooks/useJobDetailsCache";
import { useJobDetailsCache } from "../hooks/useJobDetailsCache";
import type { JobsState } from "../hooks/useJobs";
import { useNarratives } from "../hooks/useNarratives";
import type { JobGroup } from "../lib/jobGroups";
import { buildJobGroups } from "../lib/jobGroups";
import { ErrorNotice } from "./ErrorNotice";
import { TaskDetailsModal } from "./task-center/TaskDetailsModal";
import { TaskGroupCard } from "./task-center/TaskGroupCard";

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
  onDelete: (jobId: string) => Promise<void>;
  onClear: () => Promise<void>;
  onOpenItem: (itemId: string) => void;
  /** 只读取一个任务的详情；不重试任务、不执行模型。 */
  onLoadDetails: (jobId: string) => Promise<JobDetails>;
  /** 只读取一个条目的叙事摘要；不重建叙事、不调用模型。 */
  onLoadNarratives: (itemId: string) => Promise<NarrativeSummary[]>;
}

const FILTERS: { id: TaskFilter; label: string }[] = [
  { id: "active", label: "进行中" },
  { id: "failed", label: "失败" },
  { id: "all", label: "全部" },
];

/**
 * 后台任务中心：按信息聚合解析/嵌入/流水线任务，展示聚合进度与状态，
 * 并提供取消、重试、删除、清空、定位条目，以及展示该信息全部任务详情的模态窗。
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
  onDelete,
  onClear,
  onOpenItem,
  onLoadDetails,
  onLoadNarratives,
}: TaskCenterProps) {
  const [filter, setFilter] = useState<TaskFilter>("active");
  const [pendingKey, setPendingKey] = useState<string | null>(null);
  const [confirmDeleteKey, setConfirmDeleteKey] = useState<string | null>(null);
  const [confirmClearOpen, setConfirmClearOpen] = useState(false);
  const [clearing, setClearing] = useState(false);
  const {
    modal,
    open: openJobDetails,
    select: selectJobDetails,
    load: loadJobDetails,
    reset: resetJobDetails,
    hasModal,
  } = useJobDetailsCache(onLoadDetails);
  const {
    view: narratives,
    load: loadNarratives,
    reset: resetNarratives,
  } = useNarratives(onLoadNarratives);
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);
  const returnFocusRef = useRef<HTMLElement | null>(null);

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
    // 关闭后迟到的详情与叙事响应由两个 hook 的请求序号丢弃。
    resetJobDetails();
    resetNarratives();
    const target = returnFocusRef.current;
    returnFocusRef.current = null;
    if (target?.isConnected) {
      target.focus();
    }
  }, [resetJobDetails, resetNarratives]);

  const openDetails = (group: JobGroup, trigger: HTMLElement) => {
    const latest = group.jobs[0];
    if (!latest) {
      return;
    }
    returnFocusRef.current = trigger;
    openJobDetails(group.key, latest.id);

    // 叙事属于条目而不是任务：模态窗打开时按 itemId 读取一次，切换任务不再请求。
    resetNarratives();
    if (group.itemId) {
      loadNarratives(group.itemId);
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
      if (confirmClearOpen) {
        if (!clearing) {
          setConfirmClearOpen(false);
        }
        return;
      }
      // 模态窗打开时先关模态窗，任务中心保持打开；再次 Escape 才关中心。
      if (hasModal()) {
        closeModal();
        return;
      }
      if (confirmDeleteKey !== null) {
        setConfirmDeleteKey(null);
        return;
      }
      onClose();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    clearing,
    closeModal,
    confirmClearOpen,
    confirmDeleteKey,
    hasModal,
    onClose,
    open,
  ]);

  useEffect(() => {
    if (!open) {
      // 关闭任务中心后丢弃详情与叙事，避免下次打开时看到旧任务或旧错误。
      resetJobDetails();
      resetNarratives();
      setConfirmDeleteKey(null);
      setConfirmClearOpen(false);
    }
  }, [open, resetJobDetails, resetNarratives]);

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
      return activeGroups;
    }
    if (filter === "failed") {
      return failedGroups;
    }
    return groups;
  }, [activeGroups, failedGroups, filter, groups]);

  useEffect(() => {
    setConfirmDeleteKey(null);
  }, [filter]);

  useEffect(() => {
    if (
      confirmDeleteKey &&
      !visibleGroups.some((group) => group.key === confirmDeleteKey)
    ) {
      setConfirmDeleteKey(null);
    }
  }, [confirmDeleteKey, visibleGroups]);

  if (!open) {
    return null;
  }

  const totalCount =
    counts.queued +
    counts.running +
    counts.retry_wait +
    counts.succeeded +
    counts.failed +
    counts.cancelled;
  const activeCount = counts.queued + counts.running + counts.retry_wait;
  const hasAnyJobs = jobs.length > 0 || totalCount > 0;

  /**
   * 批量操作按 updatedAt 顺序依次执行；任一操作 reject 就停止后续任务，
   * 交给父层（`useJobs`）的错误处理，这里只保证 pending 状态复位。
   */
  const runGroupAction = (
    groupKey: string,
    targets: BackgroundJob[],
    action: (jobId: string) => Promise<void>,
    onFinally?: () => void,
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
        onFinally?.();
      }
    })();
  };

  const handleConfirmClear = async () => {
    if (clearing) {
      return;
    }
    setClearing(true);
    try {
      await onClear();
      if (hasModal()) {
        closeModal();
      }
    } catch {
      // 具体错误由父层 `useJobs` 写入 error；这里只保证对话框状态复位。
    } finally {
      setClearing(false);
      setConfirmClearOpen(false);
    }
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
        aria-hidden={modalGroup || confirmClearOpen ? true : undefined}
      >
        <header className="task-center-header">
          <div>
            <h2 id="task-center-title">任务中心</h2>
            <p>
              {counts.running > 0
                ? `${counts.running} 个任务正在后台处理`
                : activeGroups.length > 0
                  ? `${activeGroups.length} 个条目排队等待处理`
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
              className="text-button is-danger"
              disabled={!hasAnyJobs || clearing || pendingKey !== null}
              title="清空全部后台任务记录"
              onClick={() => {
                setConfirmDeleteKey(null);
                setConfirmClearOpen(true);
              }}
            >
              清空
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
                ? counts.running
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
                title={
                  item.id === "active"
                    ? "正在运行的任务数；排队与待重试见上方统计"
                    : undefined
                }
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

          {visibleGroups.map((group) => (
            <TaskGroupCard
              key={group.key}
              group={group}
              pending={pendingKey === group.key}
              busy={clearing}
              confirmingDelete={confirmDeleteKey === group.key}
              onOpenItem={onOpenItem}
              onOpenDetails={openDetails}
              onCancelGroup={(target) =>
                runGroupAction(target.key, target.activeJobs, onCancel)
              }
              onRetryGroup={(target) =>
                runGroupAction(target.key, target.retryJobs, onRetry)
              }
              onRequestDelete={(groupKey) => setConfirmDeleteKey(groupKey)}
              onCancelDelete={() => setConfirmDeleteKey(null)}
              onConfirmDelete={(target) =>
                runGroupAction(target.key, target.jobs, onDelete, () =>
                  setConfirmDeleteKey((current) =>
                    current === target.key ? null : current,
                  ),
                )
              }
            />
          ))}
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
        <TaskDetailsModal
          group={modalGroup}
          selectedJobId={selectedJobId}
          selectedDetail={selectedDetail}
          narratives={narratives}
          closeButtonRef={closeButtonRef}
          onClose={closeModal}
          onSelectJob={selectJobDetails}
          onRetryDetails={(jobId) => loadJobDetails(jobId, { force: true })}
          onRetryNarratives={loadNarratives}
        />
      ) : null}

      {confirmClearOpen ? (
        <div
          className="task-clear-backdrop"
          data-testid="task-clear-backdrop"
          onMouseDown={(event) => {
            if (event.target === event.currentTarget && !clearing) {
              setConfirmClearOpen(false);
            }
          }}
        >
          <div
            className="task-clear-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="task-clear-title"
          >
            <h3 id="task-clear-title">清空全部任务？</h3>
            <p>
              此操作会移除任务中心内的全部任务记录与执行日志；已收入的条目、文件与持久记忆不会受到任何影响。
            </p>
            {activeCount > 0 ? (
              <p className="task-clear-warning" role="note">
                当前仍有 {activeCount}{" "}
                个排队或进行中的任务，清空后其队列记录将被移除，未完成的处理将中止。
              </p>
            ) : null}
            <div className="task-clear-actions">
              <button
                type="button"
                className="ghost-button"
                disabled={clearing}
                onClick={() => setConfirmClearOpen(false)}
              >
                取消
              </button>
              <button
                type="button"
                className="danger-button"
                disabled={clearing}
                onClick={() => void handleConfirmClear()}
              >
                {clearing ? "清空中…" : "确认清空"}
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
