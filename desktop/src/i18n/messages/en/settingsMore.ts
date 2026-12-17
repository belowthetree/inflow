import type { zhSettingsMore } from "../zh-CN/settingsMore";

export const enSettingsMore = {
  "settings.actions.save": "Save settings",
  "settings.actions.saving": "Saving…",
  "settings.actions.cancel": "Cancel",

  "settings.parsing.title": "Parsing engines",
  "settings.parsing.subtitle":
    "Configure OCR for images and scanned PDFs, audio and video transcription, and 3D model parsing and snapshot rendering.",
  "settings.parsing.loading": "Loading engine status…",
  "settings.parsing.saved":
    "Parsing settings saved. Newly saved files will use the updated engine configuration.",
  "settings.parsing.redetect": "Re-detect",
  "settings.parsing.saveEmbedded": "Save parsing settings",
  "settings.parsing.ocrMode.autoWindows": "Auto (prefer Windows OCR)",
  "settings.parsing.ocrMode.autoMacos": "Auto (prefer Apple Vision OCR)",
  "settings.parsing.ocrMode.windows": "Windows built-in OCR",
  "settings.parsing.ocrMode.windowsOnly":
    "Windows built-in OCR (Windows only)",
  "settings.parsing.ocrMode.appleVision": "Apple Vision built-in OCR",
  "settings.parsing.ocrMode.tesseract": "Tesseract (optional)",
  "settings.parsing.ocrMode.off": "Disable OCR",
  "settings.parsing.asrMode.auto": "Auto-detect whisper.cpp",
  "settings.parsing.asrMode.whisperCpp": "whisper.cpp (whisper-cli)",
  "settings.parsing.asrMode.off": "Disable transcription",
  "settings.parsing.modelRenderer.auto":
    "Auto (built-in pure-Rust software renderer)",
  "settings.parsing.modelRenderer.software":
    "Built-in pure-Rust software renderer",
  "settings.parsing.modelRenderer.off":
    "Disable snapshots (parse structure & text only)",
  "settings.parsing.snapshotSize.512": "512 × 512 (fast)",
  "settings.parsing.snapshotSize.640": "640 × 640 (recommended)",
  "settings.parsing.snapshotSize.1024": "1024 × 1024 (HD)",
  "settings.parsing.snapshotViews.single":
    "Single hero view (3/4 studio angle)",
  "settings.parsing.snapshotViews.sheet": "Hero view + 4-view sheet",
  "settings.parsing.ocr.title": "OCR · Images & scanned PDFs",
  "settings.parsing.ocr.badge": "System preferred",
  "settings.parsing.ocr.hintMacos":
    "macOS 14+ includes Apple Vision OCR. Tesseract can be used for extra languages or specific recognition needs.",
  "settings.parsing.ocr.hintWindows":
    "Windows 10/11 includes built-in OCR. Tesseract can be used for extra languages or specific recognition needs.",
  "settings.parsing.ocr.engineLabel": "OCR engine",
  "settings.parsing.ocr.windowsLangLabel": "Windows OCR language tag",
  "settings.parsing.ocr.windowsLangPlaceholder":
    "Leave blank for system default, e.g. zh-Hans",
  "settings.parsing.ocr.tesseractLangLabel": "Tesseract languages",
  "settings.parsing.ocr.tesseractPathLabel": "Tesseract executable (optional)",
  "settings.parsing.ocr.tesseractPathAria": "Tesseract executable",
  "settings.parsing.ocr.tesseractPathPlaceholderMacos":
    "Leave blank to use PATH (incl. Homebrew), or enter the full tesseract path",
  "settings.parsing.ocr.tesseractPathPlaceholderWindows":
    "Leave blank to use PATH, or enter the full tesseract.exe path",
  "settings.parsing.asr.title": "ASR · Audio & video",
  "settings.parsing.asr.badge": "On-demand model",
  "settings.parsing.asr.hint":
    "Uses whisper-cli (whisper.cpp) with a local ggml model file. Settings store only the command and model path; transcription is invoked by the local core.",
  "settings.parsing.asr.engineLabel": "ASR engine",
  "settings.parsing.asr.langLabel": "Transcription language",
  "settings.parsing.asr.nonZhHint":
    "Transcription language defaults to zh (Chinese). For English or multilingual audio, switch to auto (auto-detect) or en.",
  "settings.parsing.asr.applyAuto": "Switch to auto",
  "settings.parsing.asr.appliedAuto":
    "Switched transcription language to auto (auto-detect).",
  "settings.parsing.asr.commandLabel": "whisper-cli command or path",
  "settings.parsing.asr.commandPlaceholderMacos":
    "Leave blank to use bundled sidecar or PATH, or enter the full whisper-cli path",
  "settings.parsing.asr.commandPlaceholderWindows":
    "Leave blank to use PATH, or enter the full whisper-cli.exe path",
  "settings.parsing.asr.modelLabel": "Model file (required for whisper.cpp)",
  "settings.parsing.asr.modelAria": "Speech model file",
  "settings.parsing.asr.modelPlaceholder": "e.g. full path to ggml-small.bin",
  "settings.parsing.model3d.title": "3D models · Parsing & snapshots",
  "settings.parsing.model3d.badge": "Built-in pure Rust",
  "settings.parsing.model3d.hint":
    "Supports local structure extraction and offline offscreen snapshot rendering for FBX, glTF / GLB, OBJ, STL, and 3MF without external tools or GPU drivers.",
  "settings.parsing.model3d.rendererLabel": "3D snapshot renderer",
  "settings.parsing.model3d.sizeLabel": "Snapshot resolution",
  "settings.parsing.model3d.viewsLabel": "Snapshot view mode",
  "settings.parsing.status.aria": "Engine detection results",
  "settings.parsing.status.available": "Available",
  "settings.parsing.status.unavailable": "Unavailable",

  "settings.quickCapture.title": "Capture & Integrations",
  "settings.quickCapture.subtitle":
    "Manage quick ways to save items from your file manager, browser, and anywhere on your desktop.",
  "settings.quickCapture.badge.syncError": "Sync error",
  "settings.quickCapture.badge.skippedInDev": "Skipped in dev",
  "settings.quickCapture.badge.unregistered": "Not registered",
  "settings.quickCapture.badge.missingHost": "Host missing",
  "settings.quickCapture.badge.awaitingAccessibility":
    "Awaiting Accessibility",
  "settings.quickCapture.badge.hotkeyConflict": "Shortcut conflict",
  "settings.quickCapture.badge.inactive": "Inactive",
  "settings.quickCapture.contextMenu.loadError":
    "Unable to load system context menu settings.",
  "settings.quickCapture.contextMenu.saveError":
    "Failed to save system context menu settings.",
  "settings.quickCapture.contextMenu.resetNotice":
    "Reset system context menu settings to defaults.",
  "settings.quickCapture.contextMenu.loading":
    "Loading system context menu settings…",
  "settings.quickCapture.contextMenu.title": "System context menu",
  "settings.quickCapture.contextMenu.desc":
    'Show "Save to inflow" in file and folder context menus',
  "settings.quickCapture.contextMenu.enableTitle":
    "Enable system context menu",
  "settings.quickCapture.contextMenu.enableDescMacos":
    'Writes the "Save to inflow" Quick Action (Save to inflow.workflow) to ~/Library/Services/ to accept all selected files or folders at once',
  "settings.quickCapture.contextMenu.enableDescWindows":
    "Adds a right-click entry for single or multiple files and folders (enabled by default; writes only to the current-user HKCU registry)",
  "settings.quickCapture.contextMenu.enabledNotice":
    "System context menu enabled.",
  "settings.quickCapture.contextMenu.disabledNotice":
    "System context menu disabled.",
  "settings.quickCapture.contextMenu.backgroundTitle":
    "Include folder background menu",
  "settings.quickCapture.contextMenu.backgroundDesc":
    "Right-click empty space inside an open folder to add the current folder to inflow (enabled by default)",
  "settings.quickCapture.contextMenu.backgroundEnabledNotice":
    "Folder background context menu enabled.",
  "settings.quickCapture.contextMenu.backgroundDisabledNotice":
    "Folder background context menu disabled.",
  "settings.quickCapture.contextMenu.devHintMacos":
    "Running in development mode. Writing Quick Actions to ~/Library/Services/ is skipped on startup to avoid overwriting an installed build; toggling manually takes effect immediately.",
  "settings.quickCapture.contextMenu.devHintWindows":
    "Running in development mode. Writing to the system registry is skipped on startup to avoid overwriting an installed build; toggling manually takes effect immediately.",
  "settings.quickCapture.contextMenu.hintMacos":
    "Built-in macOS service (NSServices: right-click → Services → Save to inflow; supports files, text, URLs, PNG, and TIFF). Enabling the toggle above also creates a Finder Quick Action workflow. If running from a DMG or AppTranslocation, drag the app to Applications first.",
  "settings.quickCapture.contextMenu.hintWindows":
    'On Windows 10, "Save to inflow" appears directly in the top-level context menu. On Windows 11, until package identity signing is added, it appears under "Show more options" (Shift+F10), and classic multi-select is limited to 15 items at a time.',
  "settings.quickCapture.browser.loadError":
    "Unable to load browser extension bridge settings.",
  "settings.quickCapture.browser.saveError":
    "Failed to save browser extension bridge settings.",
  "settings.quickCapture.browser.openFolderError":
    "Unable to open the browser extension folder.",
  "settings.quickCapture.browser.resetNotice":
    "Reset browser extension bridge settings to defaults.",
  "settings.quickCapture.browser.loading":
    "Loading browser extension bridge settings…",
  "settings.quickCapture.browser.title": "Browser context-menu clipper",
  "settings.quickCapture.browser.desc":
    "Right-click web images, selected text, or pages to save quickly to inflow via Native Messaging",
  "settings.quickCapture.browser.enableTitle":
    "Enable browser extension bridge",
  "settings.quickCapture.browser.enableDescMacos":
    "Automatically writes Native Messaging host manifests for Chrome, Edge, Brave, Arc, and Firefox under ~/Library/Application Support/ (enabled by default)",
  "settings.quickCapture.browser.enableDescWindows":
    "Automatically maintains Native Messaging host manifests and current-user registry entries for Chrome, Edge, Brave, and Firefox (enabled by default)",
  "settings.quickCapture.browser.enabledNotice":
    "Browser extension bridge enabled.",
  "settings.quickCapture.browser.disabledNotice":
    "Browser extension bridge disabled.",
  "settings.quickCapture.browser.openFolder": "Open extension folder",
  "settings.quickCapture.browser.builtinIdLabel": "Built-in extension ID",
  "settings.quickCapture.browser.customIdsLabel":
    "Custom Chromium extension IDs (optional, separated by commas or spaces)",
  "settings.quickCapture.browser.customIdsPlaceholder":
    "e.g. 32-character local debug extension ID",
  "settings.quickCapture.browser.saveIds": "Save extension IDs",
  "settings.quickCapture.browser.savedIdsNotice":
    "Updated browser extension allowlist.",
  "settings.quickCapture.browser.devHint":
    "Running in development mode. Writing to the system registry is skipped on startup to avoid overwriting an installed build; toggling or saving extension IDs manually takes effect immediately.",
  "settings.quickCapture.browser.missingCli":
    "Bundled inflow CLI host binary was not found. The browser extension cannot connect to local inflow.",
  "settings.quickCapture.browser.hintMacos":
    "Install extension: open the extensions page in Chrome, Edge, Brave, or Arc → enable Developer mode → click Load unpacked and pick the opened folder. For Firefox, load manifest.firefox.json in about:debugging. If running from a DMG, drag the app to Applications first.",
  "settings.quickCapture.browser.hintWindows":
    "Install extension: open the extensions page in Chrome or Edge → enable Developer mode → click Load unpacked and pick the opened folder.",
  "settings.quickCapture.selection.loadError":
    "Unable to load selection capture settings.",
  "settings.quickCapture.selection.saveError":
    "Failed to save selection capture settings.",
  "settings.quickCapture.selection.openAccessibilityError":
    "Unable to open system Accessibility settings.",
  "settings.quickCapture.selection.hotkeyUpdated":
    "Updated selection capture shortcut to {shortcut}.",
  "settings.quickCapture.selection.hotkeySwitched":
    "Switched selection capture shortcut to {shortcut}.",
  "settings.quickCapture.selection.excludedEmpty":
    "Enter an app process name to exclude (e.g. wechat.exe).",
  "settings.quickCapture.selection.excludedExists":
    "{app} is already in the exclusion list.",
  "settings.quickCapture.selection.excludedAdded":
    "Added {app} to the exclusion list.",
  "settings.quickCapture.selection.excludedRemoved":
    "Removed {app} from the exclusion list.",
  "settings.quickCapture.selection.excludedRemoveAria": "Remove {app}",
  "settings.quickCapture.selection.resetNotice":
    "Reset selection capture settings to defaults.",
  "settings.quickCapture.selection.loading":
    "Loading selection capture settings…",
  "settings.quickCapture.selection.title": "Global selection capture",
  "settings.quickCapture.selection.desc":
    'Show "Save as item" near the cursor when selecting text in any app; also toggleable from the tray menu',
  "settings.quickCapture.selection.enableTitle":
    "Enable global selection capture",
  "settings.quickCapture.selection.enableDesc":
    "Show a lightweight action pill after selecting text. Text stays in local memory only and is saved after you confirm (enabled by default)",
  "settings.quickCapture.selection.enabledNotice":
    "Global selection capture enabled.",
  "settings.quickCapture.selection.disabledNotice":
    "Global selection capture disabled.",
  "settings.quickCapture.selection.grantAccessibility":
    "Open System Settings",
  "settings.quickCapture.selection.accessibilityHint":
    "On macOS, enable inflow in System Settings → Privacy & Security → Accessibility. It activates automatically once granted.",
  "settings.quickCapture.selection.triggerModeLabel": "Trigger mode",
  "settings.quickCapture.selection.triggerModeUpdated":
    "Updated selection capture trigger mode.",
  "settings.quickCapture.selection.triggerAuto":
    "Auto pop-up (drag, double- or triple-click)",
  "settings.quickCapture.selection.triggerAlt":
    "Hold Alt / Option while selecting",
  "settings.quickCapture.selection.triggerHotkeyOnly": "Global shortcut only",
  "settings.quickCapture.selection.hotkeyLabel": "Global selection shortcut",
  "settings.quickCapture.selection.recordingPrompt":
    "Press a new shortcut (Esc to cancel)…",
  "settings.quickCapture.selection.cancelRecord": "Cancel recording",
  "settings.quickCapture.selection.changeHotkey": "Change shortcut",
  "settings.quickCapture.selection.presetsAria":
    "Common selection shortcut presets",
  "settings.quickCapture.selection.presetsLabel": "Presets:",
  "settings.quickCapture.selection.clipboardTitle":
    "Allow controlled clipboard fallback",
  "settings.quickCapture.selection.clipboardDescMacos":
    "Covers apps without an accessibility text API (automatically skips terminals and password fields, never sends Cmd+C to Terminal/iTerm2, restores the previous clipboard, and marks it concealed)",
  "settings.quickCapture.selection.clipboardDescWindows":
    "Covers apps without an accessibility text API (automatically skips terminals, never sends Ctrl+C there, restores the previous clipboard, and excludes it from Win+V history)",
  "settings.quickCapture.selection.clipboardEnabledNotice":
    "Controlled clipboard fallback enabled.",
  "settings.quickCapture.selection.clipboardDisabledNotice":
    "Controlled clipboard fallback disabled (accessibility tree only).",
  "settings.quickCapture.selection.fullscreenTitle": "Suppress in fullscreen",
  "settings.quickCapture.selection.fullscreenDesc":
    "Hide the selection pill during fullscreen games, presentations, or video playback",
  "settings.quickCapture.selection.fullscreenEnabledNotice":
    "Fullscreen suppression enabled.",
  "settings.quickCapture.selection.fullscreenDisabledNotice":
    "Fullscreen suppression disabled.",
  "settings.quickCapture.selection.excludedLabel":
    "Excluded apps (matching processes and password managers will not trigger selection capture)",
  "settings.quickCapture.selection.excludedPlaceholder": "e.g. wechat.exe",
  "settings.quickCapture.selection.excludedAdd": "Add",
  "settings.quickCapture.selection.devHint":
    'Running in development mode. Low-level mouse hooks are not attached on startup; toggling manually takes effect immediately, or enable "Selection capture" from the tray menu.',

  "settings.quickSearch.title": "Quick Search",
  "settings.quickSearch.subtitle":
    "Press a global shortcut to open a floating search bar near the upper center of your screen—search local content and ask Agent without opening the main window. Press Esc to close.",
  "settings.quickSearch.loadError": "Unable to load Quick Search settings.",
  "settings.quickSearch.saveError": "Failed to save Quick Search settings.",
  "settings.quickSearch.loading": "Loading Quick Search settings…",
  "settings.quickSearch.badge.conflict": "Shortcut conflict",
  "settings.quickSearch.badge.active": "Active",
  "settings.quickSearch.badge.unregistered": "Not registered",
  "settings.quickSearch.enableTitle": "Enable global shortcut",
  "settings.quickSearch.enableDescMacos":
    "Open the search bar directly even while the app runs in the top menu bar",
  "settings.quickSearch.enableDescWindows":
    "Open the search bar directly even while the app runs in the system tray",
  "settings.quickSearch.enabledNotice": "Global shortcut enabled ({shortcut}).",
  "settings.quickSearch.disabledNotice": "Global shortcut disabled.",
  "settings.quickSearch.hotkeyLabel": "Shortcut",
  "settings.quickSearch.hotkeyUpdated":
    "Updated global shortcut to {shortcut}.",
  "settings.quickSearch.hotkeySwitched": "Switched shortcut to {shortcut}.",
  "settings.quickSearch.recordingPrompt":
    "Press a key combination (Esc to cancel)…",
  "settings.quickSearch.cancelRecord": "Cancel recording",
  "settings.quickSearch.changeHotkey": "Change shortcut",
  "settings.quickSearch.presetsAria": "Common shortcut presets",
  "settings.quickSearch.presetsLabel": "Presets:",
  "settings.quickSearch.hideOnBlurTitle": "Hide automatically on blur",
  "settings.quickSearch.hideOnBlurDesc":
    "Automatically dismiss when switching apps; when off, close only with Esc or the shortcut",
  "settings.quickSearch.hideOnBlurEnabledNotice": "Auto-hide on blur enabled.",
  "settings.quickSearch.hideOnBlurDisabledNotice":
    "Auto-hide on blur disabled.",
  "settings.quickSearch.hintMacos":
    "Shortcuts are saved only in this computer's desktop shell config and are not synced with your Library. If the default conflicts with another launcher, pick a different Ctrl / Option / Cmd shortcut.",
  "settings.quickSearch.hintWindows":
    "Shortcuts are saved only in this computer's desktop shell config and are not synced with your Library. If the default conflicts with another launcher, pick a different Ctrl / Alt shortcut.",
  "settings.quickSearch.resetNotice": "Reset Quick Search settings to defaults.",

  "settings.storage.title": "Data storage",
  "settings.storage.subtitle":
    "Updates only the location config without migrating existing data; the running core uses the new directory after restart.",
  "settings.storage.restartRequired": "Restart required",
  "settings.storage.loading": "Loading data directory…",
  "settings.storage.currentDir": "Active directory",
  "settings.storage.defaultDir": "Default directory",
  "settings.storage.configuredDir": "Configured directory",
  "settings.storage.sourceLabel": "Source",
  "settings.storage.source.explicit": "Explicit CLI flag",
  "settings.storage.source.environment": "Environment variable override",
  "settings.storage.source.settings": "Saved setting",
  "settings.storage.source.default": "Default directory",
  "settings.storage.lockedTitle": "Directory locked by startup override",
  "settings.storage.lockedExplicit":
    "The explicit --data-dir flag overrides UI settings. Remove it and restart before changing this path.",
  "settings.storage.lockedEnv":
    "The INFOWORLD_DATA_DIR environment variable overrides UI settings. Remove it and restart before changing this path.",
  "settings.storage.newDirLabel": "New data directory",
  "settings.storage.hint":
    "Saving only updates the bootstrap location and verifies the target can be created. It does not overwrite any existing database or delete the old directory.",
  "settings.storage.notLoaded":
    "Data directory has not been loaded yet. Reload and try again.",
  "settings.storage.validationRequired": "Please enter a data directory.",
  "settings.storage.savedMockNotice":
    "Updated only this mock instance's in-memory directory; bootstrap and the real core are unchanged.",
  "settings.storage.savedNotice":
    "Data directory saved. Restart inflow to apply. Existing data will not be migrated or deleted automatically.",
  "settings.storage.reload": "Reload",
  "settings.storage.saveEmbedded": "Save directory",

  "settings.update.badge.readyVersion": "Update ready v{version}",
  "settings.update.badge.verifying": "Verifying update",
  "settings.update.badge.downloadingVersion": "Downloading v{version}",
  "settings.update.badge.readyDetail":
    "Click to open General settings and restart to install",
  "settings.update.badge.connecting": "Connecting to GitHub release asset…",
  "settings.update.badge.ariaLabel": "{label}, {detail}",
  "settings.update.badge.title": "{label}: {detail}",
  "settings.update.badge.readyShort": "Ready",
  "settings.update.badge.progressAria": "App update progress",
  "settings.update.installKind.nsis": "NSIS installer",
  "settings.update.installKind.msi": "MSI installer",
  "settings.update.installKind.portable": "Portable",
  "settings.update.installKind.macosApp": "macOS app",
  "settings.update.installKind.dev": "Development mode",
  "settings.update.neverChecked": "Never",
  "settings.update.status.checking": "Checking…",
  "settings.update.status.upToDate": "Up to date",
  "settings.update.status.availableVersion": "Update v{version}",
  "settings.update.status.available": "Update available",
  "settings.update.status.downloading": "Downloading",
  "settings.update.status.verifying": "Verifying & extracting",
  "settings.update.status.readyToInstall": "Ready to restart",
  "settings.update.status.installing": "Launching installer…",
  "settings.update.status.error": "Update error",
  "settings.update.status.idle": "Ready",
  "settings.update.title": "Version & updates",
  "settings.update.currentVersion": "Current version v{version}",
  "settings.update.lastChecked": "Last checked: {time}",
  "settings.update.autoCheckTitle": "Check for updates on startup",
  "settings.update.autoCheckDesc":
    "Silently checks signed GitHub update manifests daily in the background",
  "settings.update.channelTitle": "Update channel",
  "settings.update.channelDescPrereleaseMacos":
    "Pre-releases include newer features (macOS provides in-app updates and DMG installers)",
  "settings.update.channelDescPrereleaseWindows":
    "Pre-releases include newer features (Windows distributes NSIS and portable builds only)",
  "settings.update.channelDescStable":
    "Stable channel receives only thoroughly verified releases",
  "settings.update.channelStable": "Stable",
  "settings.update.channelPrerelease": "Pre-release",
  "settings.update.skippedVersion": "Skipped version: v{version}",
  "settings.update.unskip": "Stop skipping",
  "settings.update.releaseFound": "New version v{version}",
  "settings.update.prereleaseBadge": "Pre-release",
  "settings.update.skippedBadge": "Skipped",
  "settings.update.releaseMetaWithSize": "Installer {size} · Published {time}",
  "settings.update.releaseMeta": "Published {time}",
  "settings.update.downloadProgressAria": "Update package download progress",
  "settings.update.verifyingDetail":
    "Verifying signature and SHA-256 / preparing files…",
  "settings.update.downloadedDetail": "Downloaded {downloaded} / {total}",
  "settings.update.agentConfirmPrompt":
    "An Agent conversation is currently running. Restarting to install will interrupt the reply. Continue?",
  "settings.update.agentConfirmRestart": "Restart & update",
  "settings.update.agentConfirmLater": "Later",
  "settings.update.checkNow": "Check for updates",
  "settings.update.download": "Download update",
  "settings.update.retryDownload": "Retry download",
  "settings.update.cancelDownload": "Cancel download",
  "settings.update.installingBtn": "Quitting & installing…",
  "settings.update.installAndRestart": "Restart & update now",
  "settings.update.skipVersion": "Skip this version",
  "settings.update.viewOnGithub": "View on GitHub",
  "settings.update.mirrorSummary":
    "Download acceleration (optional GitHub HTTPS mirror prefix)",
  "settings.update.mirrorPlaceholder":
    "e.g. https://mirror.example.com (leave blank for direct GitHub)",
  "settings.update.mirrorAria": "GitHub download mirror prefix",
  "settings.update.mirrorApply": "Apply",
  "settings.update.mirrorHint":
    "Mirrors accelerate transfer only. The client always verifies the embedded Ed25519 signature and package SHA-256.",

  "settings.watch.title": "Watch & Power",
  "settings.watch.subtitle":
    "Detects external file and folder changes via native OS file-system events (no polling), automatically throttling, deferring heavy parsing, and enabling EcoQoS on battery or in power-saver mode.",
  "settings.watch.energySaverSuffix": " (Battery Saver)",
  "settings.watch.loading": "Loading file-watching settings…",
  "settings.watch.telemetry.engine": "Watch engine",
  "settings.watch.telemetry.running": "Running",
  "settings.watch.telemetry.standby": "Standby",
  "settings.watch.telemetry.handles": "OS watch handles",
  "settings.watch.telemetry.activeTargets": "Active targets",
  "settings.watch.telemetry.deferredThrottled": "Deferred / throttled",
  "settings.watch.telemetry.missingCloud": "Missing / cloud-only",
  "settings.watch.enableTitle": "Enable external file and folder watching",
  "settings.watch.enableDesc":
    "Releases all OS directory watch handles when off for zero background wakeups",
  "settings.watch.scopeLabel": "Default watch scope",
  "settings.watch.scopeFolders":
    "Saved folders (incremental fingerprint diffing and reused sample summaries)",
  "settings.watch.scopeReferenceFiles":
    "Reference files (no bytes copied; automatically re-parsed when modified)",
  "settings.watch.scopeManagedFiles":
    "Original paths of managed copies (off by default to keep snapshots independent; can also be enabled per item)",
  "settings.watch.scopeNetworkDrives":
    "Allow watching network shares / UNC paths (not recommended; may increase network I/O)",
  "settings.watch.powerModeLabel": "Power & saving policy",
  "settings.watch.debounceLabel": "Debounce quiet period (seconds, 1–300)",
  "settings.watch.batteryThresholdLabel":
    "Low-battery pause threshold (%, 5–80)",
  "settings.watch.autoPipelineLabel": "Auto AI pipeline gate",
  "settings.watch.deferHeavyLabel":
    "Defer re-parsing large files (≥ 20 MiB), 3D models, PDFs, and audio/video on battery; catch up when plugged in",
  "settings.watch.extraIgnoreLabel":
    "Extra ignore patterns (comma-separated, supports `*` wildcard)",
  "settings.watch.extraIgnorePlaceholder": "e.g. *.bak, *.log, draft_*",
  "settings.watch.hint":
    'When an external file is deleted or moved, inflow never deletes saved items or managed copies—it only marks them "Path missing". Cloud placeholder files such as OneDrive are never downloaded automatically.',
  "settings.watch.reconciling": "Checking…",
  "settings.watch.reconcileNow": "Check all changes now",
  "settings.watch.refreshStatus": "Refresh status",

  "settings.webTools.title": "Web Tools",
  "settings.webTools.subtitle":
    "Configure DeepSeek Web Tools (fetch) to retrieve webpage content; falls back to the built-in fetcher when disabled or without a key.",
  "settings.webTools.loadError": "Unable to load Web Tools settings.",
  "settings.webTools.savedNotice": "Web Tools settings saved.",
  "settings.webTools.saveError": "Failed to save Web Tools settings.",
  "settings.webTools.clearedNotice":
    "DeepSeek API key cleared. Future fetches will fall back to the built-in fetcher.",
  "settings.webTools.clearError": "Failed to clear API key.",
  "settings.webTools.quickEnabledNotice":
    "DeepSeek web fetch enabled. Future link fetches and retries will prefer DeepSeek fetch.",
  "settings.webTools.quickEnableError": "Failed to enable DeepSeek web fetch.",
  "settings.webTools.testError": "Failed to test DeepSeek web fetch.",
  "settings.webTools.resetNotice": "Reset Web Tools settings to defaults.",
  "settings.webTools.resetError": "Failed to reset default settings.",
  "settings.webTools.loading": "Loading Web Tools settings…",
  "settings.webTools.badge.enabled": "DeepSeek Fetch enabled",
  "settings.webTools.badge.paused": "Paused (using built-in fetcher)",
  "settings.webTools.badge.builtinOnly": "Built-in fetcher (no key configured)",
  "settings.webTools.pausedBanner":
    'A DeepSeek API key is saved, but "Enable DeepSeek web fetch" is off. Background fetches still use the built-in fetcher (some sites may return 403).',
  "settings.webTools.quickEnable": "Enable DeepSeek fetch now",
  "settings.webTools.enableTitle": "Enable DeepSeek web fetch",
  "settings.webTools.enableDesc":
    "Prefer the DeepSeek fetch API for normal cloud-allowed webpages—helpful for sites with anti-bot blocking (e.g. 403)",
  "settings.webTools.apiKeyLabel": "DeepSeek API key",
  "settings.webTools.apiKeyPlaceholderConfigured":
    "Key configured (leave blank to keep, or enter a new key to replace)",
  "settings.webTools.apiKeyPlaceholderEmpty": "Enter DeepSeek API Key (sk-...)",
  "settings.webTools.clearKey": "Clear key",
  "settings.webTools.apiKeyMetaConfigured":
    "Key is encrypted via {storage} and stored in the local credential store (secrets.json). It is never shown in plaintext.",
  "settings.webTools.apiKeyMetaEmpty":
    "No key saved. Save a key and enable the toggle above to use DeepSeek fetch.",
  "settings.webTools.baseUrlLabel": "DeepSeek base URL",
  "settings.webTools.testUrlLabel": "Connectivity test URL (optional)",
  "settings.webTools.testUrlPlaceholder": "example.com or https://example.com",
  "settings.webTools.testing": "Testing…",
  "settings.webTools.testBtn": "Test fetch",
  "settings.webTools.untitled": "(Untitled)",
  "settings.webTools.testResult":
    'Test succeeded · Title "{title}" · {chars} chars · {ms} ms',
  "settings.webTools.testResultUnsaved":
    ' (unsaved changes—click "Save Web Tools settings" below to apply to background fetches)',
  "settings.webTools.hintPrefix":
    "Private or local-only links are always fetched locally and never sent to DeepSeek cloud. See the API specification at",
  "settings.webTools.hintSuffixMock":
    " (browser preview mode; settings are stored in memory only).",
  "settings.webTools.hintSuffix": ".",
  "settings.webTools.save": "Save Web Tools settings",

  "settings.whisper.title": "whisper model · Transcription",
  "settings.whisper.badge": "On demand",
  "settings.whisper.hint":
    "Models are not bundled with the installer. In-app downloads use only the fixed official whisper.cpp catalog and verify SHA1. You can also import a local ggml file or point directly to an existing one.",
  "settings.whisper.loading": "Loading whisper model status…",
  "settings.whisper.statusAria": "whisper model status",
  "settings.whisper.asrStatusLabel": "ASR status",
  "settings.whisper.available": "Available",
  "settings.whisper.unavailable": "Unavailable",
  "settings.whisper.configuredModelLabel": "Configured model",
  "settings.whisper.configuredModelValue": "{name} ({size}, {origin})",
  "settings.whisper.unconfigured": "Not configured",
  "settings.whisper.detailLabel": "Details",
  "settings.whisper.origin.managed": "Managed directory",
  "settings.whisper.origin.custom": "Custom path",
  "settings.whisper.catalogLabel": "Fixed model catalog",
  "settings.whisper.catalogAria": "Fixed whisper model",
  "settings.whisper.downloadSectionLabel": "Download & cancel",
  "settings.whisper.downloadAria": "Download and enable model",
  "settings.whisper.downloading": "Downloading…",
  "settings.whisper.download": "Download & enable",
  "settings.whisper.cancelAria": "Cancel model download",
  "settings.whisper.cancel": "Cancel download",
  "settings.whisper.downloaded": "Downloaded {downloaded} / {total}",
  "settings.whisper.localPathLabel": "Local model file path",
  "settings.whisper.localPathPlaceholder": "e.g. D:\\models\\ggml-small.bin",
  "settings.whisper.usePathAria": "Use this model file",
  "settings.whisper.usePath": "Use this file",
  "settings.whisper.importAria": "Import model file",
  "settings.whisper.import": "Import model file…",
  "settings.whisper.pickOrImportError":
    "Unable to open the file picker or import the model.",
} as const satisfies Record<keyof typeof zhSettingsMore, string>;
