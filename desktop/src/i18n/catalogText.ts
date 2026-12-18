/**
 * 核心固定 ID 目录、条目来源占位符、内置规范分类与确定性关键词标签的展示层映射。
 *
 * - 核心 DTO 保留原始中文回退文案，SQLite 规范键严禁迁移；
 * - 本模块只按稳定 ID / `labelKind` / 规范存储键做只读展示转换与双向标签/分类输入归一化。
 */
import type {
  EmbeddingModelInfo,
  ItemSource,
  WhisperModelProfileInfo,
} from "../bridge/types";
import { getLocale } from "./locale";
import { MESSAGES } from "./messages";
import type { Locale, NoParamMessageKey } from "./types";

function lookup(locale: Locale, key: NoParamMessageKey): string {
  return MESSAGES[locale][key] ?? MESSAGES["zh-CN"][key];
}

// ---- Pipeline stages & options ----

const STAGE_NAME_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  semantic_classification: "catalog.stage.semantic_classification.name",
  relation_build: "catalog.stage.relation_build.name",
  narrative_update: "catalog.stage.narrative_update.name",
  semantic_index: "catalog.stage.semantic_index.name",
  folder_synthesis: "catalog.stage.folder_synthesis.name",
};

const STAGE_DESC_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  semantic_classification: "catalog.stage.semantic_classification.description",
  relation_build: "catalog.stage.relation_build.description",
  narrative_update: "catalog.stage.narrative_update.description",
  semantic_index: "catalog.stage.semantic_index.description",
  folder_synthesis: "catalog.stage.folder_synthesis.description",
};

const STAGE_OPTION_LABEL_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  "semantic_classification:max_tags":
    "catalog.stage.semantic_classification.option.max_tags.label",
  "semantic_classification:allow_cloud":
    "catalog.stage.semantic_classification.option.allow_cloud.label",
  "relation_build:min_score":
    "catalog.stage.relation_build.option.min_score.label",
  "relation_build:max_candidates":
    "catalog.stage.relation_build.option.max_candidates.label",
  "relation_build:semantic_candidates":
    "catalog.stage.relation_build.option.semantic_candidates.label",
  "relation_build:semantic_min_similarity":
    "catalog.stage.relation_build.option.semantic_min_similarity.label",
  "relation_build:semantic_weight":
    "catalog.stage.relation_build.option.semantic_weight.label",
  "narrative_update:max_narratives":
    "catalog.stage.narrative_update.option.max_narratives.label",
  "narrative_update:max_items":
    "catalog.stage.narrative_update.option.max_items.label",
  "narrative_update:max_purpose_chars":
    "catalog.stage.narrative_update.option.max_purpose_chars.label",
  "narrative_update:allow_cloud":
    "catalog.stage.narrative_update.option.allow_cloud.label",
  "semantic_index:index_categories":
    "catalog.stage.semantic_index.option.index_categories.label",
  "semantic_index:index_tags":
    "catalog.stage.semantic_index.option.index_tags.label",
  "semantic_index:index_narratives":
    "catalog.stage.semantic_index.option.index_narratives.label",
  "semantic_index:max_narratives":
    "catalog.stage.semantic_index.option.max_narratives.label",
  "semantic_index:allow_cloud":
    "catalog.stage.semantic_index.option.allow_cloud.label",
  "folder_synthesis:allow_cloud":
    "catalog.stage.folder_synthesis.option.allow_cloud.label",
};

