import type { EntitySearchHit } from "../../bridge/types";
import { displayCategory, displayTag, useI18n } from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";

export interface EntityQuickStripProps {
  entities: EntitySearchHit[];
  activeCategory: string | null;
  activeTags: string[];
  onSelectCategory: (category: string) => void;
  onToggleTag: (tag: string) => void;
  onSelectNarrative: (title: string) => void;
}

const KIND_LABEL_KEYS: Record<string, NoParamMessageKey> = {
  category: "search.entity.kind.category",
  tag: "search.entity.kind.tag",
  narrative: "search.entity.kind.narrative",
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
  const { t, locale } = useI18n();
  if (entities.length === 0) {
    return null;
  }

  return (
    <div
      className="entity-quick-strip"
      aria-label={t("search.entity.stripAria")}
    >
      <span className="entity-strip-label">
        {t("search.entity.stripLabel")}
      </span>
      <div className="entity-strip-chips">
        {entities.map((entity) => {
          const rawLabel = entity.title || entity.key;
          const label =
            entity.kind === "category"
              ? displayCategory(rawLabel, locale)
              : entity.kind === "tag"
                ? displayTag(rawLabel, locale)
                : rawLabel;
          const isSelected =
            (entity.kind === "category" && activeCategory === entity.key) ||
            (entity.kind === "tag" && activeTags.includes(entity.key));
          const kindKey = Object.prototype.hasOwnProperty.call(
            KIND_LABEL_KEYS,
            entity.kind,
          )
            ? KIND_LABEL_KEYS[entity.kind]
            : undefined;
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
                  onSelectNarrative(rawLabel);
                }
              }}
            >
              <span className="entity-chip-kind">
                {kindKey ? t(kindKey) : entity.kind}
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
