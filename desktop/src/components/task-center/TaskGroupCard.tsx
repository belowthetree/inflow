import { useI18n } from "../../i18n";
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
  const { t, tPlural } = useI18n();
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
      <div
        className="task-type-chips"
        aria-label={t("task.group.typesAriaLabel")}
      >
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
        aria-label={t("task.group.progressAriaLabel")}
      >
        <span style={{ width: `${group.progress}%` }} />
      </div>
      <p className="task-meta">
        <span>{tPlural("task.group.jobCount", group.jobs.length)}</span>
        <span>
          {t("task.attempts", {
            attempts: group.attempts,
            maxAttempts: group.maxAttempts,
          })}
        </span>
        <span>
          {t("task.group.updatedAt", { time: formatDateTime(group.updatedAt) })}
        </span>
      </p>
      {group.errorJob ? (
        <div className="task-error" role="alert">
          <code>{group.errorJob.errorCode}</code>
          <span>
            {group.errorJob.errorMessage ?? t("task.details.jobFailedFallback")}
          </span>
          {group.failedCount > 1 ? (
            <span className="task-error-more">
              {t("task.group.moreFailed", { count: group.failedCount })}
            </span>
          ) : null}
        </div>
      ) : null}
      <div className="task-actions">
        {confirmingDelete ? (
          <>
            <span className="task-delete-confirm-text">
              {group.jobs.length > 1
                ? t("task.group.confirmDeleteMany", {
                    count: group.jobs.length,
                  })
                : t("task.group.confirmDeleteOne")}
            </span>
            <button
              type="button"
              className="text-button is-danger text-button-strong"
              disabled={actionsDisabled}
              onClick={() => onConfirmDelete(group)}
            >
              {pending
                ? t("task.group.deleting")
                : t("task.group.confirmDelete")}
            </button>
            <button
              type="button"
              className="text-button"
              disabled={actionsDisabled}
              onClick={onCancelDelete}
            >
              {t("task.cancel")}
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
                {t("task.group.viewItem")}
              </button>
            ) : null}
            <button
              type="button"
              className="text-button"
              onClick={(event) => onOpenDetails(group, event.currentTarget)}
            >
              {t("task.group.details")}
            </button>
            {group.activeJobs.length > 0 ? (
              <button
                type="button"
                className="text-button"
                disabled={actionsDisabled}
                title={tPlural(
                  "task.group.cancelTitle",
                  group.activeJobs.length,
                )}
                onClick={() => onCancelGroup(group)}
              >
                {t("task.cancel")}
              </button>
            ) : null}
            {group.retryJobs.length > 0 ? (
              <button
                type="button"
                className="text-button text-button-strong"
                disabled={actionsDisabled}
                onClick={() => onRetryGroup(group)}
              >
                {t("task.retry")}
              </button>
            ) : null}
            <button
              type="button"
              className="text-button is-danger"
              disabled={actionsDisabled}
              title={
                group.jobs.length > 1
                  ? t("task.group.deleteTitleMany", {
                      count: group.jobs.length,
                    })
                  : t("task.group.deleteTitleOne")
              }
              onClick={() => onRequestDelete(group.key)}
            >
              {t("task.delete")}
            </button>
          </>
        )}
      </div>
    </article>
  );
}
