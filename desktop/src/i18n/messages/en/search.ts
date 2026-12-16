import type { zhSearch } from "../zh-CN/search";

export const enSearch = {
  "search.agent.aria": "Agent recommendations",
  "search.agent.title": "Agent Recommendations & Views",
  "search.agent.sub.thinking":
    "Reasoning over local search results to expand recommendations…",
  "search.agent.sub.restoring": "Restoring previous recommendation session…",
  "search.agent.sub.maxSteps.one": "Retrieval step limit reached ({count} step)",
  "search.agent.sub.maxSteps.other":
    "Retrieval step limit reached ({count} steps)",
  "search.agent.sub.done.one":
    "Reasoning complete ({count} step) · All recommendations verified against local library",
  "search.agent.sub.done.other":
    "Reasoning complete ({count} steps) · All recommendations verified against local library",
  "search.agent.sub.idle":
    "Context-aware recommendations grounded in your local library",
  "search.agent.stop": "Stop",
  "search.agent.stepsThinking": "Thinking (in progress)",
  "search.agent.stepsTrace": "Reasoning trace",
  "search.agent.stepCount.one": "{count} step",
  "search.agent.stepCount.other": "{count} steps",
  "search.agent.followUpBadge": "Follow-up",
  "search.agent.streamingPlaceholder": "Thinking and searching related items…",
  "search.agent.citationsAria": "Citations",
  "search.agent.citationsLabel": "Sources",
  "search.agent.followUpFormAria": "Ask Agent a follow-up",
  "search.agent.followUpLabel": "Follow-up question",
  "search.agent.followUpPlaceholder":
    "Ask a follow-up, e.g. compare differences, sort by timeline, or show as a chart…",
  "search.agent.followUpSubmit": "Ask",
  "search.agent.allowWrites":
    "Allow writes for this turn (one-time; resets to read-only after sending)",

  "search.entity.kind.category": "Category",
  "search.entity.kind.tag": "Tag",
  "search.entity.kind.narrative": "Narrative",
  "search.entity.stripAria": "Related categories and tags",
  "search.entity.stripLabel": "Quick jump",

  "search.omni.groupAria": "Input mode",
  "search.omni.modeTitle": "{label}: {hint}",

  "search.secret.badge": "Encrypted locally",
  "search.secretConfirm.aria": "Confirm detected password",
  "search.secretConfirm.title":
    "Possible password detected. Save it as an encrypted password?",
  "search.secretConfirm.descLabel": "Description",
  "search.secretConfirm.descEmpty":
    "No description yet (you can add one after confirming)",
  "search.secretConfirm.credentialLabel": "Credential",
  "search.secretConfirm.maskedLength.one": "{masked} ({count} char)",
  "search.secretConfirm.maskedLength.other": "{masked} ({count} chars)",
  "search.secretConfirm.hideAria": "Hide candidate password",
  "search.secretConfirm.peekAria": "Peek at candidate password",
  "search.secretConfirm.hide": "Hide",
  "search.secretConfirm.peek": "Peek",
  "search.secretConfirm.reject": "Not a password",
  "search.secretConfirm.confirm": "Confirm password",

  "search.mode.hybrid.label": "Hybrid",
  "search.mode.hybrid.hint": "Full-text FTS + vector semantic RRF fusion",
  "search.mode.fts.label": "Text",
  "search.mode.fts.hint": "Exact keyword full-text matching",
  "search.mode.vector.label": "Semantic",
  "search.mode.vector.hint": "Vector similarity semantic matching",

  "search.format.all": "All formats",
  "search.format.excel": "Excel",
  "search.format.secret": "Password",

  "search.hero.placeholder.secret":
    "Enter a searchable description for this password…",
  "search.hero.placeholder.captureText":
    "Type or paste a note, article, or link ({shortcut} to save)…",
  "search.hero.placeholder.search":
    "Search local notes, docs, images, passwords… Press Enter to ask Agent",
  "search.hero.placeholder.auto":
    "Search local items, paste a link, or jot something down…",
  "search.hero.filterAria": "Search mode and filters",
  "search.hero.filterTitle":
    "Switch Hybrid/Text/Semantic mode or filter by category, format, or tag",
  "search.hero.askAgentTitle": "Press Enter to ask Agent for new recommendations",
  "search.hero.thinking": "Thinking…",
  "search.hero.askAgent": "↵ Ask Agent",
  "search.hero.formAria.quick": "Quick search",
  "search.hero.formAria.main": "Main search",
  "search.hero.inputLabel":
    "Search local items or press Enter to ask Agent",
  "search.hero.clearAria": "Clear search",
  "search.hero.clearTitle": "Clear input",
  "search.hero.secretLabel": "Password",
  "search.hero.secretPlaceholder":
    "Enter password to save (encrypted locally only)",
  "search.hero.secretNote":
    "Passwords are encrypted locally and never sent to cloud models or saved to search history.",
  "search.hero.urlDetected":
    "Standalone URL detected. Submit to save as a webpage card and fetch its content.",
  "search.hero.urlDuplicate": "Already in library",
  "search.hero.urlViewDetail": "View details",
  "search.hero.urlSearchInLibrary": "Search this link",
  "search.hero.linksDetectedTruncated":
    "Detected {total} links. Saved as text; only the first {max} links will be fetched automatically as child items.",
  "search.hero.linksDetected.one":
    "Detected {count} link. It will be fetched automatically as a child item with a quick link.",
  "search.hero.linksDetected.other":
    "Detected {count} links. They will be fetched automatically as child items with quick links.",
  "search.hero.titleLabel": "Title (optional)",
  "search.hero.titlePlaceholder.url":
    "Title (optional; fetched from webpage automatically)",
  "search.hero.titlePlaceholder.text":
    "Title (optional; defaults to first line)",
  "search.hero.picking": "Selecting…",
  "search.hero.pickFiles": "Choose files…",
  "search.hero.pickFolder": "Choose folder…",
  "search.hero.hideTitle": "Hide title",
  "search.hero.addTitle": "+ Title",
  "search.hero.allowCloud.secret":
    "Allow cloud models to process this description (password is never uploaded)",
  "search.hero.allowCloud.url":
    "Allow cloud models to summarize and categorize this webpage",
  "search.hero.allowCloud.text": "Allow cloud models to process this item",
  "search.hero.switchToSearch": "Search instead",
  "search.hero.saving": "Saving…",
  "search.hero.saveWebpage": "Save webpage",
  "search.hero.saveItem": "Save to library",
  "search.hero.multilineHint":
    "Multiline search · Enter to ask Agent · {shortcut} to save",
  "search.hero.saveItemPlus": "+ Save to library",

  "search.filter.activeAria": "Active filters",
  "search.filter.chip.mode": "Mode: {label} ×",
  "search.filter.chip.category": "Category: {category} ×",
  "search.filter.chip.format": "Format: {label} ×",
  "search.filter.resetAll": "Reset all",
  "search.filter.panelAria": "Search mode and filter panel",
  "search.filter.channelLabel": "Search channel",
  "search.filter.modeGroupAria": "Search mode",
  "search.filter.formatLabel": "File / content format",
  "search.filter.categoryLabel": "Category",
  "search.filter.allCategories": "All categories",
  "search.filter.tagLabel": "Tags (AND)",
  "search.filter.tagInputAria": "Add tag filter",
  "search.filter.tagInputPlaceholder": "Type a tag and press Enter",
  "search.filter.tagAdd": "Add",

  "search.view.auto": "Auto",
  "search.view.list": "List",
  "search.view.grid": "Grid",
  "search.view.gallery": "Gallery",

  "search.split.combined": "Combined",
  "search.split.agent": "Agent only",
  "search.split.local": "Local results",

  "search.home.aria.idle": "inflow search home",
  "search.home.aria.browse": "Local library browser",
  "search.home.aria.results": "Search results and Agent recommendations",
  "search.home.tagline":
    "Save first, understand later · Search locally, ask Agent, capture anytime",
  "search.home.idleHint":
    "Drop files or folders here · Switch modes on the left · Ctrl + Enter to save directly",
  "search.home.quickBrowseAria": "Quick browse local library",
  "search.home.browse.all.title": "All items",
  "search.home.browse.all.subtitle": "Notes & files",
  "search.home.browse.categories.title": "Categories",
  "search.home.browse.categories.subtitle": "By category",
  "search.home.browse.narratives.title": "Narratives",
  "search.home.browse.narratives.subtitle": "By topic",
  "search.home.quickCategoriesAria": "Quick categories",
  "search.home.quickCategoriesLabel": "Browse by category:",
  "search.home.backToHome": "← Back to home",
  "search.home.browseHint":
    "Type to switch back to live text + vector search anytime",

  "search.results.splitAria": "Result view switch",
  "search.results.loading": "Searching locally with text + vector…",
  "search.results.hitCount.one": "{count} local match",
  "search.results.hitCount.other": "{count} local matches",
  "search.results.captureCurrent": "+ Save current text",
  "search.results.viewModeAria": "Result layout",
  "search.results.localSectionAria": "Local database search results",
  "search.results.localHeading.one": "Local database match ({count})",
  "search.results.localHeading.other": "Local database matches ({count})",
  "search.results.localSubheading": "Live full-text FTS + vector semantic results",

  "search.agentCta.prefix": "Press ",
  "search.agentCta.suffix.one":
    " to send to Agent to reason over {count} local match, deduplicate, and generate rich recommendations",
  "search.agentCta.suffix.other":
    " to send to Agent to reason over {count} local matches, deduplicate, and generate rich recommendations",
  "search.agentCta.button": "Ask Agent",
} as const satisfies Record<keyof typeof zhSearch, string>;