const STAGE_OPTION_DESC_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  "semantic_classification:max_tags":
    "catalog.stage.semantic_classification.option.max_tags.description",
  "semantic_classification:allow_cloud":
    "catalog.stage.semantic_classification.option.allow_cloud.description",
  "relation_build:min_score":
    "catalog.stage.relation_build.option.min_score.description",
  "relation_build:max_candidates":
    "catalog.stage.relation_build.option.max_candidates.description",
  "relation_build:semantic_candidates":
    "catalog.stage.relation_build.option.semantic_candidates.description",
  "relation_build:semantic_min_similarity":
    "catalog.stage.relation_build.option.semantic_min_similarity.description",
  "relation_build:semantic_weight":
    "catalog.stage.relation_build.option.semantic_weight.description",
  "narrative_update:max_narratives":
    "catalog.stage.narrative_update.option.max_narratives.description",
  "narrative_update:max_items":
    "catalog.stage.narrative_update.option.max_items.description",
  "narrative_update:max_purpose_chars":
    "catalog.stage.narrative_update.option.max_purpose_chars.description",
  "narrative_update:allow_cloud":
    "catalog.stage.narrative_update.option.allow_cloud.description",
  "semantic_index:index_categories":
    "catalog.stage.semantic_index.option.index_categories.description",
  "semantic_index:index_tags":
    "catalog.stage.semantic_index.option.index_tags.description",
  "semantic_index:index_narratives":
    "catalog.stage.semantic_index.option.index_narratives.description",
  "semantic_index:max_narratives":
    "catalog.stage.semantic_index.option.max_narratives.description",
  "semantic_index:allow_cloud":
    "catalog.stage.semantic_index.option.allow_cloud.description",
  "folder_synthesis:allow_cloud":
    "catalog.stage.folder_synthesis.option.allow_cloud.description",
};

export function displayStageName(
  stageId: string | null | undefined,
  fallbackName?: string | null,
  locale: Locale = getLocale(),
): string {
  const key = stageId ? STAGE_NAME_KEYS[stageId] : undefined;
  if (key) {
    return lookup(locale, key);
  }
  const trimmed = fallbackName?.trim();
  if (trimmed) {
    return trimmed;
  }
  return lookup(locale, "catalog.stage.unnamed");
}

export function displayStageDescription(
  stageId: string,
  fallbackDescription: string,
  locale: Locale = getLocale(),
): string {
  const key = STAGE_DESC_KEYS[stageId];
  return key ? lookup(locale, key) : fallbackDescription;
}

export function displayStageOptionLabel(
  stageId: string,
  optionKey: string,
  fallbackLabel: string,
  locale: Locale = getLocale(),
): string {
  const key = STAGE_OPTION_LABEL_KEYS[`${stageId}:${optionKey}`];
  return key ? lookup(locale, key) : fallbackLabel;
}

export function displayStageOptionDescription(
  stageId: string,
  optionKey: string,
  fallbackDescription: string,
  locale: Locale = getLocale(),
): string {
  const key = STAGE_OPTION_DESC_KEYS[`${stageId}:${optionKey}`];
  return key ? lookup(locale, key) : fallbackDescription;
}

// ---- Built-in embedding models & locale recommendation ----

interface EmbeddingKeySet {
  name: NoParamMessageKey;
  description: NoParamMessageKey;
  languages: NoParamMessageKey;
}

const EMBEDDING_MODEL_KEYS: Readonly<Record<string, EmbeddingKeySet>> = {
  "bge-small-zh-v1.5": {
    name: "catalog.embedding.bge-small-zh-v1.5.name",
    description: "catalog.embedding.bge-small-zh-v1.5.description",
    languages: "catalog.embedding.bge-small-zh-v1.5.languages",
  },
  "bge-m3": {
    name: "catalog.embedding.bge-m3.name",
    description: "catalog.embedding.bge-m3.description",
    languages: "catalog.embedding.bge-m3.languages",
  },
  "all-MiniLM-L6-v2": {
    name: "catalog.embedding.all-MiniLM-L6-v2.name",
    description: "catalog.embedding.all-MiniLM-L6-v2.description",
    languages: "catalog.embedding.all-MiniLM-L6-v2.languages",
  },
};

export type EmbeddingModelBadge = "recommended" | "lightweight" | null;

export interface DisplayedEmbeddingModel {
  name: string;
  description: string;
  languages: string;
  badge: EmbeddingModelBadge;
  badgeLabel: string | null;
}

