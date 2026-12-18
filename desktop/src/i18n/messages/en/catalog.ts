import type { zhCatalog } from "../zh-CN/catalog";

export const enCatalog = {
  // ---- Pipeline stages & options (5 stages, 17 options) ----
  "catalog.stage.unnamed": "Unnamed stage",

  "catalog.stage.semantic_classification.name": "Agent Classification",
  "catalog.stage.semantic_classification.description":
    "Reads the item to assign a category and keyword tags.",
  "catalog.stage.semantic_classification.option.max_tags.label": "Max tags",
  "catalog.stage.semantic_classification.option.max_tags.description":
    "Maximum number of tags kept from a single classification run.",
  "catalog.stage.semantic_classification.option.allow_cloud.label":
    "Allow cloud models",
  "catalog.stage.semantic_classification.option.allow_cloud.description":
    "Allowed by default, while still respecting each item's cloud policy; secret content is never sent.",

  "catalog.stage.relation_build.name": "Dynamic Relations",
  "catalog.stage.relation_build.description":
    "Rebuilds links and evidence for the item using shared categories and tags.",
  "catalog.stage.relation_build.option.min_score.label": "Minimum relation score",
  "catalog.stage.relation_build.option.min_score.description":
    "Matching category adds 0.4; each shared tag adds 0.3.",
  "catalog.stage.relation_build.option.max_candidates.label": "Max candidates",
  "catalog.stage.relation_build.option.max_candidates.description":
    "Maximum number of top-scoring relations kept per rebuild.",
  "catalog.stage.relation_build.option.semantic_candidates.label":
    "Max semantic candidates",
  "catalog.stage.relation_build.option.semantic_candidates.description":
    "Maximum stored semantic neighbors included per rebuild; set to 0 to disable.",
  "catalog.stage.relation_build.option.semantic_min_similarity.label":
    "Min semantic similarity",
  "catalog.stage.relation_build.option.semantic_min_similarity.description":
    "Minimum cosine similarity for a semantic neighbor to be included.",
  "catalog.stage.relation_build.option.semantic_weight.label": "Semantic weight",
  "catalog.stage.relation_build.option.semantic_weight.description":
    "Set to 0 to disable the semantic channel; when enabled, similarity only boosts scores without lowering existing tag scores.",

  "catalog.stage.narrative_update.name": "Narrative Update",
  "catalog.stage.narrative_update.description":
    "Identifies likely purposes across related items and updates the narrative index.",
  "catalog.stage.narrative_update.option.max_narratives.label": "Max narratives",
  "catalog.stage.narrative_update.option.max_narratives.description":
    "Maximum narratives updated per run for a connected group of items.",
  "catalog.stage.narrative_update.option.max_items.label":
    "Max items per narrative",
  "catalog.stage.narrative_update.option.max_items.description":
    "Maximum items sent to the model and referenced by a single narrative.",
  "catalog.stage.narrative_update.option.max_purpose_chars.label":
    "Max purpose length",
  "catalog.stage.narrative_update.option.max_purpose_chars.description":
    "Maximum character length for a narrative purpose, applied to prompts, tool constraints, and validation.",
  "catalog.stage.narrative_update.option.allow_cloud.label":
    "Allow cloud models",
  "catalog.stage.narrative_update.option.allow_cloud.description":
    "Allowed by default; the target and every referenced item must individually allow cloud processing, and secret content is never sent.",

  "catalog.stage.semantic_index.name": "Semantic Entity Index",
  "catalog.stage.semantic_index.description":
    "Embeds the item's category, tags, and narratives for semantic entity search.",
  "catalog.stage.semantic_index.option.index_categories.label":
    "Index categories",
  "catalog.stage.semantic_index.option.index_categories.description":
    "Generate embeddings for the item's category label.",
  "catalog.stage.semantic_index.option.index_tags.label": "Index tags",
  "catalog.stage.semantic_index.option.index_tags.description":
    "Generate embeddings for each tag on the item.",
  "catalog.stage.semantic_index.option.index_narratives.label":
    "Index narratives",
  "catalog.stage.semantic_index.option.index_narratives.description":
    "Generate embeddings for the titles and summaries of associated narratives.",
  "catalog.stage.semantic_index.option.max_narratives.label": "Max narratives",
  "catalog.stage.semantic_index.option.max_narratives.description":
    "Maximum associated narratives embedded per run.",
  "catalog.stage.semantic_index.option.allow_cloud.label":
    "Allow cloud embedding models",
  "catalog.stage.semantic_index.option.allow_cloud.description":
    "Allowed by default while respecting each item's cloud policy; local_only items are never sent to remote embeddings.",

  "catalog.stage.folder_synthesis.name": "Folder Synthesis",
  "catalog.stage.folder_synthesis.description":
    "Reads folder statistics and key file excerpts to produce an overview, subfolder roles, and recommended files.",
  "catalog.stage.folder_synthesis.option.allow_cloud.label":
    "Allow cloud models",
  "catalog.stage.folder_synthesis.option.allow_cloud.description":
    "Allowed by default while respecting the folder's cloud policy; absolute paths and sensitive files are never sent.",

  // ---- Built-in embedding models (3) ----
  "catalog.embedding.badge.recommended": "Recommended",
  "catalog.embedding.badge.lightweight": "Lightweight English",

  "catalog.embedding.bge-small-zh-v1.5.name": "BGE Small Chinese",
  "catalog.embedding.bge-small-zh-v1.5.description":
    "Compact, fast embedding model tuned for Chinese text.",
  "catalog.embedding.bge-small-zh-v1.5.languages": "Chinese",

  "catalog.embedding.bge-m3.name": "BGE-M3 Multilingual",
  "catalog.embedding.bge-m3.description":
    "Highest-quality multilingual model with an 8192-token context window; larger download and memory footprint.",
  "catalog.embedding.bge-m3.languages": "Multilingual (incl. EN / ZH)",

  "catalog.embedding.all-MiniLM-L6-v2.name": "MiniLM English",
  "catalog.embedding.all-MiniLM-L6-v2.description":
    "Smallest, fastest English-only model; good lightweight option for low-memory or low-disk devices.",
  "catalog.embedding.all-MiniLM-L6-v2.languages": "English",

  // ---- Built-in Whisper profiles (7) ----
  "catalog.whisper.tiny.label": "tiny (75 MiB, fallback, fastest)",
  "catalog.whisper.base.label": "base (142 MiB, lightweight)",
  "catalog.whisper.small.label": "small (466 MiB, balanced entry)",
  "catalog.whisper.medium.label": "medium (1.5 GiB, high quality)",
  "catalog.whisper.large-v3.label": "large-v3 (2.9 GiB, highest quality)",
  "catalog.whisper.large-v3-turbo.label":
    "large-v3-turbo (1.5 GiB, fast & accurate)",
  "catalog.whisper.large-v3-turbo-q5_0.label":
    "large-v3-turbo-q5_0 (547 MiB, recommended balance)",

  // ---- ItemSource label_kind placeholders (9) ----
  "catalog.source.unknown": "Unknown source",
  "catalog.source.file": "Local file",
  "catalog.source.folder": "Local folder",
  "catalog.source.url": "Web link",
  "catalog.source.manual": "Manual input",
  "catalog.source.selection_popup": "Selection capture",
  "catalog.source.browser_extension": "Browser extension",
  "catalog.source.os_context_menu": "Context menu",
  "catalog.source.macos_service": "System service",
  "catalog.source.subscription_feed": "RSS feed",
  "catalog.source.subscription_email": "Email subscription",
  "catalog.source.subscription_webpage": "Web Watch",
  "catalog.source.subscription_digest": "Subscription Digest",

  // ---- Canonical built-in categories (10) ----
  "catalog.category.note": "Notes",
  "catalog.category.document": "Documents",
  "catalog.category.webpage": "Webpages",
  "catalog.category.email": "Emails",
  "catalog.category.image": "Images",
  "catalog.category.media": "Media",
  "catalog.category.file": "Files",
  "catalog.category.folder": "Folders",
  "catalog.category.model3d": "3D Models",
  "catalog.category.other": "Other",

  // ---- Canonical deterministic keyword tags (13) ----
  "catalog.tag.meeting": "meeting",
  "catalog.tag.report": "report",
  "catalog.tag.contract": "contract",
  "catalog.tag.invoice": "invoice",
  "catalog.tag.resume": "resume",
  "catalog.tag.proposal": "proposal",
  "catalog.tag.budget": "budget",
  "catalog.tag.requirement": "requirement",
  "catalog.tag.design": "design",
  "catalog.tag.summary": "summary",
  "catalog.tag.tutorial": "tutorial",
  "catalog.tag.paper": "paper",
  "catalog.tag.code": "code",
} as const satisfies Record<keyof typeof zhCatalog, string>;
