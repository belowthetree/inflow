import type { EntitySearchHit } from "../../bridge/types";

export interface EntityQuickStripProps {
  entities: EntitySearchHit[];
  activeCategory: string | null;
  activeTags: string[];
  onSelectCategory: (category: string) => void;
  onToggleTag: (tag: string) => void;
  onSelectNarrative: (title: string) => void;
}

const KIND_LABELS: Record<string, string> = {
  category: "分类",
  tag: "标签",
  narrative: "叙事",
};

/**
 * 实体语义直达条：将 `semanticEntitySearch` 返回的分类、标签与叙事
 * 以轻量化胶囊排列在搜索框下方，点击可直接过滤或跳转。
 */
export function EntityQuickStrip({
  entities,
  activeCategory,
  activeTags,
  onSelectCategory,
  onToggleTag,
  onSelectNarrative,
}: EntityQuickStripProps) {
  if (entities.length === 0) {
    return null;
  }

  return (
    <div className="entity-quick-strip" aria-label="相关分类与标签直达">
      <span className="entity-strip-label">语义直达</span>
      <div className="entity-strip-chips">
        {entities.map((entity) => {
          const label = entity.title || entity.key;
          const isSelected =
            (entity.kind === "category" && activeCategory === entity.key) ||
            (entity.kind === "tag" && activeTags.includes(entity.key));
          return (
            <button
              key={`${entity.kind}:${entity.key}`}
              type="button"
              className={`entity-chip is-${entity.kind}${isSelected ? " is-active" : ""}`}
              onClick={() => {
                if (entity.kind === "category") {
                  onSelectCategory(entity.key);
                } else if (entity.kind === "tag") {
                  onToggleTag(entity.key);
                } else {
                  onSelectNarrative(label);
                }
              }}
            >
              <span className="entity-chip-kind">
                {KIND_LABELS[entity.kind] ?? entity.kind}
              </span>
              <span>{label}</span>
              {entity.itemCount > 0 ? (
                <span className="entity-chip-count">{entity.itemCount}</span>
              ) : null}
            </button>
          );
        })}
      </div>
    </div>
  );
}
