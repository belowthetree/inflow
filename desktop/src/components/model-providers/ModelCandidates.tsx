import { useI18n } from "../../i18n";
import { filterCandidates } from "../../lib/providerRules";

/** 候选模型区（“可用模型”）的全部依赖。 */
export interface ModelCandidatesProps {
  /** 最近一次获取到的模型；非空时调用方才会渲染本组件。 */
  candidates: string[];
  query: string;
  selected: string[];
  /** 已在模型列表中的模型：默认隐藏、勾选框禁用并标注“已添加”。 */
  enabledModels: string[];
  onQueryChange: (value: string) => void;
  onToggle: (model: string, checked: boolean) => void;
  onSelectAll: (models: string[]) => void;
  onClearSelected: () => void;
  onAddSelected: () => void;
  onClose: () => void;
}

/**
 * 从提供商获取到的模型列表：搜索、勾选与批量加入。
 *
 * 可见子集只由 `filterCandidates` 计算：有关键词时连已添加的模型一起列出
 * （供全选），没有关键词时隐藏已添加项。已添加项的勾选框始终勾选且禁用。
 */
export function ModelCandidates({
  candidates,
  query,
  selected,
  enabledModels,
  onQueryChange,
  onToggle,
  onSelectAll,
  onClearSelected,
  onAddSelected,
  onClose,
}: ModelCandidatesProps) {
  const { t, tPlural } = useI18n();
  const visibleCandidates = filterCandidates(candidates, query, enabledModels);

  return (
    <section
      className="model-candidates"
      aria-label={t("settings.models.candidates.title")}
    >
      <div className="model-candidates-head">
        <div>
          <h4>{t("settings.models.candidates.title")}</h4>
          <p>
            {tPlural("settings.models.candidates.summary", candidates.length)}
          </p>
        </div>
        <button type="button" className="text-button" onClick={onClose}>
          {t("settings.models.candidates.close")}
        </button>
      </div>
      <input
        className="model-candidate-search"
        aria-label={t("settings.models.candidates.searchAria")}
        placeholder={t("settings.models.candidates.searchPlaceholder")}
        value={query}
        onChange={(event) => onQueryChange(event.target.value)}
      />
      <div className="model-candidate-actions">
        <button
          type="button"
          className="text-button"
          onClick={() =>
            onSelectAll(
              visibleCandidates.filter(
                (candidate) => !enabledModels.includes(candidate),
              ),
            )
          }
        >
          {t("settings.models.candidates.selectAll")}
        </button>
        <button type="button" className="text-button" onClick={onClearSelected}>
          {t("settings.models.candidates.clear")}
        </button>
        <button
          type="button"
          className="primary-button primary-button-small"
          disabled={selected.length === 0}
          onClick={onAddSelected}
        >
          {t("settings.models.candidates.addSelected", {
            count: selected.length,
          })}
        </button>
      </div>
      {visibleCandidates.length === 0 ? (
        <p className="settings-hint">{t("settings.models.candidates.empty")}</p>
      ) : (
        <div className="model-candidate-grid">
          {visibleCandidates.map((candidate) => {
            const alreadyAdded = enabledModels.includes(candidate);
            return (
              <label className="model-candidate" key={candidate}>
                <input
                  type="checkbox"
                  checked={alreadyAdded || selected.includes(candidate)}
                  disabled={alreadyAdded}
                  onChange={(event) =>
                    onToggle(candidate, event.target.checked)
                  }
                />
                <span>{candidate}</span>
                {alreadyAdded ? (
                  <small>{t("settings.models.added")}</small>
                ) : null}
              </label>
            );
          })}
        </div>
      )}
    </section>
  );
}