export function isNonChineseLocale(locale: Locale = getLocale()): boolean {
  return locale !== "zh-CN";
}

/**
 * Whether to show the gentle non-Chinese hint suggesting `asrLanguage = "auto"`
 * instead of the built-in `"zh"` default.
 */
export function shouldSuggestAutoAsr(
  asrLanguage: string,
  locale: Locale = getLocale(),
): boolean {
  return locale !== "zh-CN" && asrLanguage.trim().toLowerCase() === "zh";
}

/** Recommended built-in embedding model ID for the active UI locale. */
export function recommendedEmbeddingModelId(
  locale: Locale = getLocale(),
): string {
  return locale === "zh-CN" ? "bge-small-zh-v1.5" : "bge-m3";
}

export function displayEmbeddingModel(
  entry: Pick<EmbeddingModelInfo, "id" | "name" | "description" | "languages">,
  locale: Locale = getLocale(),
): DisplayedEmbeddingModel {
  const keys = EMBEDDING_MODEL_KEYS[entry.id];
  const recommendedId = recommendedEmbeddingModelId(locale);
  let badge: EmbeddingModelBadge = null;
  if (entry.id === recommendedId) {
    badge = "recommended";
  } else if (locale !== "zh-CN" && entry.id === "all-MiniLM-L6-v2") {
    badge = "lightweight";
  }
  const badgeLabel =
    badge === "recommended"
      ? lookup(locale, "catalog.embedding.badge.recommended")
      : badge === "lightweight"
        ? lookup(locale, "catalog.embedding.badge.lightweight")
        : null;
  return {
    name: keys ? lookup(locale, keys.name) : entry.name,
    description: keys ? lookup(locale, keys.description) : entry.description,
    languages: keys ? lookup(locale, keys.languages) : entry.languages,
    badge,
    badgeLabel,
  };
}

/**
 * Place the locale-recommended embedding model first while preserving the
 * relative order of all remaining catalog entries.
 */
export function sortEmbeddingModelsForLocale<T extends { id: string }>(
  entries: readonly T[],
  locale: Locale = getLocale(),
): T[] {
  const preferred = recommendedEmbeddingModelId(locale);
  const index = entries.findIndex((entry) => entry.id === preferred);
  if (index <= 0) {
    return [...entries];
  }
  return [entries[index]!, ...entries.slice(0, index), ...entries.slice(index + 1)];
}

// ---- Built-in Whisper profiles ----

const WHISPER_PROFILE_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  tiny: "catalog.whisper.tiny.label",
  base: "catalog.whisper.base.label",
  small: "catalog.whisper.small.label",
  medium: "catalog.whisper.medium.label",
  "large-v3": "catalog.whisper.large-v3.label",
  "large-v3-turbo": "catalog.whisper.large-v3-turbo.label",
  "large-v3-turbo-q5_0": "catalog.whisper.large-v3-turbo-q5_0.label",
};

export function displayWhisperProfileLabel(
  profile: Pick<WhisperModelProfileInfo, "id" | "label">,
  locale: Locale = getLocale(),
): string {
  const key = WHISPER_PROFILE_KEYS[profile.id];
  return key ? lookup(locale, key) : profile.label;
}

// ---- Built-in provider default label ----

// i18n-allow: core default label from crates/inflow-rag/src/settings/catalog.rs
const CORE_OPENAI_COMPATIBLE_DEFAULT_LABEL = "OpenAI 兼容";

/**
 * Translate the core's hardcoded default label for `openai_compatible`
 * providers while leaving custom user-authored labels untouched.
 */
export function displayProviderDefaultLabel(
  label: string,
  kind?: string | null,
  locale: Locale = getLocale(),
): string {
  if (
    label === CORE_OPENAI_COMPATIBLE_DEFAULT_LABEL &&
    (kind === undefined || kind === null || kind === "openai_compatible")
  ) {
    return lookup(locale, "provider.kind.openai_compatible");
  }
  return label;
}

// ---- ItemSource label_kind placeholders ----

