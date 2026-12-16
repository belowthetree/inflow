import type { NarrativesView } from "../../hooks/useNarratives";
import { useI18n } from "../../i18n";
import { ErrorNotice } from "../ErrorNotice";

interface NarrativeSectionProps {
  itemId: string | null;
  view: NarrativesView | null;
  onRetry: () => void;
}

/**
 * 模态窗右侧顶部的叙事区：展示该条目的全部叙事摘要，与当前选中的任务无关。
 *
 * 只渲染摘要字段（标题、用途、状态、成员数），不渲染叙事正文，也不提供
 * 重建入口；读取失败只重试叙事，不重试任务。
 */
export function NarrativeSection({
  itemId,
  view,
  onRetry,
}: NarrativeSectionProps) {
  const { t, tPlural } = useI18n();
  const heading = t("task.narratives.heading");

  if (!itemId) {
    return (
      <section className="task-narratives" aria-label={heading}>
        <h5>{heading}</h5>
        <p className="task-narratives-empty">{t("task.narratives.noItem")}</p>
      </section>
    );
  }

  if (!view || view.state === "loading") {
    return (
      <section className="task-narratives" aria-label={heading}>
        <h5>{heading}</h5>
        <p className="settings-loading" role="status">
          {t("task.narratives.loading")}
        </p>
      </section>
    );
  }

  if (view.state === "error") {
    return (
      <section className="task-narratives" aria-label={heading}>
        <h5>{heading}</h5>
        <ErrorNotice
          compact
          message={view.error ?? t("task.narratives.loadFailed")}
          onRetry={onRetry}
        />
      </section>
    );
  }

  if (view.narratives.length === 0) {
    return (
      <section className="task-narratives" aria-label={heading}>
        <h5>{heading}</h5>
        <p className="task-narratives-empty">{t("task.narratives.empty")}</p>
      </section>
    );
  }

  return (
    <section className="task-narratives" aria-label={heading}>
      <h5>
        {t("task.narratives.headingWithCount", {
          count: view.narratives.length,
        })}
      </h5>
      <ul className="task-narrative-list">
        {view.narratives.map((narrative) => (
          <li key={narrative.id} className="task-narrative">
            <div className="task-narrative-head">
              <strong>{narrative.title}</strong>
              <span className="task-narrative-status">{narrative.status}</span>
            </div>
            {narrative.purpose ? (
              <p className="task-narrative-purpose" title={narrative.purpose}>
                {narrative.purpose}
              </p>
            ) : null}
            <span className="task-narrative-meta">
              {tPlural("task.narratives.itemCount", narrative.itemIds.length)}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
