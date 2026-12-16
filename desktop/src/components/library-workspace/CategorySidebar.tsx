import type { CategorySummary } from "../../bridge/types";
import type { AsyncState } from "../../hooks/useAsyncResource";
import { displayCategory, useI18n } from "../../i18n";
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
  const { t, locale } = useI18n();
  const loading = state === "loading" && categories.length === 0;
  const empty = state === "ready" && categories.length === 0;

  return (
    <aside
      className="library-category-panel"
      aria-label={t("lib.categories.aria")}
    >
      <p className="library-section-kicker">{t("lib.categories.kicker")}</p>

      {loading ? (
        <p className="library-panel-state" role="status">
          {t("lib.categories.loading")}
        </p>
      ) : null}

      {state === "error" ? (
        <div className="library-panel-error">
          <ErrorNotice
            compact
            message={error ?? t("lib.categories.loadError")}
            onRetry={onRetry}
            retryLabel={t("lib.categories.retry")}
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
          <span className="library-category-name">
            {t("lib.categories.all")}
          </span>
          {totalCount === null ? null : (
            <span className="library-category-count">{totalCount}</span>
          )}
        </button>

        {categories.map((category) => {
          const label = displayCategory(category.name, locale);
          return (
            <button
              key={category.name}
              type="button"
              className={`library-category-button${selected === category.name ? " is-active" : ""}`}
              aria-pressed={selected === category.name}
              onClick={() => onSelect(category.name)}
            >
              <span className="library-category-glyph">{FOLDER_ICON}</span>
              <span className="library-category-name" title={label}>
                {label}
              </span>
              <span className="library-category-count">{category.count}</span>
            </button>
          );
        })}
      </div>

      {empty ? (
        <p className="library-panel-state">{t("lib.categories.empty")}</p>
      ) : null}

      <p className="library-category-note">{t("lib.categories.note")}</p>
    </aside>
  );
}
