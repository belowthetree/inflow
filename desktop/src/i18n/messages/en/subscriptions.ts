import type { zhSubscriptions } from "../zh-CN/subscriptions";

export const enSubscriptions = {
  "settings.dialog.section.subscriptions.label": "Subscriptions",
  "settings.dialog.section.subscriptions.description": "Auto-ingest RSS / Atom / JSON Feed & OPML",

  "settings.subscriptions.title": "Subscriptions Center",
  "settings.subscriptions.subtitle":
    "Subscribe to external blogs, newsletters, and feeds (RSS / Atom / JSON Feed / OPML) to automatically ingest and index new entries.",
  "settings.subscriptions.refreshButton": "Refresh",
  "settings.subscriptions.syncAllButton": "Sync all now",
  "settings.subscriptions.syncingAll": "Syncing...",
  "settings.subscriptions.addButton": "Add subscription",
  "settings.subscriptions.importOpmlButton": "Import OPML",
  "settings.subscriptions.exportOpmlButton": "Export OPML",

  "settings.subscriptions.runtimeRunning": "Scheduler running",
  "settings.subscriptions.runtimeStopped": "Background scheduler stopped",
  "settings.subscriptions.runtimeDisabled": "Automatic background polling disabled",
  "settings.subscriptions.runtimePowerPaused": "Paused for power saving ({reason})",
  "settings.subscriptions.powerReasonEnergySaver": "Energy saver active",
  "settings.subscriptions.powerReasonBattery": "On battery power",
  "settings.subscriptions.runtimeCounts":
    "{total} total · {enabled} active · {active} syncing now",
  "settings.subscriptions.runtimeNextDue": "Next scheduled sync: {time}",
  "settings.subscriptions.runtimeNoDue": "No scheduled sync pending",

  "settings.subscriptions.listHeading": "Subscriptions ({count})",
  "settings.subscriptions.emptyList":
    "No subscriptions yet. Click \"Add subscription\" and enter a site or feed URL to auto-discover sources.",
  "settings.subscriptions.ingestedCount": "{count} ingested",
  "settings.subscriptions.pollEveryMinutes": "Every {minutes} min",
  "settings.subscriptions.lastSyncedAt": "Last synced: {time}",
  "settings.subscriptions.neverSynced": "Never synced",
  "settings.subscriptions.credentialSavedBadge": "Auth configured",
  "settings.subscriptions.privateLocalBadge": "Private · Local only",
  "settings.subscriptions.normalCloudBadge": "Default · Cloud allowed",
  "settings.subscriptions.normalLocalBadge": "Normal · Local only",

  "settings.subscriptions.kind.rss_atom": "RSS / Atom",
  "settings.subscriptions.kind.json_feed": "JSON Feed",
  "settings.subscriptions.kind.email_imap": "IMAP Email",
  "settings.subscriptions.kind.web_page": "Web Watch",
  "settings.subscriptions.kind.local_maildir": "Local Maildir",

  "settings.subscriptions.status.active": "Active",
  "settings.subscriptions.status.paused": "Paused",
  "settings.subscriptions.status.error": "Sync error",
  "settings.subscriptions.status.auth_required": "Auth required",
  "settings.subscriptions.status.gone": "Gone (410)",

  "settings.subscriptions.action.syncNow": "Sync now",
  "settings.subscriptions.action.syncing": "Syncing...",
  "settings.subscriptions.action.pause": "Pause",
  "settings.subscriptions.action.resume": "Resume",
  "settings.subscriptions.action.edit": "Edit",
  "settings.subscriptions.action.runs": "Run history",
  "settings.subscriptions.action.hideRuns": "Hide history",
  "settings.subscriptions.action.delete": "Delete",

  "settings.subscriptions.deleteConfirmPrompt": "Delete subscription \"{name}\"?",
  "settings.subscriptions.deleteItemsCheckbox":
    "Also soft-delete items exclusively owned by this subscription (shared and manually captured items are always preserved)",
  "settings.subscriptions.deleteConfirmBtn": "Confirm delete",
  "settings.subscriptions.cancelBtn": "Cancel",

  "settings.subscriptions.runsHeading": "Recent sync runs",
  "settings.subscriptions.runsEmpty": "No sync runs recorded yet.",
  "settings.subscriptions.runStats":
    "Fetched {fetched} · Ingested {ingested} · Deduped {deduped} · Filtered {filtered}",
  "settings.subscriptions.runStatus.running": "Running",
  "settings.subscriptions.runStatus.succeeded": "Succeeded",
  "settings.subscriptions.runStatus.partial": "Partial batch",
  "settings.subscriptions.runStatus.failed": "Failed",
  "settings.subscriptions.runStatus.skipped_power": "Skipped (power)",

  "settings.subscriptions.formCreateTitle": "New subscription",
  "settings.subscriptions.formEditTitle": "Edit subscription",
  "settings.subscriptions.urlLabel": "Website or Feed URL",
  "settings.subscriptions.urlPlaceholder": "https://example.com or https://example.com/feed.xml",
  "settings.subscriptions.discoverBtn": "Discover feeds",
  "settings.subscriptions.discovering": "Discovering...",
  "settings.subscriptions.discoveredHeading": "Discovered feeds (click to apply)",
  "settings.subscriptions.nameLabel": "Subscription name",
  "settings.subscriptions.namePlaceholder": "e.g. Rust Weekly / Engineering Blog",
  "settings.subscriptions.kindLabel": "Source kind",
  "settings.subscriptions.contentModeLabel": "Article content mode",
  "settings.subscriptions.contentModeFeed": "Use feed summary / content (fast, recommended)",
  "settings.subscriptions.contentModeFull": "Fetch full webpage article (keeps summary fallback)",
  "settings.subscriptions.pollIntervalLabel": "Poll interval (seconds, min 300)",
  "settings.subscriptions.maxItemsLabel": "Max new items per sync (1–200)",
  "settings.subscriptions.allowPrivateLabel":
    "Allow private / self-hosted network sources (e.g. FreshRSS; cloud metadata endpoints stay blocked)",
  "settings.subscriptions.followUpdatesLabel":
    "Track upstream content updates for already-ingested items (create new revisions)",
  "settings.subscriptions.autoPipelineLabel": "Automatic pipeline",
  "settings.subscriptions.autoPipelineFollow": "Follow global pipeline settings",
  "settings.subscriptions.autoPipelineLocal": "Local search & vectors only (skip remote models)",
  "settings.subscriptions.autoPipelineAlways": "Always run full pipeline",
  "settings.subscriptions.securityLabel": "Item security level",
  "settings.subscriptions.securityNormal": "Normal",
  "settings.subscriptions.securityPrivate": "Private",
  "settings.subscriptions.cloudLabel": "Item cloud policy",
  "settings.subscriptions.cloudAllowed": "Cloud allowed (default)",
  "settings.subscriptions.cloudLocalOnly": "Local only (never send to remote models)",
  "settings.subscriptions.privateLocalHint":
    "Private items are automatically locked to Local only.",
  "settings.subscriptions.categoryLabel": "Default category (optional)",
  "settings.subscriptions.tagsLabel": "Default tags (comma-separated, optional)",
  "settings.subscriptions.includeKeywordsLabel": "Include keywords (comma-separated)",
  "settings.subscriptions.excludeKeywordsLabel": "Exclude keywords (comma-separated)",
  "settings.subscriptions.authKindLabel": "Optional HTTP authentication (write-only)",
  "settings.subscriptions.authNone": "No authentication",
  "settings.subscriptions.authBearer": "Bearer / custom header token",
  "settings.subscriptions.authBasic": "HTTP Basic (username & password)",
  "settings.subscriptions.authHeaderNameLabel": "Custom header name (default Authorization)",
  "settings.subscriptions.authTokenLabel": "Bearer token (write-only)",
  "settings.subscriptions.authUsernameLabel": "Username",
  "settings.subscriptions.authPasswordLabel": "Password / app password",
  "settings.subscriptions.authClearSavedLabel": "Clear saved credentials",
  "settings.subscriptions.testBtn": "Test connection",
  "settings.subscriptions.testing": "Testing...",
  "settings.subscriptions.saveSubBtn": "Save subscription",
  "settings.subscriptions.testSuccess":
    "Connected: {title} ({count} sample entries, {ms} ms)",

  "settings.subscriptions.opmlImportTitle": "Import OPML XML",
  "settings.subscriptions.opmlTextareaPlaceholder": "Paste OPML 1.0 / 2.0 XML here...",
  "settings.subscriptions.opmlAllowPrivateLabel": "Allow self-hosted private network feeds",
  "settings.subscriptions.opmlImportSubmit": "Import",
  "settings.subscriptions.opmlImporting": "Importing...",
  "settings.subscriptions.opmlImportDone":
    "OPML imported: {created} created, {skipped} duplicate(s) skipped.",
  "settings.subscriptions.opmlExportTitle": "Exported OPML 2.0 XML ({count} subscriptions)",
  "settings.subscriptions.opmlDownloadBtn": "Download .opml",
  "settings.subscriptions.closeBtn": "Close",

  "settings.subscriptions.defaultsHeading": "Scheduler & default item policies",
  "settings.subscriptions.defaultsEnableTitle": "Enable automatic background polling",
  "settings.subscriptions.defaultsEnableDesc":
    "Periodically check enabled subscriptions and ingest new entries into your library.",
  "settings.subscriptions.defaultsPollLabel": "Default poll interval (seconds)",
  "settings.subscriptions.defaultsMaxItemsLabel": "Default max items per sync",
  "settings.subscriptions.defaultsPauseBatteryLabel": "Pause background sync while on battery power",
  "settings.subscriptions.defaultsPauseSaverLabel": "Pause background sync while Energy Saver is active",
  "settings.subscriptions.defaultsSaveBtn": "Save scheduler settings",

  "settings.subscriptions.noticeSavedDefaults": "Saved global subscription settings.",
  "settings.subscriptions.noticeCreated": "Subscription created and scheduled.",
  "settings.subscriptions.noticeUpdated": "Subscription updated.",
  "settings.subscriptions.noticeDeleted":
    "Subscription deleted ({deleted} exclusive items removed, {retained} shared items kept).",
  "settings.subscriptions.noticeSynced":
    "Sync finished: {ingested} ingested, {deduped} deduped.",
  "settings.subscriptions.noticeSyncedAll":
    "Synced all subscriptions: {ingested} ingested, {failed} failed.",

  "settings.subscriptions.tabFeed": "Feeds & News",
  "settings.subscriptions.tabEmail": "Email (IMAP)",
  "settings.subscriptions.tabWebpage": "Web Watch",
  "settings.subscriptions.tabMaildir": "Local Maildir/.eml",
  "settings.subscriptions.webpageUrlLabel": "Monitored webpage URL",
  "settings.subscriptions.webpageUrlPlaceholder": "https://example.com/changelog",
  "settings.subscriptions.webpageSelectorLabel": "CSS selector (optional; auto-extracts main content when blank)",
  "settings.subscriptions.webpageSelectorPlaceholder": "e.g. #release-notes or main article",
  "settings.subscriptions.webpageExcludeSelectorsLabel": "Exclude CSS selectors (comma-separated, optional)",
  "settings.subscriptions.webpageExcludeSelectorsPlaceholder": "e.g. .ads, .sidebar, nav",
  "settings.subscriptions.webpageChangeModeLabel": "Change storage mode",
  "settings.subscriptions.webpageChangeInPlace": "Update single item in place with new revisions (recommended)",
  "settings.subscriptions.webpageChangeSnapshot": "Create a separate snapshot item on each change",
  "settings.subscriptions.webpageMinChangeLabel": "Minimum changed chars threshold (0–10000)",
  "settings.subscriptions.webpageIncludeDiffLabel": "Include Markdown diff summary block on updates",
  "settings.subscriptions.webpageTestSuccess":
    "Webpage verified: {title} ({count} region(s) matched, {ms} ms)",
  "settings.subscriptions.webpageCardSelector": "Selector: {selector}",
  "settings.subscriptions.maildirPathLabel": "Local Maildir or .eml folder (absolute path)",
  "settings.subscriptions.maildirPathPlaceholder": "e.g. C:\\Mail\\Newsletters or /home/user/Maildir",
  "settings.subscriptions.maildirBrowseBtn": "Browse folder…",
  "settings.subscriptions.maildirReadOnlyHint":
    "Strictly read-only scan across new/, cur/, Maildir++ subfolders, and .eml files; source files are never moved or altered.",
  "settings.subscriptions.maildirIncludeSubfoldersLabel": "Include nested folders & Maildir++ subfolders (always skips tmp)",
  "settings.subscriptions.maildirLookbackLabel": "Initial lookback days (0 = unlimited, default 30)",
  "settings.subscriptions.maildirPathRequiredError": "Please enter or choose a local Maildir folder path.",
  "settings.subscriptions.maildirTestSuccess":
    "Directory readable: {title} ({mailboxes} folder(s), {count} message(s), {ms} ms)",
  "settings.subscriptions.maildirCardEndpoint": "Local folder: {path}",
  "settings.subscriptions.emailPresetLabel": "Email provider preset",
  "settings.subscriptions.emailPreset.qq": "QQ Mail (imap.qq.com)",
  "settings.subscriptions.emailPreset.exmail": "Tencent Exmail (imap.exmail.qq.com)",
  "settings.subscriptions.emailPreset.163": "NetEase 163 Mail (imap.163.com)",
  "settings.subscriptions.emailPreset.126": "NetEase 126 Mail (imap.126.com)",
  "settings.subscriptions.emailPreset.icloud": "iCloud Mail (imap.mail.me.com)",
  "settings.subscriptions.emailPreset.gmail": "Gmail (2FA + App Password)",
  "settings.subscriptions.emailPreset.fastmail": "Fastmail (imap.fastmail.com)",
  "settings.subscriptions.emailPreset.custom": "Custom IMAP / Enterprise / Local bridge",
  "settings.subscriptions.emailGuide.qq":
    "Open QQ Mail Settings -> Account -> enable IMAP/SMTP, then generate a 16-char authorization code for the password field.",
  "settings.subscriptions.emailGuide.exmail":
    "Enable IMAP in Tencent Exmail; if WeChat login protection is active, generate a client-specific app password.",
  "settings.subscriptions.emailGuide.163":
    "Enable IMAP in 163 Mail Settings -> POP3/SMTP/IMAP and generate an authorization password (sends read-only IMAP ID automatically).",
  "settings.subscriptions.emailGuide.126":
    "Enable IMAP in 126 Mail Settings -> POP3/SMTP/IMAP and generate an authorization password (sends read-only IMAP ID automatically).",
  "settings.subscriptions.emailGuide.icloud":
    "Visit account.apple.com -> Sign-In and Security -> generate an App-Specific Password for IMAP.",
  "settings.subscriptions.emailGuide.gmail":
    "With Google 2-Step Verification enabled, create a 16-character App Password under Google Account Security.",
  "settings.subscriptions.emailGuide.fastmail":
    "Open Fastmail Settings -> Privacy & Security -> Integrations and create a Mail (IMAP) App Password.",
  "settings.subscriptions.emailGuide.custom":
    "Enter the IMAP host and port for Dovecot/Postfix, corporate mail, or a loopback mail bridge (strictly read-only EXAMINE/BODY.PEEK).",
  "settings.subscriptions.emailHostLabel": "IMAP server host",
  "settings.subscriptions.emailPortLabel": "Port",
  "settings.subscriptions.emailSecurityLabel": "Transport security",
  "settings.subscriptions.emailSecurityTls": "Implicit TLS / IMAPS (recommended, 993)",
  "settings.subscriptions.emailSecurityStartTls": "STARTTLS explicit upgrade (143)",
  "settings.subscriptions.emailSecurityPlaintextLocal": "Loopback plaintext only (127.0.0.1 bridge/test)",
  "settings.subscriptions.emailSendIdLabel": "Send read-only IMAP ID after login (required for 163 / 126)",
  "settings.subscriptions.emailUsernameLabel": "Email address / username",
  "settings.subscriptions.emailPasswordLabel": "App password / auth code (write-only)",
  "settings.subscriptions.emailTestNeedsCredsError":
    "Enter both username and app password before probing the IMAP connection.",
  "settings.subscriptions.emailHostRequiredError": "Please enter an IMAP server host.",
  "settings.subscriptions.emailMailboxesHeading": "Mailboxes to sync (select at least one)",
  "settings.subscriptions.emailMailboxesInputLabel": "Mailboxes (comma-separated)",
  "settings.subscriptions.emailLookbackLabel": "Initial lookback days (1-365, default 7)",
  "settings.subscriptions.emailInitialMaxLabel": "Initial max emails (default 30)",
  "settings.subscriptions.emailSkipAutoSubmittedLabel": "Skip auto-replies, bounces, and bots (Auto-Submitted)",
  "settings.subscriptions.emailAttachmentPolicyLabel": "Attachment policy",
  "settings.subscriptions.emailAttachmentIgnore": "Record filename/size manifest only (default)",
  "settings.subscriptions.emailAttachmentSaveDocuments": "Save safe whitelisted attachments as linked items (<=20 MB)",
  "settings.subscriptions.emailSaveInlineImagesLabel": "Also save inline image attachments (when saving attachments)",
  "settings.subscriptions.emailAllowedSendersLabel": "Allowed senders (comma-separated address or @domain)",
  "settings.subscriptions.emailBlockedSendersLabel": "Blocked senders (comma-separated address or @domain)",
  "settings.subscriptions.emailRequireListUnsubscribeLabel": "Only ingest emails containing a List-Unsubscribe header",
  "settings.subscriptions.emailCardEndpoint": "IMAP {host}:{port} · Mailboxes: {mailboxes}",
  "settings.subscriptions.emailTestSuccess":
    "Connected: {title} ({mailboxes} folders discovered, {count} recent messages, {ms} ms)",

  // ---- AI Periodic Subscription Digests ----
  "settings.subscriptions.digests.heading": "AI Subscription Digests ({count})",
  "settings.subscriptions.digests.subheading":
    "Compile daily or weekly Markdown briefings with clickable item provenance; private items stay local by default.",
  "settings.subscriptions.digests.newBtn": "New digest",
  "settings.subscriptions.digests.emptyList":
    "No periodic digests configured yet. Click \"New digest\" to create one.",
  "settings.subscriptions.digests.formCreateHeading": "New Subscription Digest",
  "settings.subscriptions.digests.formEditHeading": "Edit Subscription Digest",
  "settings.subscriptions.digests.nameLabel": "Digest name",
  "settings.subscriptions.digests.namePlaceholder": "e.g. Morning Tech Briefing",
  "settings.subscriptions.digests.scopeKindLabel": "Scope",
  "settings.subscriptions.digests.scopeKind.all": "All subscriptions",
  "settings.subscriptions.digests.scopeKind.subscriptions":
    "Selected subscriptions",
  "settings.subscriptions.digests.scopeKind.category": "By default category",
  "settings.subscriptions.digests.scopeKind.tag": "By default tag",
  "settings.subscriptions.digests.scopeSubsHeading":
    "Select subscriptions to include (at least one)",
  "settings.subscriptions.digests.scopeSubsEmpty":
    "No subscriptions available yet.",
  "settings.subscriptions.digests.scopeCategoryLabel": "Target subscription category",
  "settings.subscriptions.digests.scopeTagLabel": "Target subscription tag",
  "settings.subscriptions.digests.cadenceLabel": "Cadence",
  "settings.subscriptions.digests.cadence.daily": "Daily",
  "settings.subscriptions.digests.cadence.weekly": "Weekly",
  "settings.subscriptions.digests.weekdayLabel": "Weekday",
  "settings.subscriptions.digests.weekday.1": "Mon",
  "settings.subscriptions.digests.weekday.2": "Tue",
  "settings.subscriptions.digests.weekday.3": "Wed",
  "settings.subscriptions.digests.weekday.4": "Thu",
  "settings.subscriptions.digests.weekday.5": "Fri",
  "settings.subscriptions.digests.weekday.6": "Sat",
  "settings.subscriptions.digests.weekday.7": "Sun",
  "settings.subscriptions.digests.hourLabel": "Hour (0-23)",
  "settings.subscriptions.digests.minuteLabel": "Minute (0-59)",
  "settings.subscriptions.digests.maxItemsLabel": "Max source items (1-100)",
  "settings.subscriptions.digests.outputCategoryLabel":
    "Output category (optional)",
  "settings.subscriptions.digests.outputTagsLabel":
    "Output tags (comma-separated, optional)",
  "settings.subscriptions.digests.promptLabel":
    "Custom focus prompt (optional, max 500 chars)",
  "settings.subscriptions.digests.promptPlaceholder":
    "e.g. Highlight architecture changes, benchmarks, and security advisories.",
  "settings.subscriptions.digests.skipEmptyLabel":
    "Skip generation when no new items arrive in window",
  "settings.subscriptions.digests.runImmediatelyLabel":
    "Generate the first digest immediately after creating",
  "settings.subscriptions.digests.saveBtn": "Save digest",
  "settings.subscriptions.digests.nameRequiredError":
    "Please enter a digest name.",
  "settings.subscriptions.digests.scopeSubsRequiredError":
    "Select at least one subscription.",
  "settings.subscriptions.digests.scopeValueRequiredError":
    "Please enter a target category or tag.",
  "settings.subscriptions.digests.noticeCreated": "Digest schedule created.",
  "settings.subscriptions.digests.noticeCreatedRunFailed":
    "Digest schedule created, but initial generation failed: {error}",
  "settings.subscriptions.digests.noticeUpdated": "Digest schedule updated.",
  "settings.subscriptions.digests.noticeSkippedEmpty":
    "No new items in window; skipped empty digest run.",
  "settings.subscriptions.digests.noticeGenerated":
    "Digest generated ({mode}, {cited} citation(s)).",
  "settings.subscriptions.digests.noticeDeleted":
    "Digest deleted ({deleted} generated digest item(s) removed).",
  "settings.subscriptions.digests.mode.llm": "AI summary",
  "settings.subscriptions.digests.mode.localExtractive": "Local extractive",
  "settings.subscriptions.digests.status.enabled": "Enabled",
  "settings.subscriptions.digests.status.paused": "Paused",
  "settings.subscriptions.digests.scopeSummary.all": "Scope: All subscriptions",
  "settings.subscriptions.digests.scopeSummary.subscriptions":
    "Scope: {count} selected subscription(s)",
  "settings.subscriptions.digests.scopeSummary.category":
    "Scope: Category \"{value}\"",
  "settings.subscriptions.digests.scopeSummary.tag": "Scope: Tag \"{value}\"",
  "settings.subscriptions.digests.scheduleDaily": "Daily {time}",
  "settings.subscriptions.digests.scheduleWeekly": "Weekly {weekday} {time}",
  "settings.subscriptions.digests.lastRunAt": "Last run: {time}",
  "settings.subscriptions.digests.neverRun": "Never run",
  "settings.subscriptions.digests.nextRunAt": "Next run: {time}",
  "settings.subscriptions.digests.latestSummary":
    "Latest: {status} · {sources} source(s) · {cited} cited",
  "settings.subscriptions.digests.action.runNow": "Run now",
  "settings.subscriptions.digests.action.running": "Generating…",
  "settings.subscriptions.digests.action.openLatest": "Open latest digest",
  "settings.subscriptions.digests.action.openDigest": "Open digest",
  "settings.subscriptions.digests.deleteConfirmPrompt":
    "Delete digest schedule \"{name}\"? Original subscribed items stay in your library.",
  "settings.subscriptions.digests.deleteItemsCheckbox":
    "Also soft-delete digest note items created by this schedule",
  "settings.subscriptions.digests.runsHeading": "Recent digest runs",
  "settings.subscriptions.digests.runStats": "{sources} src / {cited} cited",
  "settings.subscriptions.digests.runExcludedPrivate":
    "{count} private excluded",
  "settings.subscriptions.digests.runStatus.running": "Running",
  "settings.subscriptions.digests.runStatus.succeeded": "Succeeded",
  "settings.subscriptions.digests.runStatus.skipped_empty": "Skipped (empty)",
  "settings.subscriptions.digests.runStatus.failed": "Failed",
  "settings.subscriptions.digests.runStatus.skipped_power": "Skipped (power)",
} as const satisfies Record<keyof typeof zhSubscriptions, string>;
