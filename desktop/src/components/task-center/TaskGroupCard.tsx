import type { JobGroup } from "../../lib/jobGroups";
import { formatDateTime } from "../../lib/format";

interface TaskGroupCardProps {
  group: JobGroup;
  /** 该组的批量操作正在进行，禁用取消/重试/删除按钮。 */
  pending: boolean;
  /** 任务中心正在清空全部任务，禁用操作按钮。 */
  busy?: boolean;
  confirmingDelete: boolean;
  onOpenItem: (itemId: string) => void;
  onOpenDetails: (group: JobGroup, trigger: HTMLElement) => void;
  onCancelGroup: (group: JobGroup) => void;
  onRetryGroup: (group: JobGroup) => void;
  onRequestDelete: (groupKey: string) => void;
  onCancelDelete: () => void;
  onConfirmDelete: (group: JobGroup) => void;
}

/**
 * 任务中心的聚合卡片：一张卡片对应一个信息条目（或一个无条目的维护任务）。
 *
 * 只展示聚合结果与批量入口；取消/重试/删除的具体调用由父层注入，卡片自身不读取
 * 任务详情，也不改变筛选状态。
 */
export function TaskGroupCard({
  group,
  pending,
  busy = false,
  confirmingDelete,
  onOpenItem,
  onOpenDetails,
  onCancelGroup,
  onRetryGroup,
  onRequestDelete,
  onCancelDelete,
  onConfirmDelete,
}: TaskGroupCardProps) {
  const itemId = group.itemId;
  const actionsDisabled = pending || busy;
  return (
    <article
      className={`task-row task-row-${group.status}`}
      data-testid="task-row"
    >
      <div className="task-row-head">
        <span className={`task-status task-status-${group.status}`}>
          {group.statusLabel}
        </span>
        <span className="task-progress-label">{group.progress}%</span>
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
              <span className="task-type-chip-count">×{chip.count}</span>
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
        {confirmingDelete ? (
          <>
            <span className="task-delete-confirm-text">
              {group.jobs.length > 1
                ? `删除这 ${group.jobs.length} 个任务？`
                : "删除此任务？"}
            </span>
            <button
              type="button"
              className="text-button is-danger text-button-strong"
              disabled={actionsDisabled}
              onClick={() => onConfirmDelete(group)}
            >
              {pending ? "删除中…" : "确认删除"}
            </button>
            <button
              type="button"
              className="text-button"
              disabled={actionsDisabled}
              onClick={onCancelDelete}
            >
              取消
            </button>
          </>
        ) : (
          <>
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
              onClick={(event) => onOpenDetails(group, event.currentTarget)}
            >
              详情
            </button>
            {group.activeJobs.length > 0 ? (
              <button
                type="button"
                className="text-button"
                disabled={actionsDisabled}
                title={`取消该信息 ${group.activeJobs.length} 个进行中任务`}
                onClick={() => onCancelGroup(group)}
              >
                取消
              </button>
            ) : null}
            {group.retryJobs.length > 0 ? (
              <button
                type="button"
                className="text-button text-button-strong"
                disabled={actionsDisabled}
                onClick={() => onRetryGroup(group)}
              >
                重试
              </button>
            ) : null}
            <button
              type="button"
              className="text-button is-danger"
              disabled={actionsDisabled}
              title={
                group.jobs.length > 1
                  ? `删除该信息的 ${group.jobs.length} 个任务记录`
                  : "删除该任务记录"
              }
              onClick={() => onRequestDelete(group.key)}
            >
              删除
            </button>
          </>
        )}
      </div>
    </article>
  );
}
