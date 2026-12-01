import type { NarrativesView } from "../../hooks/useNarratives";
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
  if (!itemId) {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <p className="task-narratives-empty">
          该任务不属于信息条目，没有叙事。
        </p>
      </section>
    );
  }

  if (!view || view.state === "loading") {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <p className="settings-loading" role="status">
          正在读取该条目的叙事…
        </p>
      </section>
    );
  }

  if (view.state === "error") {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <ErrorNotice
          compact
          message={view.error ?? "无法读取该条目的叙事。"}
          onRetry={onRetry}
        />
      </section>
    );
  }

  if (view.narratives.length === 0) {
    return (
      <section className="task-narratives" aria-label="叙事">
        <h5>叙事</h5>
        <p className="task-narratives-empty">
          该条目还没有叙事：需要允许云端、配置可用的流水线模型，并重跑流水线。
        </p>
      </section>
    );
  }

  return (
    <section className="task-narratives" aria-label="叙事">
      <h5>叙事（{view.narratives.length}）</h5>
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
              {narrative.itemIds.length} 个条目
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
