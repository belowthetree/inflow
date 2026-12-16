import type { zhSettings } from "../zh-CN/settings";

export const enSettings = {
  "settings.general.title": "General",
  "settings.general.subtitle":
    "Manage inflow's interface language, startup behavior, and background presence.",
  "settings.general.tabDescription": "Language, startup & updates",
  "settings.general.loading": "Loading general settings…",
  "settings.general.loadError": "Unable to load launch-at-login settings.",
  "settings.general.saveError": "Failed to save launch-at-login settings.",
  "settings.general.resetSuccess": "General settings reset to defaults.",
  "settings.general.badge.syncError": "Sync error",
  "settings.general.badge.unregistered": "Not registered",
  "settings.general.autostart.label": "Launch at login",
  "settings.general.autostart.descMac":
    "Start silently after signing in to macOS, staying in the menu bar and floating tile (enabled by default).",
  "settings.general.autostart.descWin":
    "Start silently after signing in to Windows, staying in the system tray and floating tile (enabled by default).",
  "settings.general.autostart.enabledNotice": "Launch at login enabled.",
  "settings.general.autostart.disabledNotice": "Launch at login disabled.",
  "settings.general.autostart.hintMac":
    "Registers inflow as a LaunchAgent for the current macOS user only. Stored on this Mac and not synced with your library.",
  "settings.general.autostart.hintWin":
    "Registers inflow as a startup entry for the current Windows user only. Stored on this PC and not synced with your library.",
  "settings.locale.heading": "Language",
  "settings.locale.interfaceLabel": "Interface language",
  "settings.locale.interfaceHint":
    "Stored on this device only and not synced with your library. Takes effect immediately across all windows.",
  "settings.locale.systemOption": "Follow system ({language})",
  "settings.locale.aiLabel": "AI output language",
  "settings.locale.aiHint":
    "Applies only to future answers, classifications, narratives, and folder analyses. Existing items are not re-run or modified. Saved with this library.",
  "settings.locale.ai.follow_content": "Follow content language (default)",
  "settings.locale.ai.follow_ui": "Follow interface language",
  "settings.locale.ai.zh-CN": "简体中文",
  "settings.locale.ai.en": "English",
  "settings.locale.loadError": "Unable to load language settings.",
  "settings.locale.saveError": "Failed to save language settings.",
  "settings.locale.savedNotice": "Language settings updated.",

  "settings.dialog.title": "Settings",
  "settings.dialog.subtitle":
    "Manage model connections, storage & engines, pipeline, memory, startup, and preferences.",
  "settings.dialog.closeAria": "Close settings",
  "settings.dialog.tabsAria": "Settings sections",
  "settings.dialog.mockNote":
    "In-memory mock preview: changes apply to this instance only and will not be saved to disk or connect to real services.",
  "settings.dialog.section.model.label": "Models & Web",
  "settings.dialog.section.model.description": "Providers, keys & fetch",
  "settings.dialog.section.dataEngine.label": "Data & Engine",
  "settings.dialog.section.dataEngine.description": "Storage, parsing & vectors",
  "settings.dialog.section.pipeline.label": "Pipeline",
  "settings.dialog.section.pipeline.description": "Stages, links & narratives",
  "settings.dialog.section.watch.label": "Watch & Power",
  "settings.dialog.section.watch.description": "File watch & power",
  "settings.dialog.section.memory.label": "Memory",
  "settings.dialog.section.memory.description": "Capture, entries & feedback",
  "settings.dialog.section.quickSearch.label": "Quick Search",
  "settings.dialog.section.quickSearch.description": "Global shortcut & popup",
  "settings.dialog.section.quickCapture.label": "Capture",
  "settings.dialog.section.quickCapture.description":
    "Selection, browser & menu",
  "settings.dialog.section.icon.label": "Icon & Tile",
  "settings.dialog.section.icon.description": "Background colors",

  "settings.modelWebTools.title": "Models & Web",
  "settings.modelWebTools.subtitle":
    "Manage chat and pipeline model providers, API keys, and DeepSeek web fetch tools.",
  "settings.modelWebTools.navAria": "Models & Web subsections",
  "settings.modelWebTools.sub.providers": "Model Providers",
  "settings.modelWebTools.sub.webTools": "Web Tools",

  "settings.models.title": "Model Providers",
  "settings.models.subtitle":
    "Save multiple providers; Agent and answers use the active model of the current provider.",
  "settings.models.badge.offline": "Offline",
  "settings.models.badge.available": "Ready",
  "settings.models.badge.notReady": "Not ready",
  "settings.models.loading": "Loading model settings…",
  "settings.models.empty.title": "No providers yet",
  "settings.models.empty.description":
    "Add OpenCode Go, OpenAI-compatible, or Ollama to use models in Agent.",
  "settings.models.action.reloading": "Loading…",
  "settings.models.action.reload": "Reload",
  "settings.models.action.reset": "Discard changes",
  "settings.models.action.cancel": "Cancel",
  "settings.models.action.saving": "Saving…",
  "settings.models.action.save": "Save settings",
  "settings.models.action.collapse": "Collapse",
  "settings.models.action.delete": "Delete",
  "settings.models.added": "Added",
  "settings.models.field.label": "Display name",
  "settings.models.field.kind": "Type",
  "settings.models.field.model": "Model",
  "settings.models.field.modelPlaceholder": "Model ID",
  "settings.models.field.apiKeyEnv": "API key env var",
  "settings.models.add.title": "Add provider",
  "settings.models.add.subtitle":
    "Choose a built-in preset or add a custom OpenAI-compatible / Ollama endpoint.",
  "settings.models.add.open": "Add",
  "settings.models.add.modesAria": "Add method",
  "settings.models.add.modePreset": "From preset",
  "settings.models.add.modeCustom": "Custom",
  "settings.models.add.baseUrlRequired": "Base URL required",
  "settings.models.add.customLabelAria": "Custom display name",
  "settings.models.add.customLabelPlaceholder": "e.g. Local gateway",
  "settings.models.add.customKindAria": "Custom provider type",
  "settings.models.add.customModelAria": "Custom model",
  "settings.models.add.customBaseUrlAria": "Custom Base URL",
  "settings.models.add.customApiKeyEnvAria": "Custom API key env var",
  "settings.models.add.submitCustom": "Add custom provider",
  "settings.models.candidates.title": "Available models",
  "settings.models.candidates.summary.one":
    "Returned {count} model; select to add to the list above.",
  "settings.models.candidates.summary.other":
    "Returned {count} models; select to add to the list above.",
  "settings.models.candidates.close": "Close",
  "settings.models.candidates.searchAria": "Search models",
  "settings.models.candidates.searchPlaceholder": "Search models…",
  "settings.models.candidates.selectAll": "Select all",
  "settings.models.candidates.clear": "Clear",
  "settings.models.candidates.addSelected": "Add selected ({count})",
  "settings.models.candidates.empty": "No more models to add.",
  "settings.models.card.current": "Current",
  "settings.models.card.edit": "Edit",
  "settings.models.card.setCurrent": "Set current",
  "settings.models.card.noModel": "No model selected",
  "settings.models.card.noBaseUrl": "No Base URL",
  "settings.models.card.noEnv": "No env var",
  "settings.models.card.deleteConfirm":
    "Delete \"{label}\" and its stored key? Takes effect after saving.",
  "settings.models.card.confirmDelete": "Confirm delete",
  "settings.models.editor.kindAria": "Provider type",
  "settings.models.editor.reasoningEffort": "Reasoning effort",
  "settings.models.editor.newApiKeyAria": "New API key",
  "settings.models.editor.keyKeepPlaceholder": "Leave blank to keep current key",
  "settings.models.editor.keyInputPlaceholder": "Enter API key",
  "settings.models.editor.hideKey": "Hide",
  "settings.models.editor.showKey": "Show",
  "settings.models.editor.reasoningHint":
    "No reasoning parameter is sent by default; supported levels depend on the model.",
  "settings.models.editor.visionLabel": "Image understanding",
  "settings.models.editor.visionHint":
    "Enabled by default. Multimodal models can view retrieved image previews directly; unsupported models automatically fall back to text.",
  "settings.models.editor.keyConfigured": "Configured",
  "settings.models.editor.keyStatus": "{status} · {source}",
  "settings.models.editor.keyStatusPending":
    "{status} · {source} · New key pending save",
  "settings.models.editor.clearKeyLabel": "Clear this provider's API key",
  "settings.models.editor.clearKeyHint":
    "Removed only when checked and saved; blank input will not overwrite the key.",
  "settings.models.editor.goEndpointWarning":
    "OpenCode Go keys work only with the dedicated Go endpoint (https://opencode.ai/inference/go/…). The current Base URL points elsewhere; pay-as-you-go endpoints return 402 when out of balance, or 403 for a plan mismatch.",
  "settings.models.editor.useGoEndpoint": "Use Go endpoint",
  "settings.models.editor.modelsAria": "Model list",
  "settings.models.editor.modelsTitle": "Models",
  "settings.models.editor.modelsHint":
    "Select a radio button to set the active model; keep at least one model.",
  "settings.models.editor.addModel": "Add model",
  "settings.models.editor.modelsEmpty":
    "No models yet; add one manually or fetch the list from the provider.",
  "settings.models.editor.setCurrentModelAria": "Set active model {model}",
  "settings.models.editor.modelRowAria": "Model {index}",
  "settings.models.editor.modelEnabled": "Enabled",
  "settings.models.editor.deleteModelAria": "Delete model {model}",
  "settings.models.editor.fetching": "Fetching…",
  "settings.models.editor.fetchModels": "Fetch models",
  "settings.models.editor.probing": "Testing…",
  "settings.models.editor.testConnection": "Test connection",

  "settings.pipeline.title": "Pipeline",
  "settings.pipeline.subtitle":
    "New items run sequentially through Agent semantic classification, dynamic linking, and narrative updates. Each stage can be toggled and configured independently.",
  "settings.pipeline.mockNote":
    "Mock preview: pipeline changes apply only to this instance in memory and do not touch disk or the real core.",
  "settings.pipeline.validation.requiredNumber": "Enter a number.",
  "settings.pipeline.validation.invalidNumber": "Enter a valid number.",
  "settings.pipeline.validation.invalidInteger": "Enter an integer.",
  "settings.pipeline.model.sectionAria": "Pipeline model settings",
  "settings.pipeline.model.title": "Pipeline model",
  "settings.pipeline.model.subtitle":
    "Applies only to classification and narratives; does not change the active Agent/Q&A model.",
  "settings.pipeline.model.loading": "Loading pipeline model…",
  "settings.pipeline.model.followActive": "Follow active model",
  "settings.pipeline.model.noProviders": "No model providers configured yet",
  "settings.pipeline.model.saving": "Saving pipeline model…",
  "settings.pipeline.enable.label": "Enable pipeline",
  "settings.pipeline.enable.hint":
    "When disabled, new jobs are recorded as no_work without running stages; past runs, links, and narratives are kept.",
  "settings.pipeline.stage.ordinal": "Stage {ordinal}",
  "settings.pipeline.stage.toggleAria": "{name} · Enable stage",
  "settings.pipeline.stage.enabled": "Enabled",
  "settings.pipeline.stage.disabled": "Disabled",
  "settings.pipeline.savedMock":
    "Updated pipeline settings for this mock instance; nothing is written to disk or applied to the real core.",
  "settings.pipeline.saved":
    "Pipeline settings saved. Disabling affects future runs only and does not delete past runs, links, or narratives.",
  "settings.pipeline.saveError": "Failed to save pipeline settings.",
  "settings.pipeline.reload": "Reload",
  "settings.pipeline.saving": "Saving…",
  "settings.pipeline.save": "Save pipeline settings",
  "settings.pipeline.loading": "Loading pipeline settings…",

  "settings.dataEngine.title": "Data & Engine",
  "settings.dataEngine.subtitle":
    "Manage the local data directory, parsing engines (OCR / ASR / 3D), and vector search index.",
  "settings.dataEngine.navAria": "Data & Engine subsections",
  "settings.dataEngine.sub.storage": "Storage",
  "settings.dataEngine.sub.parsing": "Parsing",
  "settings.dataEngine.sub.embedding": "Vector Search",

  "settings.embedding.title": "Vector Search",
  "settings.embedding.subtitle":
    "Choose the embedding model for search: connect an external provider, or run locally in the app (requires downloading a model; data stays on this device).",
  "settings.embedding.loading":
    "Loading embedding settings and model catalog…",
  "settings.embedding.loadError": "Unable to load embedding settings.",
  "settings.embedding.mockHint":
    "Browser preview updates in-memory settings for this instance only; model downloads and real inference require the desktop app.",
  "settings.embedding.provider.localHashing":
    "Built-in hashing (offline fallback)",
  "settings.embedding.provider.builtinOnnx": "In-app local inference",
  "settings.embedding.provider.openaiCompatible": "OpenAI-compatible service",
  "settings.embedding.provider.ollamaLocal": "Ollama (local service)",
  "settings.embedding.vectorStatus.ready": "Ready",
  "settings.embedding.vectorStatus.building": "Building",
  "settings.embedding.vectorStatus.empty": "Not built",
  "settings.embedding.vectorStatus.disabled": "Disabled",
  "settings.embedding.mode.legend": "Inference mode",
  "settings.embedding.mode.builtinHint":
    "Download an ONNX model to run locally, fully offline, without sending content.",
  "settings.embedding.mode.providerLabel": "External provider",
  "settings.embedding.mode.providerHint":
    "Generate embeddings via Ollama or an OpenAI-compatible service; remote services receive your content and queries.",
  "settings.embedding.builtin.title": "Local models",
  "settings.embedding.builtin.current": "Current: {provider}",
  "settings.embedding.builtin.hint":
    "Models are downloaded only to models/embeddings in your data directory; changing the model or dimensions requires rebuilding the vector index.",
  "settings.embedding.model.inUseBadge": "In use",
  "settings.embedding.model.inUseButton": "In use",
  "settings.embedding.model.use": "Use model",
  "settings.embedding.model.verify": "Verify",
  "settings.embedding.model.delete": "Delete",
  "settings.embedding.model.deleteActiveTitle":
    "Cannot delete the active model",
  "settings.embedding.model.download": "Download model",
  "settings.embedding.model.downloadMockTitle":
    "Model downloads are unavailable in browser preview",
  "settings.embedding.meta.model": "Model",
  "settings.embedding.meta.dimensions": "Dimensions",
  "settings.embedding.meta.context": "Context",
  "settings.embedding.meta.size": "Size",
  "settings.embedding.meta.languages": "Languages",
  "settings.embedding.meta.license": "License",
  "settings.embedding.download.progressAria": "{name} download progress",
  "settings.embedding.download.bytesProgress":
    "{downloaded} / {total} ({percent}%)",
  "settings.embedding.download.preparing": "Preparing",
  "settings.embedding.download.cancel": "Cancel download",
  "settings.embedding.device.title": "Inference device",
  "settings.embedding.device.autoMacLabel": "Auto (Apple Silicon CPU)",
  "settings.embedding.device.autoMacHint":
    "Use native ONNX Runtime CPU inference on Apple Silicon.",
  "settings.embedding.device.autoLabel": "Auto (prefer GPU)",
  "settings.embedding.device.autoHint":
    "Run on GPU with DirectML; automatically fall back to CPU if unavailable.",
  "settings.embedding.device.cpuLabel": "CPU only",
  "settings.embedding.device.cpuMacHint": "Always use CPU inference.",
  "settings.embedding.device.cpuHint":
    "Always use CPU; useful when the GPU is busy or has driver issues.",
  "settings.embedding.device.runtimeGpuDirectml": "GPU (DirectML)",
  "settings.embedding.device.runtimeCpuApple": "CPU (Apple Silicon)",
  "settings.embedding.device.runtimeUnloaded":
    "Not loaded yet (decided on first embed)",
  "settings.embedding.device.lockedHint":
    "Currently using built-in hashing. Select a local model to configure the inference device.",
  "settings.embedding.device.current": "Current device: {device}",
  "settings.embedding.device.currentWithReason":
    "Current device: {device}; {reason}",
  "settings.embedding.device.savedNotice":
    "Inference device saved; rebuilding the vector index is recommended.",
  "settings.embedding.external.title": "External embedding provider",
  "settings.embedding.external.hint":
    "Dimensions must match the model's actual output; a mismatch will fail the entire index generation.",
  "settings.embedding.external.providerLabel": "Provider",
  "settings.embedding.external.providerAria": "Embedding provider",
  "settings.embedding.external.modelAria": "Embedding model",
  "settings.embedding.external.dimensionsAria": "Embedding dimensions",
  "settings.embedding.external.baseUrlAria": "Embedding service URL",
  "settings.embedding.external.apiKeyEnvLabel": "API key env var",
  "settings.embedding.external.apiKeyEnvPlaceholder":
    "e.g. INFO_WORLD_EMBED_KEY (optional for local Ollama)",
  "settings.embedding.external.apiKeyEnvAria": "Embedding API key env var",
  "settings.embedding.external.errorDimensions":
    "Dimensions must be an integer between 16 and 8192.",
  "settings.embedding.external.errorModel": "Enter an embedding model name.",
  "settings.embedding.external.errorBaseUrl":
    "OpenAI-compatible service requires a Base URL.",
  "settings.embedding.external.reload": "Reload",
  "settings.embedding.external.cancel": "Cancel",
  "settings.embedding.external.saving": "Saving…",
  "settings.embedding.external.saveEmbedded": "Save embedding settings",
  "settings.embedding.external.save": "Save settings",
  "settings.embedding.vector.title": "Vector index status",
  "settings.embedding.vector.generation": "Generation",
  "settings.embedding.vector.indexGeneration": "Chunk generation",
  "settings.embedding.vector.providerId": "Provider",
  "settings.embedding.vector.coverage": "Indexed",
  "settings.embedding.vector.pending.one":
    "{count} chunk still has no embedding.",
  "settings.embedding.vector.pending.other":
    "{count} chunks still have no embedding.",
  "settings.embedding.vector.unusable":
    "Current vector generation is unavailable.",
  "settings.embedding.vector.healthyHint":
    "Vector index is ready; new or updated items are indexed incrementally.",
  "settings.embedding.rebuild.progressAria": "Index rebuild progress",
  "settings.embedding.rebuild.chunksProgress.one": "{completed} / {count} chunk",
  "settings.embedding.rebuild.chunksProgress.other":
    "{completed} / {count} chunks",
  "settings.embedding.rebuild.counting": "Counting chunks…",
  "settings.embedding.rebuild.refresh": "Refresh status",
  "settings.embedding.rebuild.rebuilding": "Rebuilding…",
  "settings.embedding.rebuild.action": "Rebuild vector index",
  "settings.embedding.badge.download": "Model download",
  "settings.embedding.badge.rebuild": "Index rebuild",
  "settings.embedding.badge.preparing": "Preparing…",
  "settings.embedding.badge.ariaLabel":
    "{label} {percent}%, open vector search",
  "settings.embedding.badge.title": "{label}: {detail}",
  "settings.embedding.badge.progressAria": "{label} progress",

  "settings.icon.title": "Icon & Tile",
  "settings.icon.subtitle":
    "Set background colors separately for the in-app icon and floating tile. Changes apply immediately.",
  "settings.icon.badge.default": "Default",
  "settings.icon.badge.customized": "Customized",
  "settings.icon.swatchGroupAria": "{surface} background color",
  "settings.icon.hint":
    "Background colors are saved on this device only and do not sync with your library. The floating tile cannot read your wallpaper color, so choose one that stays legible.",
  "settings.icon.resetNotice": "Background colors reset to defaults.",

  "settings.memory.title": "Memory",
  "settings.memory.subtitle":
    "Control behavior capture and memory entries. Events, entries, and content stay in the local core; queries are stored only as normalized hashes by default.",
  "settings.memory.defaultsBadge": "Default",
  "settings.memory.loading": "Loading memory settings…",
  "settings.memory.loadError": "Unable to load memory settings.",
  "settings.memory.saveError": "Unable to save memory settings.",
  "settings.memory.saveNotice":
    "Memory settings saved (revision {revision}).",
  "settings.memory.toggle.demandLabel": "Behavior capture",
  "settings.memory.toggle.demandHint":
    "Record searches, questions, and opened items to infer needs.",
  "settings.memory.toggle.queryTextLabel": "Store query text",
  "settings.memory.toggle.queryTextHint":
    "Off by default; when off, only a normalized hash is saved, not the original text.",
  "settings.memory.toggle.sessionPrefLabel":
    "Post-session preference candidates",
  "settings.memory.toggle.sessionPrefHint":
    "Generate preference candidates after a session ends; they take effect only after you confirm them.",
  "settings.memory.revision": "Settings revision {revision}",
  "settings.memory.revisionUnsaved":
    "Settings revision {revision} · Not saved yet",
  "settings.memory.saving": "Saving…",
  "settings.memory.save": "Save memory settings",
  "settings.memory.clear.title": "Clear behavior history",
  "settings.memory.clear.hint":
    "Deletes captured behavior events and derived needs. Your own memory entries are kept. This cannot be undone.",
  "settings.memory.clear.requesting": "Requesting confirmation…",
  "settings.memory.clear.requestError":
    "Unable to request clear confirmation.",
  "settings.memory.clear.confirmAria": "Confirm clearing behavior history",
  "settings.memory.clear.confirmPrompt":
    "Clear captured behavior history? Derived needs will be removed; user entries are kept.",
  "settings.memory.clear.clearing": "Clearing…",
  "settings.memory.clear.confirm": "Confirm clear",
  "settings.memory.clear.cancel": "Cancel",
  "settings.memory.clear.error": "Unable to clear behavior history.",
  "settings.memory.clear.result":
    "Cleared {events} behavior events and {demands} derived needs; kept {kept} user entries.",
  "settings.memory.entries.title": "Memory entries",
  "settings.memory.entries.hint":
    "The list shows metadata only; content is loaded from the core when you open an entry.",
  "settings.memory.entries.reload": "Reload entries",
  "settings.memory.entries.loading": "Loading memory entries…",
  "settings.memory.entries.loadError": "Unable to load memory entries.",
  "settings.memory.entries.loadMoreError":
    "Unable to load more memory entries.",
  "settings.memory.entries.empty": "No memory entries yet.",
  "settings.memory.entries.pinned": "Pinned",
  "settings.memory.entries.confirmed": "Confirmed",
  "settings.memory.entries.unconfirmed": "Unconfirmed",
  "settings.memory.entries.loadingMore": "Loading…",
  "settings.memory.entries.loadMore": "Load more entries",
  "settings.memory.detail.aria": "Memory entry details",
  "settings.memory.detail.historical": "Saved history version",
  "settings.memory.detail.loading": "Loading content…",
  "settings.memory.detail.loadError": "Unable to load memory content.",
  "settings.memory.detail.loadMoreError": "Unable to load more content.",
  "settings.memory.detail.loadMore": "Load more content",
  "settings.memory.feedback.saved": "Entry feedback updated.",
  "settings.memory.feedback.error": "Unable to submit entry feedback.",
  "settings.memory.feedback.confirm": "Confirm",
  "settings.memory.feedback.reject": "Reject",
  "settings.memory.feedback.pin": "Pin",
  "settings.memory.feedback.unpin": "Unpin",
} as const satisfies Record<keyof typeof zhSettings, string>;