const SOURCE_KIND_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  unknown: "catalog.source.unknown",
  file: "catalog.source.file",
  folder: "catalog.source.folder",
  url: "catalog.source.url",
  manual: "catalog.source.manual",
  selection_popup: "catalog.source.selection_popup",
  browser_extension: "catalog.source.browser_extension",
  os_context_menu: "catalog.source.os_context_menu",
  macos_service: "catalog.source.macos_service",
  subscription_feed: "catalog.source.subscription_feed",
  subscription_email: "catalog.source.subscription_email",
  subscription_webpage: "catalog.source.subscription_webpage",
  subscription_digest: "catalog.source.subscription_digest",
};

export function displaySourceLabel(
  source: Pick<ItemSource, "label" | "labelKind">,
  locale: Locale = getLocale(),
): string {
  const trimmed = source.label.trim();
  if (
    (source.labelKind === "subscription_feed" ||
      source.labelKind === "subscription_email" ||
      source.labelKind === "subscription_webpage" ||
      source.labelKind === "subscription_digest") &&
    trimmed.length > 0 &&
    // i18n-allow: core fallback placeholder label
    trimmed !== "RSS 订阅" &&
    // i18n-allow: core fallback placeholder label
    trimmed !== "邮件订阅" &&
    // i18n-allow: core fallback placeholder label
    trimmed !== "网页监控" &&
    // i18n-allow: core fallback placeholder label
    trimmed !== "订阅简报"
  ) {
    return trimmed;
  }
  const key = source.labelKind ? SOURCE_KIND_KEYS[source.labelKind] : undefined;
  return key ? lookup(locale, key) : source.label;
}

// ---- Canonical built-in categories (9) ----

interface CanonicalCategoryEntry {
  canonical: string;
  key: NoParamMessageKey;
  aliases: readonly string[];
}

const CANONICAL_CATEGORIES: readonly CanonicalCategoryEntry[] = [
  // i18n-allow: canonical category key
  { canonical: "笔记", key: "catalog.category.note", aliases: ["notes", "note"] },
  // i18n-allow: canonical category key
  { canonical: "文档", key: "catalog.category.document", aliases: ["documents", "document"] },
  // i18n-allow: canonical category key
  { canonical: "网页", key: "catalog.category.webpage", aliases: ["webpages", "webpage"] },
  // i18n-allow: canonical category key
  { canonical: "邮件", key: "catalog.category.email", aliases: ["email", "emails", "mail"] },
  // i18n-allow: canonical category key
  { canonical: "图片", key: "catalog.category.image", aliases: ["images", "image"] },
  // i18n-allow: canonical category key
  { canonical: "音视频", key: "catalog.category.media", aliases: ["media"] },
  // i18n-allow: canonical category key
  { canonical: "文件", key: "catalog.category.file", aliases: ["files", "file"] },
  // i18n-allow: canonical category key
  { canonical: "文件夹", key: "catalog.category.folder", aliases: ["folders", "folder"] },
  // i18n-allow: canonical category key
  { canonical: "3D 模型", key: "catalog.category.model3d", aliases: ["3d models", "3d model"] },
  // i18n-allow: canonical category key
  { canonical: "其他", key: "catalog.category.other", aliases: ["other"] },
];

const CATEGORY_KEY_BY_CANONICAL = new Map<string, NoParamMessageKey>(
  CANONICAL_CATEGORIES.map((entry) => [entry.canonical, entry.key]),
);

const CATEGORY_CANONICAL_BY_ALIAS = new Map<string, string>();
for (const entry of CANONICAL_CATEGORIES) {
  CATEGORY_CANONICAL_BY_ALIAS.set(entry.canonical.toLowerCase(), entry.canonical);
  for (const alias of entry.aliases) {
    CATEGORY_CANONICAL_BY_ALIAS.set(alias, entry.canonical);
  }
}

export function displayCategory(
  raw: string,
  locale: Locale = getLocale(),
): string {
  const key = CATEGORY_KEY_BY_CANONICAL.get(raw);
  return key ? lookup(locale, key) : raw;
}

