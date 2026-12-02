import type { NarrativeSummary } from "../../bridge/types";
import type { LibraryView } from "../../hooks/useLibrary";

/** 三视图页签；顺序与原型一致（全部 / 分类 / 叙事）。 */
export const LIBRARY_VIEW_TABS: { id: LibraryView; label: string }[] = [
  { id: "all", label: "全部条目" },
  { id: "categories", label: "分类浏览" },
  { id: "narratives", label: "叙事浏览" },
];

/** 每个视图的标题与说明，与原型副标题文案一致。 */
export const LIBRARY_VIEW_HEADINGS: Record<
  LibraryView,
  { title: string; description: string }
> = {
  all: {
    title: "全部条目",
    description: "从最近更新的信息开始浏览",
  },
  categories: {
    title: "分类浏览",
    description: "按稳定的主题入口缩小范围",
  },
  narratives: {
    title: "叙事浏览",
    description: "沿着关联，看见分散记录组成的上下文",
  },
};

/**
 * 核心叙事状态的中文标签。
 *
 * 只翻译已知的 `active`/`stale`；未来核心新增状态时保留原始 token，
 * 避免把未知值伪装成已知含义。
 */
const NARRATIVE_STATUS_LABELS: Record<string, string> = {
  active: "有效",
  stale: "已过期",
};

export function narrativeStatusLabel(status: string): string {
  return NARRATIVE_STATUS_LABELS[status] ?? status;
}

/** 叙事的用途缺失时给出可读占位，避免卡片出现空行。 */
export function narrativePurposeLabel(purpose: string): string {
  const trimmed = purpose.trim();
  return trimmed || "未标注用途";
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
  const keyword = query.trim().toLocaleLowerCase("zh-CN");
  if (!keyword) {
    return narratives;
  }
  return narratives.filter((narrative) =>
    [narrative.title, narrative.purpose, narrative.summary]
      .join(" ")
      .toLocaleLowerCase("zh-CN")
      .includes(keyword),
  );
}
