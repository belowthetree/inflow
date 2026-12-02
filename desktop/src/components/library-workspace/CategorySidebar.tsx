import type { CategorySummary } from "../../bridge/types";
import type { AsyncState } from "../../hooks/useAsyncResource";
import { ErrorNotice } from "../ErrorNotice";

interface CategorySidebarProps {
  categories: CategorySummary[];
  state: AsyncState;
  error: string | null;
  /** 当前类别；null 表示“全部分类”。 */
  selected: string | null;
  /** 未过滤时的条目数；选中类别后未知全局总数，隐藏而不是误用类别内数量。 */
  totalCount: number | null;
  onSelect: (category: string | null) => void;
  onRetry: () => void;
}

const FOLDER_ICON = (
  <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
    <path
      d="M4 5.5h6l2 2H20v11H4z"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinejoin="round"
    />
  </svg>
);

/**
 * 分类视图左栏：稳定的类别入口。
 *
 * 计数与名称全部来自核心的 `listCategories`，本组件不自行聚合条目；
 * 读取失败时保留上一次成功结果并允许单独重试分类。
 */
export function CategorySidebar({
  categories,
  state,
  error,
  selected,
  totalCount,
  onSelect,
  onRetry,
}: CategorySidebarProps) {
  const loading = state === "loading" && categories.length === 0;
  const empty = state === "ready" && categories.length === 0;

  return (
    <aside className="library-category-panel" aria-label="分类列表">
      <p className="library-section-kicker">信息分类</p>

      {loading ? (
        <p className="library-panel-state" role="status">
          正在读取分类…
        </p>
      ) : null}

      {state === "error" ? (
        <div className="library-panel-error">
          <ErrorNotice
            compact
            message={error ?? "无法读取分类，请稍后重试。"}
            onRetry={onRetry}
            retryLabel="重试分类"
          />
        </div>
      ) : null}

      <div className="library-category-list">
        <button
          type="button"
          className={`library-category-button${selected === null ? " is-active" : ""}`}
          aria-pressed={selected === null}
          onClick={() => onSelect(null)}
        >
          <span className="library-category-glyph">{FOLDER_ICON}</span>
          <span className="library-category-name">全部分类</span>
          {totalCount === null ? null : (
            <span className="library-category-count">{totalCount}</span>
          )}
        </button>

        {categories.map((category) => (
          <button
            key={category.name}
            type="button"
            className={`library-category-button${selected === category.name ? " is-active" : ""}`}
            aria-pressed={selected === category.name}
            onClick={() => onSelect(category.name)}
          >
            <span className="library-category-glyph">{FOLDER_ICON}</span>
            <span className="library-category-name" title={category.name}>
              {category.name}
            </span>
            <span className="library-category-count">{category.count}</span>
          </button>
        ))}
      </div>

      {empty ? (
        <p className="library-panel-state">
          还没有分类：条目完成分类后会自动出现在这里。
        </p>
      ) : null}

      <p className="library-category-note">
        分类提供稳定的浏览入口。选择类别后，仍可继续用关键词缩小范围。
      </p>
    </aside>
  );
}