/**
 * Normalize a user-entered category back to its canonical storage key when it
 * matches one of the 9 built-in categories or their English display labels.
 * Free-form custom categories are returned trimmed without modification.
 */
export function normalizeCategoryInput(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "";
  }
  return CATEGORY_CANONICAL_BY_ALIAS.get(trimmed.toLowerCase()) ?? trimmed;
}

// ---- Canonical deterministic keyword tags (13) ----

interface CanonicalTagEntry {
  canonical: string;
  key: NoParamMessageKey;
  aliases: readonly string[];
}

const CANONICAL_TAGS: readonly CanonicalTagEntry[] = [
  // i18n-allow: canonical tag key
  { canonical: "会议", key: "catalog.tag.meeting", aliases: ["meeting", "minutes"] },
  // i18n-allow: canonical tag key
  { canonical: "报告", key: "catalog.tag.report", aliases: ["report"] },
  // i18n-allow: canonical tag key
  { canonical: "合同", key: "catalog.tag.contract", aliases: ["contract", "agreement"] },
  // i18n-allow: canonical tag key
  { canonical: "发票", key: "catalog.tag.invoice", aliases: ["invoice", "receipt"] },
  // i18n-allow: canonical tag key
  { canonical: "简历", key: "catalog.tag.resume", aliases: ["resume", "curriculum vitae"] },
  // i18n-allow: canonical tag key
  { canonical: "方案", key: "catalog.tag.proposal", aliases: ["proposal"] },
  // i18n-allow: canonical tag key
  { canonical: "预算", key: "catalog.tag.budget", aliases: ["budget"] },
  // i18n-allow: canonical tag key
  { canonical: "需求", key: "catalog.tag.requirement", aliases: ["requirement", "prd"] },
  // i18n-allow: canonical tag key
  { canonical: "设计", key: "catalog.tag.design", aliases: ["design"] },
  // i18n-allow: canonical tag key
  { canonical: "总结", key: "catalog.tag.summary", aliases: ["summary", "retrospective"] },
  // i18n-allow: canonical tag key
  { canonical: "教程", key: "catalog.tag.tutorial", aliases: ["tutorial", "guide"] },
  // i18n-allow: canonical tag key
  { canonical: "论文", key: "catalog.tag.paper", aliases: ["paper", "research"] },
  // i18n-allow: canonical tag key
  { canonical: "代码", key: "catalog.tag.code", aliases: ["code"] },
];

const TAG_KEY_BY_CANONICAL = new Map<string, NoParamMessageKey>(
  CANONICAL_TAGS.map((entry) => [entry.canonical, entry.key]),
);

const TAG_CANONICAL_BY_ALIAS = new Map<string, string>();
for (const entry of CANONICAL_TAGS) {
  TAG_CANONICAL_BY_ALIAS.set(entry.canonical.toLowerCase(), entry.canonical);
  for (const alias of entry.aliases) {
    TAG_CANONICAL_BY_ALIAS.set(alias, entry.canonical);
  }
}

export function displayTag(raw: string, locale: Locale = getLocale()): string {
  const key = TAG_KEY_BY_CANONICAL.get(raw);
  return key ? lookup(locale, key) : raw;
}

/**
 * Normalize a user-entered tag back to its canonical storage key when it
 * matches one of the 13 built-in deterministic keyword tags or their English
 * aliases (case-insensitive). Custom and LLM-generated tags pass through.
 */
export function normalizeTagInput(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "";
  }
  return TAG_CANONICAL_BY_ALIAS.get(trimmed.toLowerCase()) ?? trimmed;
}

/** Normalize and deduplicate a list of tags while preserving order. */
export function normalizeTagsInput(tags: readonly string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of tags) {
    const normalized = normalizeTagInput(raw);
    if (!normalized || seen.has(normalized)) {
      continue;
    }
    seen.add(normalized);
    out.push(normalized);
  }
  return out;
}
