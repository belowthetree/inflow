import type { NarrativeSummary } from "../../bridge/types";
import type { LibraryView } from "../../hooks/useLibrary";
import { getLocale, t, toLowerForLocale } from "../../i18n";

/** 三视图页签；顺序与原型一致（全部 / 分类 / 叙事）。 */
export const LIBRARY_VIEW_TABS: { id: LibraryView; label: string }[] = [
  {
    id: "all",
    get label() {
      return t("lib.view.all.label");
    },
  },
  {
    id: "categories",
    get label() {
      return t("lib.view.categories.label");
    },
  },
  {
    id: "narratives",
    get label() {
      return t("lib.view.narratives.label");
    },
  },
];

/** 每个视图的标题与说明，与原型副标题文案一致。 */
export const LIBRARY_VIEW_HEADINGS: Record<
  LibraryView,
  { title: string; description: string }
> = {
  all: {
    get title() {
      return t("lib.view.all.label");
    },
    get description() {
      return t("lib.view.all.desc");
    },
  },
  categories: {
    get title() {
      return t("lib.view.categories.label");
    },
    get description() {
      return t("lib.view.categories.desc");
    },
  },
  narratives: {
    get title() {
      return t("lib.view.narratives.label");
    },
    get description() {
      return t("lib.view.narratives.desc");
    },
  },
};

/**
 * 核心叙事状态的展示标签。
 *
 * 只翻译已知的 `active`/`stale`；未来核心新增状态时保留原始 token，
 * 避免把未知值伪装成已知含义。
 */
export function narrativeStatusLabel(status: string): string {
  if (status === "active") {
    return t("lib.narrative.status.active");
  }
  if (status === "stale") {
    return t("lib.narrative.status.stale");
  }
  return status;
}

/** 叙事的用途缺失时给出可读占位，避免卡片出现空行。 */
export function narrativePurposeLabel(purpose: string): string {
  const trimmed = purpose.trim();
  return trimmed || t("lib.narrative.purposeFallback");
}

/**
 * 叙事视图的本地关键词过滤：标题 / 用途 / 摘要。
 *
 * 叙事列表来自核心的最近 200 条摘要，前端只做这一层过滤，不重新排序、
 * 不重建叙事，也不读取正文。
 */
export function filterNarratives(
  narratives: NarrativeSummary[],
  query: string,
): NarrativeSummary[] {
  const locale = getLocale();
  const keyword = toLowerForLocale(query.trim(), locale);
  if (!keyword) {
    return narratives;
  }
  return narratives.filter((narrative) =>
    toLowerForLocale(
      [narrative.title, narrative.purpose, narrative.summary].join(" "),
      locale,
    ).includes(keyword),
  );
}
