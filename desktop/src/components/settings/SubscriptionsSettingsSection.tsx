import { useCallback, useEffect, useState } from "react";
import type { FormEvent } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  CloudPolicy,
  DiscoveredFeedDto,
  SecurityLevel,
  SubscriptionAutoPipelineMode,
  SubscriptionCredentialInput,
  SubscriptionDigestCadence,
  SubscriptionDigestDto,
  SubscriptionDigestRunDto,
  SubscriptionDigestScopeKind,
  SubscriptionDto,
  SubscriptionEmailAttachmentPolicy,
  SubscriptionEmailConfigDto,
  SubscriptionFeedConfigDto,
  SubscriptionFeedContentMode,
  SubscriptionImapSecurity,
  SubscriptionKind,
  SubscriptionLocalMaildirConfigDto,
  SubscriptionRunDto,
  SubscriptionRuntimeStatus,
  SubscriptionSettings,
  SubscriptionWebPageChangeMode,
  SubscriptionWebPageConfigDto,
  TestSubscriptionResult,
} from "../../bridge/types";
import {
  DEFAULT_SUBSCRIPTION_SETTINGS,
  EMAIL_IMAP_PRESETS,
} from "../../bridge/types";
import { useI18n } from "../../i18n";

interface SubscriptionsSettingsSectionProps {
  active: boolean;
  bridge: DesktopBridge;
  mock?: boolean;
  onRefresh: () => void;
  onLibraryMutated?: () => void;
  onOpenItem?: (itemId: string) => void;
  onClose: () => void;
}

type AuthDraftKind = "none" | "http_bearer" | "http_basic";

interface SubscriptionFormState {
  editingId: string | null;
  url: string;
  name: string;
  kind: SubscriptionKind;
  contentMode: SubscriptionFeedContentMode;
  allowPrivateNetwork: boolean;
  initialMaxItems: number;
  followItemUpdates: boolean;
  pollIntervalSec: number;
  maxItemsPerSync: number;
  autoPipelineMode: SubscriptionAutoPipelineMode;
  securityLevel: SecurityLevel;
  cloudPolicy: CloudPolicy;
  defaultCategory: string;
  defaultTagsText: string;
  includeKeywordsText: string;
  excludeKeywordsText: string;
  authKind: AuthDraftKind;
  headerName: string;
  token: string;
  username: string;
  password: string;
  clearCredential: boolean;
  // Email (IMAP) fields
  presetId: string;
  host: string;
  port: number;
  emailSecurity: SubscriptionImapSecurity;
  mailboxesText: string;
  lookbackDays: number;
  skipAutoSubmitted: boolean;
  attachmentPolicy: SubscriptionEmailAttachmentPolicy;
  saveInlineImages: boolean;
  sendImapId: boolean;
  allowedSendersText: string;
  blockedSendersText: string;
  requireListUnsubscribe: boolean;
  // WebPage Monitor fields
  cssSelector: string;
  excludeSelectorsText: string;
  changeMode: SubscriptionWebPageChangeMode;
  includeDiff: boolean;
  minChangeChars: number;
  // Local Maildir fields
  maildirPath: string;
  maildirIncludeSubfolders: boolean;
  maildirLookbackDays: number;
}

function emptyForm(defaults: SubscriptionSettings): SubscriptionFormState {
  const qqPreset = EMAIL_IMAP_PRESETS[0];
  return {
    editingId: null,
    url: "",
    name: "",
    kind: "rss_atom",
    contentMode: "feed_content",
    allowPrivateNetwork: false,
    initialMaxItems: 20,
    followItemUpdates: false,
    pollIntervalSec: defaults.defaultPollIntervalSec,
    maxItemsPerSync: defaults.defaultMaxItemsPerSync,
    autoPipelineMode: defaults.defaultAutoPipelineMode,
    securityLevel: defaults.defaultSecurityLevel,
    cloudPolicy: defaults.defaultCloudPolicy,
    defaultCategory: "",
    defaultTagsText: "",
    includeKeywordsText: "",
    excludeKeywordsText: "",
    authKind: "none",
    headerName: "",
    token: "",
    username: "",
    password: "",
    clearCredential: false,
    presetId: qqPreset.id,
    host: qqPreset.host,
    port: qqPreset.port,
    emailSecurity: qqPreset.security,
    mailboxesText: "INBOX",
    lookbackDays: 7,
    skipAutoSubmitted: true,
    attachmentPolicy: "ignore",
    saveInlineImages: false,
    sendImapId: qqPreset.sendImapId,
    allowedSendersText: "",
    blockedSendersText: "",
    requireListUnsubscribe: false,
    cssSelector: "",
    excludeSelectorsText: "",
    changeMode: "update_in_place",
    includeDiff: true,
    minChangeChars: 20,
    maildirPath: "",
    maildirIncludeSubfolders: true,
    maildirLookbackDays: 30,
  };
}

function formFromSubscription(sub: SubscriptionDto): SubscriptionFormState {
  const cfg = sub.config;
  const email = sub.emailConfig;
  const web = sub.webPageConfig;
  const maildir = sub.localMaildirConfig;
  const filters = email?.filters ?? maildir?.filters ?? web?.filters ?? cfg?.filters;
  const qqPreset = EMAIL_IMAP_PRESETS[0];
  return {
    editingId: sub.id,
    url: web?.url ?? cfg?.url ?? "",
    name: sub.name,
    kind: sub.kind,
    contentMode: cfg?.contentMode ?? "feed_content",
    allowPrivateNetwork:
      email?.allowPrivateNetwork ??
      web?.allowPrivateNetwork ??
      cfg?.allowPrivateNetwork ??
      false,
    initialMaxItems:
      email?.initialMaxItems ??
      maildir?.initialMaxItems ??
      cfg?.initialMaxItems ??
      (sub.kind === "email_imap" || sub.kind === "local_maildir" ? 30 : 20),
    followItemUpdates: cfg?.followItemUpdates ?? false,
    pollIntervalSec: sub.pollIntervalSec,
    maxItemsPerSync: sub.maxItemsPerSync,
    autoPipelineMode: sub.autoPipelineMode,
    securityLevel: sub.securityLevel,
    cloudPolicy: sub.cloudPolicy,
    defaultCategory: sub.defaultCategory ?? "",
    defaultTagsText: sub.defaultTags.join(", "),
    includeKeywordsText: (filters?.includeKeywords ?? []).join(", "),
    excludeKeywordsText: (filters?.excludeKeywords ?? []).join(", "),
    authKind: "none",
    headerName: "",
    token: "",
    username: "",
    password: "",
    clearCredential: false,
    presetId: email?.presetId ?? (sub.kind === "email_imap" ? "custom" : qqPreset.id),
    host: email?.host ?? qqPreset.host,
    port: email?.port ?? qqPreset.port,
    emailSecurity: email?.security ?? qqPreset.security,
    mailboxesText: (email?.mailboxes ?? ["INBOX"]).join(", "),
    lookbackDays: email?.lookbackDays ?? 7,
    skipAutoSubmitted: email?.skipAutoSubmitted ?? maildir?.skipAutoSubmitted ?? true,
    attachmentPolicy: email?.attachmentPolicy ?? maildir?.attachmentPolicy ?? "ignore",
    saveInlineImages: email?.saveInlineImages ?? maildir?.saveInlineImages ?? false,
    sendImapId: email?.sendImapId ?? qqPreset.sendImapId,
    allowedSendersText: (filters?.allowedSenders ?? []).join(", "),
    blockedSendersText: (filters?.blockedSenders ?? []).join(", "),
    requireListUnsubscribe: filters?.requireListUnsubscribe ?? false,
    cssSelector: web?.cssSelector ?? "",
    excludeSelectorsText: (web?.excludeSelectors ?? []).join(", "),
    changeMode: web?.changeMode ?? "update_in_place",
    includeDiff: web?.includeDiff ?? true,
    minChangeChars: web?.minChangeChars ?? 20,
    maildirPath: maildir?.rootPath ?? "",
    maildirIncludeSubfolders: maildir?.includeSubfolders ?? true,
    maildirLookbackDays: maildir?.lookbackDays ?? 30,
  };
}

function splitCommaList(raw: string): string[] {
  return raw
    .split(/[,，\n]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

interface DigestFormState {
  editingId: string | null;
  name: string;
  scopeKind: SubscriptionDigestScopeKind;
  scopeSubscriptionIds: string[];
  scopeValue: string;
  cadence: SubscriptionDigestCadence;
  scheduleHour: number;
  scheduleMinute: number;
  scheduleWeekday: number;
  tzOffsetMinutes: number;
  maxSourceItems: number;
  skipWhenEmpty: boolean;
  customPrompt: string;
  securityLevel: SecurityLevel;
  cloudPolicy: CloudPolicy;
  outputCategory: string;
  outputTagsText: string;
  runImmediately: boolean;
}

function localTimezoneOffsetMinutes(): number {
  const offset = -new Date().getTimezoneOffset();
  const normalized = offset === 0 ? 0 : offset;
  return Math.max(-720, Math.min(840, normalized));
}

function emptyDigestForm(): DigestFormState {
  return {
    editingId: null,
    name: "",
    scopeKind: "all",
    scopeSubscriptionIds: [],
    scopeValue: "",
    cadence: "daily",
    scheduleHour: 9,
    scheduleMinute: 0,
    scheduleWeekday: 1,
    tzOffsetMinutes: localTimezoneOffsetMinutes(),
    maxSourceItems: 30,
    skipWhenEmpty: true,
    customPrompt: "",
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    outputCategory: "",
    outputTagsText: "",
    runImmediately: false,
  };
}

function digestToForm(digest: SubscriptionDigestDto): DigestFormState {
  return {
    editingId: digest.id,
    name: digest.name,
    scopeKind: digest.scopeKind,
    scopeSubscriptionIds: [...digest.scopeSubscriptionIds],
    scopeValue: digest.scopeValue ?? "",
    cadence: digest.cadence,
    scheduleHour: digest.scheduleHour,
    scheduleMinute: digest.scheduleMinute,
    scheduleWeekday: digest.scheduleWeekday,
    tzOffsetMinutes: digest.tzOffsetMinutes,
    maxSourceItems: digest.maxSourceItems,
    skipWhenEmpty: digest.skipWhenEmpty,
    customPrompt: digest.customPrompt ?? "",
    securityLevel: digest.securityLevel,
    cloudPolicy: digest.cloudPolicy,
    outputCategory: digest.outputCategory ?? "",
    outputTagsText: digest.outputTags.join(", "),
    runImmediately: false,
  };
}

function padTwo(value: number): string {
  return String(value).padStart(2, "0");
}

function digestWeekdayKey(weekday: number) {
  switch (weekday) {
    case 2:
      return "settings.subscriptions.digests.weekday.2" as const;
    case 3:
      return "settings.subscriptions.digests.weekday.3" as const;
    case 4:
      return "settings.subscriptions.digests.weekday.4" as const;
    case 5:
      return "settings.subscriptions.digests.weekday.5" as const;
    case 6:
      return "settings.subscriptions.digests.weekday.6" as const;
    case 7:
      return "settings.subscriptions.digests.weekday.7" as const;
    default:
      return "settings.subscriptions.digests.weekday.1" as const;
  }
}

function digestRunStatusKey(status: SubscriptionDigestRunDto["status"]) {
  switch (status) {
    case "running":
      return "settings.subscriptions.digests.runStatus.running" as const;
    case "skipped_empty":
      return "settings.subscriptions.digests.runStatus.skipped_empty" as const;
    case "failed":
      return "settings.subscriptions.digests.runStatus.failed" as const;
    case "skipped_power":
      return "settings.subscriptions.digests.runStatus.skipped_power" as const;
    default:
      return "settings.subscriptions.digests.runStatus.succeeded" as const;
  }
}

function emailPresetGuideKey(presetId: string) {
  const found =
    EMAIL_IMAP_PRESETS.find((preset) => preset.id === presetId) ??
    EMAIL_IMAP_PRESETS[EMAIL_IMAP_PRESETS.length - 1];
  return found.guideKey;
}

function buildFeedConfig(form: SubscriptionFormState): SubscriptionFeedConfigDto {
  return {
    url: form.url.trim(),
    contentMode: form.contentMode,
    allowPrivateNetwork: form.allowPrivateNetwork,
    filters: {
      includeKeywords: splitCommaList(form.includeKeywordsText),
      excludeKeywords: splitCommaList(form.excludeKeywordsText),
      allowedSenders: [],
      blockedSenders: [],
      requireListUnsubscribe: false,
    },
    initialMaxItems: form.initialMaxItems,
    followItemUpdates: form.followItemUpdates,
  };
}

function buildEmailConfig(
  form: SubscriptionFormState,
): SubscriptionEmailConfigDto {
  const mailboxes = splitCommaList(form.mailboxesText);
  return {
    host: form.host.trim(),
    port: Math.max(1, Math.min(65535, form.port || 993)),
    security: form.emailSecurity,
    mailboxes: mailboxes.length > 0 ? mailboxes : ["INBOX"],
    allowPrivateNetwork: form.allowPrivateNetwork,
    lookbackDays: Math.max(1, Math.min(365, form.lookbackDays || 7)),
    initialMaxItems: Math.max(1, Math.min(200, form.initialMaxItems || 30)),
    filters: {
      includeKeywords: splitCommaList(form.includeKeywordsText),
      excludeKeywords: splitCommaList(form.excludeKeywordsText),
      allowedSenders: splitCommaList(form.allowedSendersText),
      blockedSenders: splitCommaList(form.blockedSendersText),
      requireListUnsubscribe: form.requireListUnsubscribe,
    },
    skipAutoSubmitted: form.skipAutoSubmitted,
    attachmentPolicy: form.attachmentPolicy,
    saveInlineImages:
      form.attachmentPolicy === "save_documents" ? form.saveInlineImages : false,
    sendImapId: form.sendImapId,
    presetId: form.presetId !== "custom" ? form.presetId : undefined,
  };
}

function buildWebPageConfig(
  form: SubscriptionFormState,
): SubscriptionWebPageConfigDto {
  const sel = form.cssSelector.trim();
  return {
    url: form.url.trim(),
    cssSelector: sel ? sel : undefined,
    excludeSelectors: splitCommaList(form.excludeSelectorsText),
    allowPrivateNetwork: form.allowPrivateNetwork,
    changeMode: form.changeMode,
    includeDiff: form.includeDiff,
    minChangeChars: Math.max(0, Math.min(10000, form.minChangeChars)),
    filters: {
      includeKeywords: splitCommaList(form.includeKeywordsText),
      excludeKeywords: splitCommaList(form.excludeKeywordsText),
      allowedSenders: [],
      blockedSenders: [],
      requireListUnsubscribe: false,
    },
  };
}

function buildLocalMaildirConfig(
  form: SubscriptionFormState,
): SubscriptionLocalMaildirConfigDto {
  return {
    rootPath: form.maildirPath.trim(),
    includeSubfolders: form.maildirIncludeSubfolders,
    lookbackDays: Math.max(0, Math.min(3650, form.maildirLookbackDays)),
    initialMaxItems: Math.max(1, Math.min(200, form.initialMaxItems || 30)),
    filters: {
      includeKeywords: splitCommaList(form.includeKeywordsText),
      excludeKeywords: splitCommaList(form.excludeKeywordsText),
      allowedSenders: splitCommaList(form.allowedSendersText),
      blockedSenders: splitCommaList(form.blockedSendersText),
      requireListUnsubscribe: form.requireListUnsubscribe,
    },
    skipAutoSubmitted: form.skipAutoSubmitted,
    attachmentPolicy: form.attachmentPolicy,
    saveInlineImages:
      form.attachmentPolicy === "save_documents" ? form.saveInlineImages : false,
  };
}

function folderBaseName(path: string): string {
  const parts = path.trim().split(/[/\\]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path.trim();
}

function buildCredentialInput(
  form: SubscriptionFormState,
): SubscriptionCredentialInput | undefined {
  if (form.kind === "local_maildir") {
    return undefined;
  }
  if (form.kind === "email_imap") {
    if (form.username.trim() && form.password) {
      return {
        kind: "imap_password",
        username: form.username.trim(),
        password: form.password,
      };
    }
    return undefined;
  }
  if (form.authKind === "http_bearer" && form.token.trim()) {
    return {
      kind: "http_bearer",
      header_name: form.headerName.trim() || undefined,
      token: form.token.trim(),
    };
  }
  if (
    form.authKind === "http_basic" &&
    (form.username.trim() || form.password.trim())
  ) {
    return {
      kind: "http_basic",
      username: form.username.trim(),
      password: form.password,
    };
  }
  return undefined;
}

function statusKey(
  status: SubscriptionDto["status"],
):
  | "settings.subscriptions.status.active"
  | "settings.subscriptions.status.paused"
  | "settings.subscriptions.status.error"
  | "settings.subscriptions.status.auth_required"
  | "settings.subscriptions.status.gone" {
  switch (status) {
    case "paused":
      return "settings.subscriptions.status.paused";
    case "error":
      return "settings.subscriptions.status.error";
    case "auth_required":
      return "settings.subscriptions.status.auth_required";
    case "gone":
      return "settings.subscriptions.status.gone";
    default:
      return "settings.subscriptions.status.active";
  }
}

function kindKey(
  kind: SubscriptionKind,
):
  | "settings.subscriptions.kind.rss_atom"
  | "settings.subscriptions.kind.json_feed"
  | "settings.subscriptions.kind.email_imap"
  | "settings.subscriptions.kind.web_page"
  | "settings.subscriptions.kind.local_maildir" {
  switch (kind) {
    case "json_feed":
      return "settings.subscriptions.kind.json_feed";
    case "email_imap":
      return "settings.subscriptions.kind.email_imap";
    case "web_page":
      return "settings.subscriptions.kind.web_page";
    case "local_maildir":
      return "settings.subscriptions.kind.local_maildir";
    default:
      return "settings.subscriptions.kind.rss_atom";
  }
}

function runStatusKey(
  status: SubscriptionRunDto["status"],
):
  | "settings.subscriptions.runStatus.running"
  | "settings.subscriptions.runStatus.succeeded"
  | "settings.subscriptions.runStatus.partial"
  | "settings.subscriptions.runStatus.failed"
  | "settings.subscriptions.runStatus.skipped_power" {
  switch (status) {
    case "running":
      return "settings.subscriptions.runStatus.running";
    case "partial":
      return "settings.subscriptions.runStatus.partial";
    case "failed":
      return "settings.subscriptions.runStatus.failed";
    case "skipped_power":
      return "settings.subscriptions.runStatus.skipped_power";
    default:
      return "settings.subscriptions.runStatus.succeeded";
  }
}

export function SubscriptionsSettingsSection({
  active,
  bridge,
  mock = false,
  onRefresh,
  onLibraryMutated,
  onOpenItem,
  onClose,
}: SubscriptionsSettingsSectionProps) {
  const { t, locale } = useI18n();

  const [settings, setSettings] = useState<SubscriptionSettings>({
    ...DEFAULT_SUBSCRIPTION_SETTINGS,
  });
  const [settingsDraft, setSettingsDraft] = useState<SubscriptionSettings>({
    ...DEFAULT_SUBSCRIPTION_SETTINGS,
  });
  const [runtime, setRuntime] = useState<SubscriptionRuntimeStatus | null>(null);
  const [subscriptions, setSubscriptions] = useState<SubscriptionDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [syncingAll, setSyncingAll] = useState(false);
  const [syncingId, setSyncingId] = useState<string | null>(null);

  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [formOpen, setFormOpen] = useState(false);
  const [form, setForm] = useState<SubscriptionFormState>(() =>
    emptyForm(DEFAULT_SUBSCRIPTION_SETTINGS),
  );
  const [discovering, setDiscovering] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredFeedDto[]>([]);
  const [discoveredMailboxes, setDiscoveredMailboxes] = useState<string[]>([]);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<TestSubscriptionResult | null>(
    null,
  );

  const [runsOpenId, setRunsOpenId] = useState<string | null>(null);
  const [runsById, setRunsById] = useState<Record<string, SubscriptionRunDto[]>>(
    {},
  );
  const [deleteTarget, setDeleteTarget] = useState<SubscriptionDto | null>(null);
  const [deleteItemsToo, setDeleteItemsToo] = useState(false);

  const [opmlImportOpen, setOpmlImportOpen] = useState(false);
  const [opmlXmlInput, setOpmlXmlInput] = useState("");
  const [opmlAllowPrivate, setOpmlAllowPrivate] = useState(false);
  const [opmlImporting, setOpmlImporting] = useState(false);
  const [exportedOpml, setExportedOpml] = useState<{
    opmlXml: string;
    exportedCount: number;
  } | null>(null);

  const [digests, setDigests] = useState<SubscriptionDigestDto[]>([]);
  const [digestFormOpen, setDigestFormOpen] = useState(false);
  const [digestForm, setDigestForm] = useState<DigestFormState>(() =>
    emptyDigestForm(),
  );
  const [runningDigestIds, setRunningDigestIds] = useState<
    Record<string, boolean>
  >({});
  const [digestRunsOpenId, setDigestRunsOpenId] = useState<string | null>(null);
  const [digestRunsById, setDigestRunsById] = useState<
    Record<string, SubscriptionDigestRunDto[]>
  >({});
  const [digestDeleteTarget, setDigestDeleteTarget] =
    useState<SubscriptionDigestDto | null>(null);
  const [digestDeleteItemsToo, setDigestDeleteItemsToo] = useState(false);

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [loadedSettings, loadedRuntime, loadedSubs, loadedDigests] =
        await Promise.all([
          bridge.getSubscriptionSettings(),
          bridge.getSubscriptionRuntimeStatus(),
          bridge.listSubscriptions(),
          bridge.listSubscriptionDigests(),
        ]);
      setSettings(loadedSettings);
      setSettingsDraft(loadedSettings);
      setRuntime(loadedRuntime);
      setSubscriptions(loadedSubs);
      setDigests(loadedDigests);
      setError(null);
    } catch (err) {
      setError(describeError(err));
    } finally {
      setLoading(false);
    }
  }, [bridge]);

  useEffect(() => {
    if (active) {
      void loadAll();
    }
  }, [active, loadAll]);

  if (!active) {
    return null;
  }

  const formatTime = (iso?: string) => {
    if (!iso) return "";
    const parsed = new Date(iso);
    if (Number.isNaN(parsed.getTime())) return iso;
    return parsed.toLocaleString(locale);
  };

  const clearFeedback = () => {
    setError(null);
    setNotice(null);
  };

  const openCreateForm = () => {
    clearFeedback();
    setDiscovered([]);
    setDiscoveredMailboxes([]);
    setTestResult(null);
    setForm(emptyForm(settings));
    setFormOpen(true);
  };

  const openEditForm = (sub: SubscriptionDto) => {
    clearFeedback();
    setDiscovered([]);
    setDiscoveredMailboxes(sub.emailConfig?.mailboxes ?? []);
    setTestResult(null);
    setForm(formFromSubscription(sub));
    setFormOpen(true);
  };

  const switchSourceTab = (tab: "feed" | "email" | "webpage" | "maildir") => {
    if (form.editingId) return;
    clearFeedback();
    setDiscovered([]);
    setDiscoveredMailboxes([]);
    setTestResult(null);
    if (tab === "email") {
      setForm((prev) => ({
        ...prev,
        kind: "email_imap",
        initialMaxItems: prev.kind === "email_imap" ? prev.initialMaxItems : 30,
        pollIntervalSec:
          prev.kind === "email_imap" ? prev.pollIntervalSec : 600,
      }));
    } else if (tab === "maildir") {
      setForm((prev) => ({
        ...prev,
        kind: "local_maildir",
        initialMaxItems:
          prev.kind === "local_maildir" ? prev.initialMaxItems : 30,
        pollIntervalSec:
          prev.kind === "local_maildir" ? prev.pollIntervalSec : 600,
      }));
    } else if (tab === "webpage") {
      setForm((prev) => ({
        ...prev,
        kind: "web_page",
        pollIntervalSec: prev.kind === "web_page" ? prev.pollIntervalSec : 3600,
      }));
    } else {
      setForm((prev) => ({
        ...prev,
        kind: prev.kind === "json_feed" ? "json_feed" : "rss_atom",
        initialMaxItems:
          prev.kind === "email_imap" || prev.kind === "local_maildir"
            ? 20
            : prev.initialMaxItems,
        pollIntervalSec:
          prev.kind === "email_imap" ||
          prev.kind === "local_maildir" ||
          prev.kind === "web_page"
            ? settings.defaultPollIntervalSec
            : prev.pollIntervalSec,
      }));
    }
  };

  const handleBrowseMaildir = async () => {
    clearFeedback();
    try {
      const picked = await bridge.pickFolder();
      if (!picked) return;
      setForm((prev) => ({
        ...prev,
        maildirPath: picked,
        name: prev.name.trim() ? prev.name : folderBaseName(picked),
      }));
    } catch (err) {
      setError(describeError(err));
    }
  };

  const toggleMailbox = (mailbox: string, checked: boolean) => {
    setForm((prev) => {
      const current = splitCommaList(prev.mailboxesText);
      const next = checked
        ? current.includes(mailbox)
          ? current
          : [...current, mailbox]
        : current.filter((item) => item !== mailbox);
      return {
        ...prev,
        mailboxesText: next.join(", "),
      };
    });
  };

  const handleDiscover = async () => {
    clearFeedback();
    setDiscovering(true);
    setDiscovered([]);
    try {
      const list = await bridge.discoverFeeds({
        url: form.url,
        allowPrivateNetwork: form.allowPrivateNetwork,
        credential: buildCredentialInput(form),
      });
      setDiscovered(list);
      if (list.length === 1) {
        const only = list[0];
        setForm((prev) => ({
          ...prev,
          url: only.feedUrl,
          kind: only.kind,
          name: prev.name.trim() ? prev.name : only.title,
        }));
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setDiscovering(false);
    }
  };

  const handleTestConnection = async () => {
    clearFeedback();
    if (form.kind === "email_imap") {
      if (!form.host.trim()) {
        setError(t("settings.subscriptions.emailHostRequiredError"));
        return;
      }
      if (!form.username.trim() || !form.password) {
        setError(t("settings.subscriptions.emailTestNeedsCredsError"));
        return;
      }
    } else if (form.kind === "local_maildir") {
      if (!form.maildirPath.trim()) {
        setError(t("settings.subscriptions.maildirPathRequiredError"));
        return;
      }
    }
    setTesting(true);
    setTestResult(null);
    try {
      const isEmail = form.kind === "email_imap";
      const isWebPage = form.kind === "web_page";
      const isMaildir = form.kind === "local_maildir";
      const res = await bridge.testSubscriptionConnection({
        kind: form.kind,
        config:
          !isEmail && !isWebPage && !isMaildir
            ? buildFeedConfig(form)
            : undefined,
        emailConfig: isEmail ? buildEmailConfig(form) : undefined,
        webPageConfig: isWebPage ? buildWebPageConfig(form) : undefined,
        localMaildirConfig: isMaildir
          ? buildLocalMaildirConfig(form)
          : undefined,
        credential: buildCredentialInput(form),
      });
      setTestResult(res);
      if (isEmail && res.mailboxes.length > 0) {
        setDiscoveredMailboxes(res.mailboxes);
      }
      if (res.resolvedTitle && !form.name.trim()) {
        setForm((prev) => ({
          ...prev,
          name: res.resolvedTitle ?? prev.name,
          kind: res.resolvedKind,
        }));
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setTesting(false);
    }
  };

  const handleSubmitForm = async (event: FormEvent) => {
    event.preventDefault();
    clearFeedback();
    const isEmail = form.kind === "email_imap";
    const isWebPage = form.kind === "web_page";
    const isMaildir = form.kind === "local_maildir";
    if (isEmail && !form.host.trim()) {
      setError(t("settings.subscriptions.emailHostRequiredError"));
      return;
    }
    if (isMaildir && !form.maildirPath.trim()) {
      setError(t("settings.subscriptions.maildirPathRequiredError"));
      return;
    }
    setBusy(true);
    try {
      const config =
        !isEmail && !isWebPage && !isMaildir
          ? buildFeedConfig(form)
          : undefined;
      const emailConfig = isEmail ? buildEmailConfig(form) : undefined;
      const webPageConfig = isWebPage ? buildWebPageConfig(form) : undefined;
      const localMaildirConfig = isMaildir
        ? buildLocalMaildirConfig(form)
        : undefined;
      const credential = buildCredentialInput(form);
      const effectiveCloudPolicy: CloudPolicy =
        form.securityLevel === "private" ? "local_only" : form.cloudPolicy;
      const defaultTags = splitCommaList(form.defaultTagsText);
      const defaultCategory = form.defaultCategory.trim() || undefined;

      if (form.editingId) {
        await bridge.updateSubscription({
          id: form.editingId,
          name: form.name.trim(),
          config,
          emailConfig,
          webPageConfig,
          localMaildirConfig,
          credential,
          clearCredential: form.clearCredential ? true : undefined,
          pollIntervalSec: form.pollIntervalSec,
          securityLevel: form.securityLevel,
          cloudPolicy: effectiveCloudPolicy,
          defaultCategory,
          clearDefaultCategory: defaultCategory === undefined ? true : undefined,
          defaultTags,
          autoPipelineMode: form.autoPipelineMode,
          maxItemsPerSync: form.maxItemsPerSync,
        });
        setNotice(t("settings.subscriptions.noticeUpdated"));
      } else {
        await bridge.createSubscription({
          kind: form.kind,
          name: form.name.trim(),
          config,
          emailConfig,
          webPageConfig,
          localMaildirConfig,
          credential,
          pollIntervalSec: form.pollIntervalSec,
          securityLevel: form.securityLevel,
          cloudPolicy: effectiveCloudPolicy,
          defaultCategory,
          defaultTags,
          autoPipelineMode: form.autoPipelineMode,
          maxItemsPerSync: form.maxItemsPerSync,
          enabled: true,
          syncImmediately: false,
        });
        setNotice(t("settings.subscriptions.noticeCreated"));
      }

      setFormOpen(false);
      await loadAll();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleSyncNow = async (sub: SubscriptionDto) => {
    clearFeedback();
    setSyncingId(sub.id);
    try {
      const res = await bridge.syncSubscriptionNow(sub.id);
      setNotice(
        t("settings.subscriptions.noticeSynced", {
          ingested: res.run.ingestedCount,
          deduped: res.run.dedupedCount,
        }),
      );
      await loadAll();
      if (runsOpenId === sub.id) {
        const latestRuns = await bridge.listSubscriptionRuns({
          subscriptionId: sub.id,
          limit: 10,
        });
        setRunsById((prev) => ({ ...prev, [sub.id]: latestRuns }));
      }
      if (res.run.ingestedCount > 0) {
        onRefresh();
        onLibraryMutated?.();
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setSyncingId(null);
    }
  };

  const handleSyncAll = async () => {
    clearFeedback();
    setSyncingAll(true);
    try {
      const res = await bridge.syncAllSubscriptions();
      setNotice(
        t("settings.subscriptions.noticeSyncedAll", {
          ingested: res.totalIngested,
          failed: res.failedCount,
        }),
      );
      await loadAll();
      if (res.totalIngested > 0) {
        onRefresh();
        onLibraryMutated?.();
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setSyncingAll(false);
    }
  };

  const handleToggleEnabled = async (sub: SubscriptionDto) => {
    clearFeedback();
    setBusy(true);
    try {
      await bridge.updateSubscription({
        id: sub.id,
        enabled: !sub.enabled,
      });
      setNotice(t("settings.subscriptions.noticeUpdated"));
      await loadAll();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleRuns = async (sub: SubscriptionDto) => {
    clearFeedback();
    if (runsOpenId === sub.id) {
      setRunsOpenId(null);
      return;
    }
    try {
      const list = await bridge.listSubscriptionRuns({
        subscriptionId: sub.id,
        limit: 10,
      });
      setRunsById((prev) => ({ ...prev, [sub.id]: list }));
      setRunsOpenId(sub.id);
    } catch (err) {
      setError(describeError(err));
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    clearFeedback();
    setBusy(true);
    try {
      const res = await bridge.deleteSubscription({
        id: deleteTarget.id,
        deleteIngestedItems: deleteItemsToo,
      });
      setNotice(
        t("settings.subscriptions.noticeDeleted", {
          deleted: res.deletedExclusiveItems,
          retained: res.retainedSharedItems,
        }),
      );
      setDeleteTarget(null);
      setDeleteItemsToo(false);
      await loadAll();
      if (res.deletedExclusiveItems > 0) {
        onRefresh();
        onLibraryMutated?.();
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleImportOpml = async () => {
    clearFeedback();
    setOpmlImporting(true);
    try {
      const res = await bridge.importOpml({
        opmlXml: opmlXmlInput,
        allowPrivateNetwork: opmlAllowPrivate,
      });
      setNotice(
        t("settings.subscriptions.opmlImportDone", {
          created: res.createdCount,
          skipped: res.skippedDuplicateCount,
        }),
      );
      setOpmlImportOpen(false);
      setOpmlXmlInput("");
      await loadAll();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setOpmlImporting(false);
    }
  };

  const handleExportOpml = async () => {
    clearFeedback();
    try {
      const res = await bridge.exportOpml();
      setExportedOpml(res);
    } catch (err) {
      setError(describeError(err));
    }
  };

  const handleSaveDefaults = async (event: FormEvent) => {
    event.preventDefault();
    clearFeedback();
    setBusy(true);
    try {
      const next: SubscriptionSettings = {
        ...settingsDraft,
        defaultCloudPolicy:
          settingsDraft.defaultSecurityLevel === "private"
            ? "local_only"
            : settingsDraft.defaultCloudPolicy,
      };
      const saved = await bridge.updateSubscriptionSettings(next);
      setSettings(saved);
      setSettingsDraft(saved);
      setNotice(t("settings.subscriptions.noticeSavedDefaults"));
      await loadAll();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const openCreateDigestForm = () => {
    clearFeedback();
    setDigestDeleteTarget(null);
    setDigestForm(emptyDigestForm());
    setDigestFormOpen(true);
  };

  const openEditDigestForm = (digest: SubscriptionDigestDto) => {
    clearFeedback();
    setDigestDeleteTarget(null);
    setDigestForm(digestToForm(digest));
    setDigestFormOpen(true);
  };

  const toggleDigestScopeSub = (subId: string) => {
    setDigestForm((prev) => {
      const has = prev.scopeSubscriptionIds.includes(subId);
      const nextIds = has
        ? prev.scopeSubscriptionIds.filter((id) => id !== subId)
        : [...prev.scopeSubscriptionIds, subId];
      return { ...prev, scopeSubscriptionIds: nextIds };
    });
  };

  const handleSubmitDigestForm = async (event: FormEvent) => {
    event.preventDefault();
    clearFeedback();
    const trimmedName = digestForm.name.trim();
    if (!trimmedName) {
      setError(t("settings.subscriptions.digests.nameRequiredError"));
      return;
    }
    if (
      digestForm.scopeKind === "subscriptions" &&
      digestForm.scopeSubscriptionIds.length === 0
    ) {
      setError(t("settings.subscriptions.digests.scopeSubsRequiredError"));
      return;
    }
    if (
      (digestForm.scopeKind === "category" || digestForm.scopeKind === "tag") &&
      !digestForm.scopeValue.trim()
    ) {
      setError(t("settings.subscriptions.digests.scopeValueRequiredError"));
      return;
    }
    setBusy(true);
    try {
      const effectiveCloudPolicy: CloudPolicy =
        digestForm.securityLevel === "private"
          ? "local_only"
          : digestForm.cloudPolicy;
      const scopeValue =
        digestForm.scopeKind === "category" || digestForm.scopeKind === "tag"
          ? digestForm.scopeValue.trim()
          : undefined;
      const scopeSubscriptionIds =
        digestForm.scopeKind === "subscriptions"
          ? digestForm.scopeSubscriptionIds
          : [];
      const customPrompt = digestForm.customPrompt.trim() || undefined;
      const outputCategory = digestForm.outputCategory.trim() || undefined;
      const outputTags = splitCommaList(digestForm.outputTagsText);

      if (digestForm.editingId) {
        await bridge.updateSubscriptionDigest({
          id: digestForm.editingId,
          name: trimmedName,
          scopeKind: digestForm.scopeKind,
          scopeSubscriptionIds,
          scopeValue,
          clearScopeValue: scopeValue === undefined ? true : undefined,
          cadence: digestForm.cadence,
          scheduleHour: digestForm.scheduleHour,
          scheduleMinute: digestForm.scheduleMinute,
          scheduleWeekday: digestForm.scheduleWeekday,
          tzOffsetMinutes: digestForm.tzOffsetMinutes,
          maxSourceItems: digestForm.maxSourceItems,
          skipWhenEmpty: digestForm.skipWhenEmpty,
          customPrompt,
          clearCustomPrompt: customPrompt === undefined ? true : undefined,
          securityLevel: digestForm.securityLevel,
          cloudPolicy: effectiveCloudPolicy,
          outputCategory,
          clearOutputCategory: outputCategory === undefined ? true : undefined,
          outputTags,
        });
        setDigestFormOpen(false);
        await loadAll();
        setNotice(t("settings.subscriptions.digests.noticeUpdated"));
      } else {
        const created = await bridge.createSubscriptionDigest({
          name: trimmedName,
          scopeKind: digestForm.scopeKind,
          scopeSubscriptionIds,
          scopeValue,
          cadence: digestForm.cadence,
          scheduleHour: digestForm.scheduleHour,
          scheduleMinute: digestForm.scheduleMinute,
          scheduleWeekday: digestForm.scheduleWeekday,
          tzOffsetMinutes: digestForm.tzOffsetMinutes,
          maxSourceItems: digestForm.maxSourceItems,
          skipWhenEmpty: digestForm.skipWhenEmpty,
          customPrompt,
          securityLevel: digestForm.securityLevel,
          cloudPolicy: effectiveCloudPolicy,
          outputCategory,
          outputTags,
          enabled: true,
          runImmediately: digestForm.runImmediately,
        });
        setDigestFormOpen(false);
        await loadAll();
        setNotice(t("settings.subscriptions.digests.noticeCreated"));
        if (
          created.lastErrorMessage ||
          created.latestRun?.status === "failed"
        ) {
          setError(
            t("settings.subscriptions.digests.noticeCreatedRunFailed", {
              error:
                created.lastErrorMessage ??
                created.latestRun?.errorMessage ??
                "",
            }),
          );
        } else if (created.lastDigestItemId) {
          onRefresh();
          onLibraryMutated?.();
        }
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRunDigestNow = async (digest: SubscriptionDigestDto) => {
    if (runningDigestIds[digest.id]) {
      return;
    }
    clearFeedback();
    setRunningDigestIds((prev) => ({ ...prev, [digest.id]: true }));
    try {
      const res = await bridge.runSubscriptionDigestNow({
        digestId: digest.id,
      });
      if (res.run.status === "skipped_empty") {
        setNotice(t("settings.subscriptions.digests.noticeSkippedEmpty"));
      } else {
        setNotice(
          t("settings.subscriptions.digests.noticeGenerated", {
            cited: res.run.citedItemCount,
            mode:
              res.run.generationMode === "llm"
                ? t("settings.subscriptions.digests.mode.llm")
                : t("settings.subscriptions.digests.mode.localExtractive"),
          }),
        );
      }
      await loadAll();
      if (digestRunsOpenId === digest.id) {
        const latestRuns = await bridge.listSubscriptionDigestRuns({
          digestId: digest.id,
          limit: 10,
        });
        setDigestRunsById((prev) => ({ ...prev, [digest.id]: latestRuns }));
      }
      if (res.digestItemId) {
        onRefresh();
        onLibraryMutated?.();
      }
    } catch (err) {
      const message = describeError(err);
      await loadAll().catch(() => {});
      if (digestRunsOpenId === digest.id) {
        try {
          const latestRuns = await bridge.listSubscriptionDigestRuns({
            digestId: digest.id,
            limit: 10,
          });
          setDigestRunsById((prev) => ({ ...prev, [digest.id]: latestRuns }));
        } catch {
          // ignore secondary refresh failure
        }
      }
      setError(message);
    } finally {
      setRunningDigestIds((prev) => {
        if (!prev[digest.id]) return prev;
        const next = { ...prev };
        delete next[digest.id];
        return next;
      });
    }
  };

  const handleToggleDigestEnabled = async (digest: SubscriptionDigestDto) => {
    clearFeedback();
    setBusy(true);
    try {
      await bridge.updateSubscriptionDigest({
        id: digest.id,
        enabled: !digest.enabled,
      });
      setNotice(t("settings.subscriptions.digests.noticeUpdated"));
      await loadAll();
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleDigestRuns = async (digest: SubscriptionDigestDto) => {
    clearFeedback();
    if (digestRunsOpenId === digest.id) {
      setDigestRunsOpenId(null);
      return;
    }
    try {
      const list = await bridge.listSubscriptionDigestRuns({
        digestId: digest.id,
        limit: 10,
      });
      setDigestRunsById((prev) => ({ ...prev, [digest.id]: list }));
      setDigestRunsOpenId(digest.id);
    } catch (err) {
      setError(describeError(err));
    }
  };

  const handleConfirmDeleteDigest = async () => {
    if (!digestDeleteTarget) return;
    clearFeedback();
    setBusy(true);
    try {
      const res = await bridge.deleteSubscriptionDigest({
        id: digestDeleteTarget.id,
        deleteGeneratedItems: digestDeleteItemsToo,
      });
      setNotice(
        t("settings.subscriptions.digests.noticeDeleted", {
          deleted: res.deletedDigestItems,
        }),
      );
      setDigestDeleteTarget(null);
      setDigestDeleteItemsToo(false);
      await loadAll();
      if (res.deletedDigestItems > 0) {
        onRefresh();
        onLibraryMutated?.();
      }
    } catch (err) {
      setError(describeError(err));
    } finally {
      setBusy(false);
    }
  };

  const formatDigestScope = (digest: SubscriptionDigestDto): string => {
    switch (digest.scopeKind) {
      case "subscriptions":
        return t("settings.subscriptions.digests.scopeSummary.subscriptions", {
          count: digest.scopeSubscriptionIds.length,
        });
      case "category":
        return t("settings.subscriptions.digests.scopeSummary.category", {
          value: digest.scopeValue ?? "",
        });
      case "tag":
        return t("settings.subscriptions.digests.scopeSummary.tag", {
          value: digest.scopeValue ?? "",
        });
      default:
        return t("settings.subscriptions.digests.scopeSummary.all");
    }
  };

  const formatDigestSchedule = (digest: SubscriptionDigestDto): string => {
    const timeText = `${padTwo(digest.scheduleHour)}:${padTwo(digest.scheduleMinute)}`;
    if (digest.cadence === "weekly") {
      return t("settings.subscriptions.digests.scheduleWeekly", {
        weekday: t(digestWeekdayKey(digest.scheduleWeekday)),
        time: timeText,
      });
    }
    return t("settings.subscriptions.digests.scheduleDaily", {
      time: timeText,
    });
  };

  const runtimeBadgeLabel = !runtime
    ? t("common.loading")
    : !runtime.enabled
      ? t("settings.subscriptions.runtimeDisabled")
      : runtime.pausedByPower
        ? t("settings.subscriptions.runtimePowerPaused", {
            reason:
              runtime.powerPauseReason === "energy_saver"
                ? t("settings.subscriptions.powerReasonEnergySaver")
                : t("settings.subscriptions.powerReasonBattery"),
          })
        : runtime.running
          ? t("settings.subscriptions.runtimeRunning")
          : mock
            ? t("common.previewMode")
            : t("settings.subscriptions.runtimeStopped");

  const defaultsDirty =
    settingsDraft.enabled !== settings.enabled ||
    settingsDraft.defaultPollIntervalSec !== settings.defaultPollIntervalSec ||
    settingsDraft.defaultMaxItemsPerSync !== settings.defaultMaxItemsPerSync ||
    settingsDraft.defaultAutoPipelineMode !== settings.defaultAutoPipelineMode ||
    settingsDraft.defaultSecurityLevel !== settings.defaultSecurityLevel ||
    settingsDraft.defaultCloudPolicy !== settings.defaultCloudPolicy ||
    settingsDraft.pauseOnBattery !== settings.pauseOnBattery ||
    settingsDraft.pauseOnEnergySaver !== settings.pauseOnEnergySaver;

  return (
    <section
      id="settings-panel-subscriptions"
      role="tabpanel"
      aria-labelledby="settings-tab-subscriptions"
      className="settings-panel sub-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.subscriptions.title")}</h3>
          <p>{t("settings.subscriptions.subtitle")}</p>
        </div>
        <span
          className={`availability-badge${runtime?.running && !runtime.pausedByPower ? " is-available" : ""}`}
          data-testid="sub-runtime-badge"
        >
          {runtimeBadgeLabel}
        </span>
      </div>

      {runtime ? (
        <div className="sub-runtime-bar" data-testid="sub-runtime-summary">
          <span>
            {t("settings.subscriptions.runtimeCounts", {
              total: runtime.totalSubscriptions,
              enabled: runtime.enabledSubscriptions,
              active: runtime.activeSyncs,
            })}
          </span>
          <span>
            {runtime.nextDueAt
              ? t("settings.subscriptions.runtimeNextDue", {
                  time: formatTime(runtime.nextDueAt),
                })
              : t("settings.subscriptions.runtimeNoDue")}
          </span>
        </div>
      ) : null}

      <div className="sub-toolbar">
        <button
          type="button"
          className="primary-button"
          data-testid="sub-add-btn"
          onClick={openCreateForm}
        >
          {t("settings.subscriptions.addButton")}
        </button>
        <button
          type="button"
          className="ghost-button"
          data-testid="sub-sync-all-btn"
          disabled={syncingAll || subscriptions.length === 0}
          onClick={() => void handleSyncAll()}
        >
          {syncingAll
            ? t("settings.subscriptions.syncingAll")
            : t("settings.subscriptions.syncAllButton")}
        </button>
        <button
          type="button"
          className="ghost-button"
          data-testid="sub-import-opml-btn"
          onClick={() => {
            clearFeedback();
            setOpmlImportOpen((prev) => !prev);
          }}
        >
          {t("settings.subscriptions.importOpmlButton")}
        </button>
        <button
          type="button"
          className="ghost-button"
          data-testid="sub-export-opml-btn"
          onClick={() => void handleExportOpml()}
        >
          {t("settings.subscriptions.exportOpmlButton")}
        </button>
        <button
          type="button"
          className="ghost-button"
          disabled={loading}
          onClick={() => void loadAll()}
        >
          {t("settings.subscriptions.refreshButton")}
        </button>
      </div>

      {error ? (
        <p className="field-error" role="alert" data-testid="sub-error">
          {error}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-saved" role="status" data-testid="sub-notice">
          {notice}
        </p>
      ) : null}

      {opmlImportOpen ? (
        <div className="watch-settings-card sub-subcard" data-testid="sub-opml-import-card">
          <h4>{t("settings.subscriptions.opmlImportTitle")}</h4>
          <textarea
            rows={5}
            data-testid="sub-opml-textarea"
            placeholder={t("settings.subscriptions.opmlTextareaPlaceholder")}
            value={opmlXmlInput}
            onChange={(event) => setOpmlXmlInput(event.target.value)}
          />
          <label className="watch-check-row">
            <input
              type="checkbox"
              checked={opmlAllowPrivate}
              onChange={(event) => setOpmlAllowPrivate(event.target.checked)}
            />
            <span>{t("settings.subscriptions.opmlAllowPrivateLabel")}</span>
          </label>
          <div className="sub-inline-actions">
            <button
              type="button"
              className="primary-button"
              data-testid="sub-opml-import-submit"
              disabled={opmlImporting || !opmlXmlInput.trim()}
              onClick={() => void handleImportOpml()}
            >
              {opmlImporting
                ? t("settings.subscriptions.opmlImporting")
                : t("settings.subscriptions.opmlImportSubmit")}
            </button>
            <button
              type="button"
              className="ghost-button"
              onClick={() => setOpmlImportOpen(false)}
            >
              {t("settings.subscriptions.cancelBtn")}
            </button>
          </div>
        </div>
      ) : null}

      {exportedOpml ? (
        <div className="watch-settings-card sub-subcard" data-testid="sub-opml-export-card">
          <div className="sub-card-head">
            <h4>
              {t("settings.subscriptions.opmlExportTitle", {
                count: exportedOpml.exportedCount,
              })}
            </h4>
            <button
              type="button"
              className="ghost-button"
              onClick={() => setExportedOpml(null)}
            >
              {t("settings.subscriptions.closeBtn")}
            </button>
          </div>
          <textarea
            readOnly
            rows={5}
            data-testid="sub-opml-export-xml"
            value={exportedOpml.opmlXml}
          />
        </div>
      ) : null}

      {formOpen ? (
        <form
          className="watch-settings-card sub-subcard"
          data-testid="sub-form"
          onSubmit={(event) => void handleSubmitForm(event)}
        >
          <h4>
            {form.editingId
              ? t("settings.subscriptions.formEditTitle")
              : t("settings.subscriptions.formCreateTitle")}
          </h4>

          {!form.editingId ? (
            <div className="sub-kind-tabs" role="tablist">
              <button
                type="button"
                role="tab"
                aria-selected={form.kind === "rss_atom" || form.kind === "json_feed"}
                className={
                  form.kind === "rss_atom" || form.kind === "json_feed"
                    ? "primary-button"
                    : "ghost-button"
                }
                data-testid="sub-tab-feed"
                onClick={() => switchSourceTab("feed")}
              >
                {t("settings.subscriptions.tabFeed")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={form.kind === "email_imap"}
                className={
                  form.kind === "email_imap"
                    ? "primary-button"
                    : "ghost-button"
                }
                data-testid="sub-tab-email"
                onClick={() => switchSourceTab("email")}
              >
                {t("settings.subscriptions.tabEmail")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={form.kind === "web_page"}
                className={
                  form.kind === "web_page"
                    ? "primary-button"
                    : "ghost-button"
                }
                data-testid="sub-tab-webpage"
                onClick={() => switchSourceTab("webpage")}
              >
                {t("settings.subscriptions.tabWebpage")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={form.kind === "local_maildir"}
                className={
                  form.kind === "local_maildir"
                    ? "primary-button"
                    : "ghost-button"
                }
                data-testid="sub-tab-maildir"
                onClick={() => switchSourceTab("maildir")}
              >
                {t("settings.subscriptions.tabMaildir")}
              </button>
            </div>
          ) : null}

          {form.kind === "email_imap" ? (
            <>
              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailPresetLabel")}</span>
                  <select
                    data-testid="sub-email-preset"
                    value={form.presetId}
                    onChange={(event) => {
                      const chosen = EMAIL_IMAP_PRESETS.find(
                        (p) => p.id === event.target.value,
                      );
                      setForm((prev) => ({
                        ...prev,
                        presetId: event.target.value,
                        host:
                          chosen && chosen.id !== "custom"
                            ? chosen.host
                            : prev.host,
                        port: chosen ? chosen.port : prev.port,
                        emailSecurity: chosen
                          ? chosen.security
                          : prev.emailSecurity,
                        sendImapId: chosen
                          ? chosen.sendImapId
                          : prev.sendImapId,
                      }));
                    }}
                  >
                    {EMAIL_IMAP_PRESETS.map((preset) => (
                      <option key={preset.id} value={preset.id}>
                        {t(preset.labelKey)}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.nameLabel")}</span>
                  <input
                    type="text"
                    required
                    data-testid="sub-form-name"
                    placeholder={t("settings.subscriptions.namePlaceholder")}
                    value={form.name}
                    onChange={(event) =>
                      setForm((prev) => ({ ...prev, name: event.target.value }))
                    }
                  />
                </label>
              </div>

              <p className="settings-hint sub-guide-box" data-testid="sub-email-guide">
                {t(emailPresetGuideKey(form.presetId))}
              </p>

              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailHostLabel")}</span>
                  <input
                    type="text"
                    required
                    data-testid="sub-email-host"
                    placeholder="imap.example.com"
                    value={form.host}
                    onChange={(event) =>
                      setForm((prev) => ({ ...prev, host: event.target.value }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailPortLabel")}</span>
                  <input
                    type="number"
                    min={1}
                    max={65535}
                    data-testid="sub-email-port"
                    value={form.port}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        port: Math.max(
                          1,
                          Math.min(65535, Number(event.target.value) || 993),
                        ),
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailSecurityLabel")}</span>
                  <select
                    data-testid="sub-email-security"
                    value={form.emailSecurity}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        emailSecurity: event.target
                          .value as SubscriptionImapSecurity,
                      }))
                    }
                  >
                    <option value="tls">
                      {t("settings.subscriptions.emailSecurityTls")}
                    </option>
                    <option value="start_tls">
                      {t("settings.subscriptions.emailSecurityStartTls")}
                    </option>
                    <option value="plaintext_local_only">
                      {t("settings.subscriptions.emailSecurityPlaintextLocal")}
                    </option>
                  </select>
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailAttachmentPolicyLabel")}</span>
                  <select
                    data-testid="sub-email-attachment-policy"
                    value={form.attachmentPolicy}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        attachmentPolicy: event.target
                          .value as SubscriptionEmailAttachmentPolicy,
                      }))
                    }
                  >
                    <option value="ignore">
                      {t("settings.subscriptions.emailAttachmentIgnore")}
                    </option>
                    <option value="save_documents">
                      {t("settings.subscriptions.emailAttachmentSaveDocuments")}
                    </option>
                  </select>
                </label>
              </div>

              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailUsernameLabel")}</span>
                  <input
                    type="text"
                    required={!form.editingId}
                    data-testid="sub-email-username"
                    placeholder="user@example.com"
                    value={form.username}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        username: event.target.value,
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailPasswordLabel")}</span>
                  <input
                    type="password"
                    required={!form.editingId}
                    data-testid="sub-email-password"
                    value={form.password}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        password: event.target.value,
                      }))
                    }
                  />
                </label>
              </div>

              {discoveredMailboxes.length > 0 ? (
                <div className="sub-discovered-list" data-testid="sub-email-mailbox-list">
                  <span className="filter-group-label">
                    {t("settings.subscriptions.emailMailboxesHeading")}
                  </span>
                  <div className="sub-mailbox-grid">
                    {discoveredMailboxes.map((mb) => {
                      const selected = splitCommaList(form.mailboxesText).includes(
                        mb,
                      );
                      return (
                        <label key={mb} className="watch-check-row">
                          <input
                            type="checkbox"
                            data-testid={`sub-email-mailbox-${mb}`}
                            checked={selected}
                            onChange={(event) =>
                              toggleMailbox(mb, event.target.checked)
                            }
                          />
                          <span>{mb}</span>
                        </label>
                      );
                    })}
                  </div>
                </div>
              ) : null}

              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailMailboxesInputLabel")}</span>
                  <input
                    type="text"
                    data-testid="sub-email-mailboxes"
                    value={form.mailboxesText}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        mailboxesText: event.target.value,
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailLookbackLabel")}</span>
                  <input
                    type="number"
                    min={1}
                    max={365}
                    data-testid="sub-email-lookback"
                    value={form.lookbackDays}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        lookbackDays: Math.max(
                          1,
                          Math.min(365, Number(event.target.value) || 7),
                        ),
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailInitialMaxLabel")}</span>
                  <input
                    type="number"
                    min={1}
                    max={200}
                    data-testid="sub-email-initial-max"
                    value={form.initialMaxItems}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        initialMaxItems: Math.max(
                          1,
                          Math.min(200, Number(event.target.value) || 30),
                        ),
                      }))
                    }
                  />
                </label>
              </div>
            </>
          ) : form.kind === "local_maildir" ? (
            <>
              <p className="settings-hint sub-guide-box">
                {t("settings.subscriptions.maildirReadOnlyHint")}
              </p>

              <label className="settings-field">
                <span>{t("settings.subscriptions.maildirPathLabel")}</span>
                <div className="web-tools-key-row">
                  <input
                    type="text"
                    required
                    data-testid="sub-maildir-path"
                    placeholder={t("settings.subscriptions.maildirPathPlaceholder")}
                    value={form.maildirPath}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        maildirPath: event.target.value,
                      }))
                    }
                  />
                  <button
                    type="button"
                    className="ghost-button"
                    data-testid="sub-maildir-browse"
                    onClick={() => void handleBrowseMaildir()}
                  >
                    {t("settings.subscriptions.maildirBrowseBtn")}
                  </button>
                </div>
              </label>

              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.nameLabel")}</span>
                  <input
                    type="text"
                    required
                    data-testid="sub-form-name"
                    placeholder={t("settings.subscriptions.namePlaceholder")}
                    value={form.name}
                    onChange={(event) =>
                      setForm((prev) => ({ ...prev, name: event.target.value }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailAttachmentPolicyLabel")}</span>
                  <select
                    data-testid="sub-email-attachment-policy"
                    value={form.attachmentPolicy}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        attachmentPolicy: event.target
                          .value as SubscriptionEmailAttachmentPolicy,
                      }))
                    }
                  >
                    <option value="ignore">
                      {t("settings.subscriptions.emailAttachmentIgnore")}
                    </option>
                    <option value="save_documents">
                      {t("settings.subscriptions.emailAttachmentSaveDocuments")}
                    </option>
                  </select>
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.maildirLookbackLabel")}</span>
                  <input
                    type="number"
                    min={0}
                    max={3650}
                    data-testid="sub-maildir-lookback"
                    value={form.maildirLookbackDays}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        maildirLookbackDays: Math.max(
                          0,
                          Math.min(3650, Number(event.target.value) || 0),
                        ),
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.emailInitialMaxLabel")}</span>
                  <input
                    type="number"
                    min={1}
                    max={200}
                    data-testid="sub-email-initial-max"
                    value={form.initialMaxItems}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        initialMaxItems: Math.max(
                          1,
                          Math.min(200, Number(event.target.value) || 30),
                        ),
                      }))
                    }
                  />
                </label>
              </div>

              <label className="watch-check-row">
                <input
                  type="checkbox"
                  data-testid="sub-maildir-subfolders"
                  checked={form.maildirIncludeSubfolders}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      maildirIncludeSubfolders: event.target.checked,
                    }))
                  }
                />
                <span>
                  {t("settings.subscriptions.maildirIncludeSubfoldersLabel")}
                </span>
              </label>
            </>
          ) : form.kind === "web_page" ? (
            <>
              <label className="settings-field">
                <span>{t("settings.subscriptions.webpageUrlLabel")}</span>
                <input
                  type="url"
                  required
                  data-testid="sub-webpage-url"
                  placeholder={t("settings.subscriptions.webpageUrlPlaceholder")}
                  value={form.url}
                  onChange={(event) =>
                    setForm((prev) => ({ ...prev, url: event.target.value }))
                  }
                />
              </label>

              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.nameLabel")}</span>
                  <input
                    type="text"
                    required
                    data-testid="sub-form-name"
                    placeholder={t("settings.subscriptions.namePlaceholder")}
                    value={form.name}
                    onChange={(event) =>
                      setForm((prev) => ({ ...prev, name: event.target.value }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.webpageSelectorLabel")}</span>
                  <input
                    type="text"
                    data-testid="sub-webpage-selector"
                    placeholder={t(
                      "settings.subscriptions.webpageSelectorPlaceholder",
                    )}
                    value={form.cssSelector}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        cssSelector: event.target.value,
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>
                    {t("settings.subscriptions.webpageExcludeSelectorsLabel")}
                  </span>
                  <input
                    type="text"
                    data-testid="sub-webpage-excludes"
                    placeholder={t(
                      "settings.subscriptions.webpageExcludeSelectorsPlaceholder",
                    )}
                    value={form.excludeSelectorsText}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        excludeSelectorsText: event.target.value,
                      }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.webpageChangeModeLabel")}</span>
                  <select
                    data-testid="sub-webpage-change-mode"
                    value={form.changeMode}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        changeMode: event.target
                          .value as SubscriptionWebPageChangeMode,
                      }))
                    }
                  >
                    <option value="update_in_place">
                      {t("settings.subscriptions.webpageChangeInPlace")}
                    </option>
                    <option value="snapshot_per_change">
                      {t("settings.subscriptions.webpageChangeSnapshot")}
                    </option>
                  </select>
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.webpageMinChangeLabel")}</span>
                  <input
                    type="number"
                    min={0}
                    max={10000}
                    data-testid="sub-webpage-min-change"
                    value={form.minChangeChars}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        minChangeChars: Math.max(
                          0,
                          Math.min(10000, Number(event.target.value) || 0),
                        ),
                      }))
                    }
                  />
                </label>
              </div>

              <label className="watch-check-row">
                <input
                  type="checkbox"
                  data-testid="sub-webpage-include-diff"
                  checked={form.includeDiff}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      includeDiff: event.target.checked,
                    }))
                  }
                />
                <span>{t("settings.subscriptions.webpageIncludeDiffLabel")}</span>
              </label>
            </>
          ) : (
            <>
              <label className="settings-field">
                <span>{t("settings.subscriptions.urlLabel")}</span>
                <div className="web-tools-key-row">
                  <input
                    type="url"
                    required
                    data-testid="sub-form-url"
                    placeholder={t("settings.subscriptions.urlPlaceholder")}
                    value={form.url}
                    onChange={(event) =>
                      setForm((prev) => ({ ...prev, url: event.target.value }))
                    }
                  />
                  <button
                    type="button"
                    className="ghost-button"
                    data-testid="sub-discover-btn"
                    disabled={discovering || !form.url.trim()}
                    onClick={() => void handleDiscover()}
                  >
                    {discovering
                      ? t("settings.subscriptions.discovering")
                      : t("settings.subscriptions.discoverBtn")}
                  </button>
                </div>
              </label>

              {discovered.length > 0 ? (
                <div className="sub-discovered-list" data-testid="sub-discovered-list">
                  <span className="filter-group-label">
                    {t("settings.subscriptions.discoveredHeading")}
                  </span>
                  {discovered.map((candidate) => (
                    <button
                      key={candidate.feedUrl}
                      type="button"
                      className="ghost-button sub-discovered-item"
                      data-testid="sub-discovered-item"
                      onClick={() =>
                        setForm((prev) => ({
                          ...prev,
                          url: candidate.feedUrl,
                          kind: candidate.kind,
                          name: prev.name.trim() ? prev.name : candidate.title,
                        }))
                      }
                    >
                      <strong>{candidate.title}</strong>
                      <span>{candidate.feedUrl}</span>
                    </button>
                  ))}
                </div>
              ) : null}

              <div className="watch-fields-grid">
                <label className="settings-field">
                  <span>{t("settings.subscriptions.nameLabel")}</span>
                  <input
                    type="text"
                    required
                    data-testid="sub-form-name"
                    placeholder={t("settings.subscriptions.namePlaceholder")}
                    value={form.name}
                    onChange={(event) =>
                      setForm((prev) => ({ ...prev, name: event.target.value }))
                    }
                  />
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.kindLabel")}</span>
                  <select
                    data-testid="sub-form-kind"
                    disabled={form.editingId !== null}
                    value={form.kind}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        kind: event.target.value as SubscriptionKind,
                      }))
                    }
                  >
                    <option value="rss_atom">
                      {t("settings.subscriptions.kind.rss_atom")}
                    </option>
                    <option value="json_feed">
                      {t("settings.subscriptions.kind.json_feed")}
                    </option>
                  </select>
                </label>

                <label className="settings-field">
                  <span>{t("settings.subscriptions.contentModeLabel")}</span>
                  <select
                    data-testid="sub-form-content-mode"
                    value={form.contentMode}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        contentMode: event.target.value as SubscriptionFeedContentMode,
                      }))
                    }
                  >
                    <option value="feed_content">
                      {t("settings.subscriptions.contentModeFeed")}
                    </option>
                    <option value="full_article">
                      {t("settings.subscriptions.contentModeFull")}
                    </option>
                  </select>
                </label>
              </div>
            </>
          )}

          <div className="watch-fields-grid">

            <label className="settings-field">
              <span>{t("settings.subscriptions.autoPipelineLabel")}</span>
              <select
                data-testid="sub-form-auto-pipeline"
                value={form.autoPipelineMode}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    autoPipelineMode: event.target
                      .value as SubscriptionAutoPipelineMode,
                  }))
                }
              >
                <option value="follow_global">
                  {t("settings.subscriptions.autoPipelineFollow")}
                </option>
                <option value="local_only">
                  {t("settings.subscriptions.autoPipelineLocal")}
                </option>
                <option value="always">
                  {t("settings.subscriptions.autoPipelineAlways")}
                </option>
              </select>
            </label>

            <label className="settings-field">
              <span>{t("settings.subscriptions.pollIntervalLabel")}</span>
              <input
                type="number"
                min={300}
                max={86400}
                data-testid="sub-form-poll"
                value={form.pollIntervalSec}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    pollIntervalSec: Math.max(
                      300,
                      Number(event.target.value) || 300,
                    ),
                  }))
                }
              />
            </label>

            <label className="settings-field">
              <span>{t("settings.subscriptions.maxItemsLabel")}</span>
              <input
                type="number"
                min={1}
                max={200}
                data-testid="sub-form-max-items"
                value={form.maxItemsPerSync}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    maxItemsPerSync: Math.max(
                      1,
                      Math.min(200, Number(event.target.value) || 1),
                    ),
                  }))
                }
              />
            </label>

            <label className="settings-field">
              <span>{t("settings.subscriptions.securityLabel")}</span>
              <select
                data-testid="sub-form-security"
                value={form.securityLevel}
                onChange={(event) => {
                  const nextSec = event.target.value as SecurityLevel;
                  setForm((prev) => ({
                    ...prev,
                    securityLevel: nextSec,
                    cloudPolicy:
                      nextSec === "private" ? "local_only" : prev.cloudPolicy,
                  }));
                }}
              >
                <option value="normal">
                  {t("settings.subscriptions.securityNormal")}
                </option>
                <option value="private">
                  {t("settings.subscriptions.securityPrivate")}
                </option>
              </select>
            </label>

            <label className="settings-field">
              <span>{t("settings.subscriptions.cloudLabel")}</span>
              <select
                data-testid="sub-form-cloud"
                disabled={form.securityLevel === "private"}
                value={
                  form.securityLevel === "private"
                    ? "local_only"
                    : form.cloudPolicy
                }
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    cloudPolicy: event.target.value as CloudPolicy,
                  }))
                }
              >
                <option value="cloud_allowed">
                  {t("settings.subscriptions.cloudAllowed")}
                </option>
                <option value="local_only">
                  {t("settings.subscriptions.cloudLocalOnly")}
                </option>
              </select>
            </label>
          </div>

          {form.securityLevel === "private" ? (
            <p className="settings-hint" data-testid="sub-private-lock-hint">
              {t("settings.subscriptions.privateLocalHint")}
            </p>
          ) : null}

          {form.kind !== "local_maildir" ? (
            <label className="watch-check-row">
              <input
                type="checkbox"
                data-testid="sub-form-allow-private"
                checked={form.allowPrivateNetwork}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    allowPrivateNetwork: event.target.checked,
                  }))
                }
              />
              <span>{t("settings.subscriptions.allowPrivateLabel")}</span>
            </label>
          ) : null}

          {form.kind === "email_imap" || form.kind === "local_maildir" ? (
            <>
              {form.kind === "email_imap" ? (
                <label className="watch-check-row">
                  <input
                    type="checkbox"
                    data-testid="sub-email-send-id"
                    checked={form.sendImapId}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        sendImapId: event.target.checked,
                      }))
                    }
                  />
                  <span>{t("settings.subscriptions.emailSendIdLabel")}</span>
                </label>
              ) : null}
              <label className="watch-check-row">
                <input
                  type="checkbox"
                  data-testid="sub-email-skip-auto"
                  checked={form.skipAutoSubmitted}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      skipAutoSubmitted: event.target.checked,
                    }))
                  }
                />
                <span>
                  {t("settings.subscriptions.emailSkipAutoSubmittedLabel")}
                </span>
              </label>
              <label className="watch-check-row">
                <input
                  type="checkbox"
                  data-testid="sub-email-require-list-unsub"
                  checked={form.requireListUnsubscribe}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      requireListUnsubscribe: event.target.checked,
                    }))
                  }
                />
                <span>
                  {t("settings.subscriptions.emailRequireListUnsubscribeLabel")}
                </span>
              </label>
              {form.attachmentPolicy === "save_documents" ? (
                <label className="watch-check-row">
                  <input
                    type="checkbox"
                    data-testid="sub-email-save-inline"
                    checked={form.saveInlineImages}
                    onChange={(event) =>
                      setForm((prev) => ({
                        ...prev,
                        saveInlineImages: event.target.checked,
                      }))
                    }
                  />
                  <span>
                    {t("settings.subscriptions.emailSaveInlineImagesLabel")}
                  </span>
                </label>
              ) : null}
            </>
          ) : form.kind === "rss_atom" || form.kind === "json_feed" ? (
            <label className="watch-check-row">
              <input
                type="checkbox"
                data-testid="sub-form-follow-updates"
                checked={form.followItemUpdates}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    followItemUpdates: event.target.checked,
                  }))
                }
              />
              <span>{t("settings.subscriptions.followUpdatesLabel")}</span>
            </label>
          ) : null}

          {form.kind === "email_imap" || form.kind === "local_maildir" ? (
            <div className="watch-fields-grid">
              <label className="settings-field">
                <span>
                  {t("settings.subscriptions.emailAllowedSendersLabel")}
                </span>
                <input
                  type="text"
                  data-testid="sub-email-allowed-senders"
                  value={form.allowedSendersText}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      allowedSendersText: event.target.value,
                    }))
                  }
                />
              </label>
              <label className="settings-field">
                <span>
                  {t("settings.subscriptions.emailBlockedSendersLabel")}
                </span>
                <input
                  type="text"
                  data-testid="sub-email-blocked-senders"
                  value={form.blockedSendersText}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      blockedSendersText: event.target.value,
                    }))
                  }
                />
              </label>
            </div>
          ) : null}

          <div className="watch-fields-grid">
            <label className="settings-field">
              <span>{t("settings.subscriptions.categoryLabel")}</span>
              <input
                type="text"
                value={form.defaultCategory}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    defaultCategory: event.target.value,
                  }))
                }
              />
            </label>
            <label className="settings-field">
              <span>{t("settings.subscriptions.tagsLabel")}</span>
              <input
                type="text"
                value={form.defaultTagsText}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    defaultTagsText: event.target.value,
                  }))
                }
              />
            </label>
            <label className="settings-field">
              <span>{t("settings.subscriptions.includeKeywordsLabel")}</span>
              <input
                type="text"
                value={form.includeKeywordsText}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    includeKeywordsText: event.target.value,
                  }))
                }
              />
            </label>
            <label className="settings-field">
              <span>{t("settings.subscriptions.excludeKeywordsLabel")}</span>
              <input
                type="text"
                value={form.excludeKeywordsText}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    excludeKeywordsText: event.target.value,
                  }))
                }
              />
            </label>
          </div>

          {form.kind !== "email_imap" && form.kind !== "local_maildir" ? (
            <div className="watch-fields-grid">
              <label className="settings-field">
                <span>{t("settings.subscriptions.authKindLabel")}</span>
                <select
                  value={form.authKind}
                  onChange={(event) =>
                    setForm((prev) => ({
                      ...prev,
                      authKind: event.target.value as AuthDraftKind,
                    }))
                  }
                >
                  <option value="none">
                    {t("settings.subscriptions.authNone")}
                  </option>
                  <option value="http_bearer">
                    {t("settings.subscriptions.authBearer")}
                  </option>
                  <option value="http_basic">
                    {t("settings.subscriptions.authBasic")}
                  </option>
                </select>
              </label>

              {form.authKind === "http_bearer" ? (
                <>
                  <label className="settings-field">
                    <span>{t("settings.subscriptions.authHeaderNameLabel")}</span>
                    <input
                      type="text"
                      placeholder="Authorization"
                      value={form.headerName}
                      onChange={(event) =>
                        setForm((prev) => ({
                          ...prev,
                          headerName: event.target.value,
                        }))
                      }
                    />
                  </label>
                  <label className="settings-field">
                    <span>{t("settings.subscriptions.authTokenLabel")}</span>
                    <input
                      type="password"
                      value={form.token}
                      onChange={(event) =>
                        setForm((prev) => ({ ...prev, token: event.target.value }))
                      }
                    />
                  </label>
                </>
              ) : null}

              {form.authKind === "http_basic" ? (
                <>
                  <label className="settings-field">
                    <span>{t("settings.subscriptions.authUsernameLabel")}</span>
                    <input
                      type="text"
                      value={form.username}
                      onChange={(event) =>
                        setForm((prev) => ({
                          ...prev,
                          username: event.target.value,
                        }))
                      }
                    />
                  </label>
                  <label className="settings-field">
                    <span>{t("settings.subscriptions.authPasswordLabel")}</span>
                    <input
                      type="password"
                      value={form.password}
                      onChange={(event) =>
                        setForm((prev) => ({
                          ...prev,
                          password: event.target.value,
                        }))
                      }
                    />
                  </label>
                </>
              ) : null}
            </div>
          ) : null}

          {form.editingId && form.kind !== "local_maildir" ? (
            <label className="watch-check-row">
              <input
                type="checkbox"
                checked={form.clearCredential}
                onChange={(event) =>
                  setForm((prev) => ({
                    ...prev,
                    clearCredential: event.target.checked,
                  }))
                }
              />
              <span>{t("settings.subscriptions.authClearSavedLabel")}</span>
            </label>
          ) : null}

          {testResult ? (
            <div className="web-tools-test-result" data-testid="sub-test-result">
              {testResult.resolvedKind === "email_imap"
                ? t("settings.subscriptions.emailTestSuccess", {
                    title: testResult.resolvedTitle ?? form.host,
                    mailboxes: testResult.mailboxes.length,
                    count: testResult.sampleCount,
                    ms: testResult.latencyMs,
                  })
                : testResult.resolvedKind === "local_maildir"
                  ? t("settings.subscriptions.maildirTestSuccess", {
                      title: testResult.resolvedTitle ?? form.maildirPath,
                      mailboxes: testResult.mailboxes.length,
                      count: testResult.sampleCount,
                      ms: testResult.latencyMs,
                    })
                  : testResult.resolvedKind === "web_page"
                    ? t("settings.subscriptions.webpageTestSuccess", {
                        title: testResult.resolvedTitle ?? form.url,
                        count: testResult.sampleCount,
                        ms: testResult.latencyMs,
                      })
                    : t("settings.subscriptions.testSuccess", {
                        title: testResult.resolvedTitle ?? form.url,
                        count: testResult.sampleCount,
                        ms: testResult.latencyMs,
                      })}
            </div>
          ) : null}

          <div className="sub-inline-actions">
            <button
              type="button"
              className="ghost-button"
              data-testid="sub-test-conn-btn"
              disabled={
                testing ||
                (form.kind === "email_imap"
                  ? !form.host.trim()
                  : form.kind === "local_maildir"
                    ? !form.maildirPath.trim()
                    : !form.url.trim())
              }
              onClick={() => void handleTestConnection()}
            >
              {testing
                ? t("settings.subscriptions.testing")
                : t("settings.subscriptions.testBtn")}
            </button>
            <button
              type="submit"
              className="primary-button"
              data-testid="sub-form-save"
              disabled={busy}
            >
              {t("settings.subscriptions.saveSubBtn")}
            </button>
            <button
              type="button"
              className="ghost-button"
              onClick={() => setFormOpen(false)}
            >
              {t("settings.subscriptions.cancelBtn")}
            </button>
          </div>
        </form>
      ) : null}

      <div className="sub-list-section" data-testid="sub-list">
        <h4>
          {t("settings.subscriptions.listHeading", {
            count: subscriptions.length,
          })}
        </h4>

        {subscriptions.length === 0 ? (
          <p className="settings-hint">{t("settings.subscriptions.emptyList")}</p>
        ) : (
          <div className="sub-list">
            {subscriptions.map((sub) => {
              const runs = runsById[sub.id] ?? [];
              const showRuns = runsOpenId === sub.id;
              const isDeleting = deleteTarget?.id === sub.id;
              const privacyBadge =
                sub.securityLevel === "private"
                  ? t("settings.subscriptions.privateLocalBadge")
                  : sub.cloudPolicy === "cloud_allowed"
                    ? t("settings.subscriptions.normalCloudBadge")
                    : t("settings.subscriptions.normalLocalBadge");

              return (
                <article
                  key={sub.id}
                  className="watch-settings-card sub-item-card"
                  data-testid={`sub-row-${sub.id}`}
                >
                  <div className="sub-item-head">
                    <div className="sub-item-title">
                      <strong>{sub.name}</strong>
                      <span className="sub-pill">{t(kindKey(sub.kind))}</span>
                      <span
                        className={`sub-pill sub-status-${sub.status}`}
                        data-testid={`sub-status-${sub.id}`}
                      >
                        {t(statusKey(sub.status))}
                      </span>
                      <span className="sub-pill">{privacyBadge}</span>
                      {sub.credentialConfigured ? (
                        <span className="sub-pill">
                          {t("settings.subscriptions.credentialSavedBadge")}
                        </span>
                      ) : null}
                    </div>
                  </div>

                  <p className="sub-item-url">
                    {sub.kind === "email_imap" && sub.emailConfig
                      ? t("settings.subscriptions.emailCardEndpoint", {
                          host: sub.emailConfig.host,
                          port: sub.emailConfig.port,
                          mailboxes: sub.emailConfig.mailboxes.join(", "),
                        })
                      : sub.kind === "local_maildir" && sub.localMaildirConfig
                        ? t("settings.subscriptions.maildirCardEndpoint", {
                            path: sub.localMaildirConfig.rootPath,
                          })
                        : sub.kind === "web_page" && sub.webPageConfig
                          ? sub.webPageConfig.cssSelector
                            ? `${sub.webPageConfig.url} · ${t("settings.subscriptions.webpageCardSelector", { selector: sub.webPageConfig.cssSelector })}`
                            : sub.webPageConfig.url
                          : (sub.config?.url ?? "")}
                  </p>

                  <div className="sub-item-meta">
                    <span>
                      {t("settings.subscriptions.ingestedCount", {
                        count: sub.ingestedCount,
                      })}
                    </span>
                    <span>
                      {t("settings.subscriptions.pollEveryMinutes", {
                        minutes: Math.round(sub.pollIntervalSec / 60),
                      })}
                    </span>
                    <span>
                      {sub.lastSyncedAt
                        ? t("settings.subscriptions.lastSyncedAt", {
                            time: formatTime(sub.lastSyncedAt),
                          })
                        : t("settings.subscriptions.neverSynced")}
                    </span>
                  </div>

                  {sub.lastErrorMessage ? (
                    <p className="field-error">{sub.lastErrorMessage}</p>
                  ) : null}

                  <div className="sub-inline-actions">
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`sub-sync-${sub.id}`}
                      disabled={syncingId === sub.id}
                      onClick={() => void handleSyncNow(sub)}
                    >
                      {syncingId === sub.id
                        ? t("settings.subscriptions.action.syncing")
                        : t("settings.subscriptions.action.syncNow")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`sub-toggle-${sub.id}`}
                      disabled={busy}
                      onClick={() => void handleToggleEnabled(sub)}
                    >
                      {sub.enabled
                        ? t("settings.subscriptions.action.pause")
                        : t("settings.subscriptions.action.resume")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`sub-edit-${sub.id}`}
                      onClick={() => openEditForm(sub)}
                    >
                      {t("settings.subscriptions.action.edit")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`sub-runs-${sub.id}`}
                      onClick={() => void handleToggleRuns(sub)}
                    >
                      {showRuns
                        ? t("settings.subscriptions.action.hideRuns")
                        : t("settings.subscriptions.action.runs")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button sub-danger-btn"
                      data-testid={`sub-delete-${sub.id}`}
                      onClick={() => {
                        setDeleteTarget(sub);
                        setDeleteItemsToo(false);
                      }}
                    >
                      {t("settings.subscriptions.action.delete")}
                    </button>
                  </div>

                  {isDeleting ? (
                    <div
                      className="sub-delete-confirm"
                      data-testid={`sub-delete-confirm-${sub.id}`}
                    >
                      <p>
                        {t("settings.subscriptions.deleteConfirmPrompt", {
                          name: sub.name,
                        })}
                      </p>
                      <label className="watch-check-row">
                        <input
                          type="checkbox"
                          data-testid={`sub-delete-items-checkbox-${sub.id}`}
                          checked={deleteItemsToo}
                          onChange={(event) =>
                            setDeleteItemsToo(event.target.checked)
                          }
                        />
                        <span>
                          {t("settings.subscriptions.deleteItemsCheckbox")}
                        </span>
                      </label>
                      <div className="sub-inline-actions">
                        <button
                          type="button"
                          className="primary-button"
                          data-testid={`sub-delete-confirm-btn-${sub.id}`}
                          disabled={busy}
                          onClick={() => void handleConfirmDelete()}
                        >
                          {t("settings.subscriptions.deleteConfirmBtn")}
                        </button>
                        <button
                          type="button"
                          className="ghost-button"
                          onClick={() => setDeleteTarget(null)}
                        >
                          {t("settings.subscriptions.cancelBtn")}
                        </button>
                      </div>
                    </div>
                  ) : null}

                  {showRuns ? (
                    <div className="sub-runs-box" data-testid={`sub-runs-list-${sub.id}`}>
                      <strong>{t("settings.subscriptions.runsHeading")}</strong>
                      {runs.length === 0 ? (
                        <p className="settings-hint">
                          {t("settings.subscriptions.runsEmpty")}
                        </p>
                      ) : (
                        <ul>
                          {runs.map((run) => (
                            <li key={run.id}>
                              <span>{t(runStatusKey(run.status))}</span>
                              <span>{formatTime(run.startedAt)}</span>
                              <span>
                                {t("settings.subscriptions.runStats", {
                                  fetched: run.fetchedCount,
                                  ingested: run.ingestedCount,
                                  deduped: run.dedupedCount,
                                  filtered: run.filteredCount,
                                })}
                              </span>
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  ) : null}
                </article>
              );
            })}
          </div>
        )}
      </div>

      <div className="sub-digest-section" data-testid="digest-section">
        <div className="sub-digest-section-head">
          <div>
            <h4>
              {t("settings.subscriptions.digests.heading", {
                count: digests.length,
              })}
            </h4>
            <p className="settings-hint">
              {t("settings.subscriptions.digests.subheading")}
            </p>
          </div>
          <button
            type="button"
            className="primary-button"
            data-testid="digest-new-btn"
            disabled={busy}
            onClick={openCreateDigestForm}
          >
            {t("settings.subscriptions.digests.newBtn")}
          </button>
        </div>

        {digestFormOpen ? (
          <form
            className="watch-settings-card sub-form-card"
            data-testid="digest-form"
            onSubmit={(event) => void handleSubmitDigestForm(event)}
          >
            <h4>
              {digestForm.editingId
                ? t("settings.subscriptions.digests.formEditHeading")
                : t("settings.subscriptions.digests.formCreateHeading")}
            </h4>

            <div className="watch-fields-grid">
              <label className="settings-field">
                <span>{t("settings.subscriptions.digests.nameLabel")}</span>
                <input
                  type="text"
                  data-testid="digest-name-input"
                  value={digestForm.name}
                  placeholder={t(
                    "settings.subscriptions.digests.namePlaceholder",
                  )}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      name: event.target.value,
                    }))
                  }
                />
              </label>

              <label className="settings-field">
                <span>{t("settings.subscriptions.digests.scopeKindLabel")}</span>
                <select
                  data-testid="digest-scope-select"
                  value={digestForm.scopeKind}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      scopeKind: event.target.value as SubscriptionDigestScopeKind,
                    }))
                  }
                >
                  <option value="all">
                    {t("settings.subscriptions.digests.scopeKind.all")}
                  </option>
                  <option value="subscriptions">
                    {t("settings.subscriptions.digests.scopeKind.subscriptions")}
                  </option>
                  <option value="category">
                    {t("settings.subscriptions.digests.scopeKind.category")}
                  </option>
                  <option value="tag">
                    {t("settings.subscriptions.digests.scopeKind.tag")}
                  </option>
                </select>
              </label>
            </div>

            {digestForm.scopeKind === "subscriptions" ? (
              <div className="settings-field">
                <span>
                  {t("settings.subscriptions.digests.scopeSubsHeading")}
                </span>
                {subscriptions.length === 0 ? (
                  <p className="settings-hint">
                    {t("settings.subscriptions.digests.scopeSubsEmpty")}
                  </p>
                ) : (
                  <div className="sub-digest-scope-grid">
                    {subscriptions.map((sub) => (
                      <label key={sub.id} className="watch-check-row">
                        <input
                          type="checkbox"
                          data-testid={`digest-scope-sub-${sub.id}`}
                          checked={digestForm.scopeSubscriptionIds.includes(
                            sub.id,
                          )}
                          onChange={() => toggleDigestScopeSub(sub.id)}
                        />
                        <span>{sub.name}</span>
                      </label>
                    ))}
                  </div>
                )}
              </div>
            ) : null}

            {digestForm.scopeKind === "category" ||
            digestForm.scopeKind === "tag" ? (
              <label className="settings-field">
                <span>
                  {digestForm.scopeKind === "category"
                    ? t("settings.subscriptions.digests.scopeCategoryLabel")
                    : t("settings.subscriptions.digests.scopeTagLabel")}
                </span>
                <input
                  type="text"
                  data-testid="digest-scope-value-input"
                  value={digestForm.scopeValue}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      scopeValue: event.target.value,
                    }))
                  }
                />
              </label>
            ) : null}

            <div className="sub-digest-time-row">
              <label className="settings-field">
                <span>{t("settings.subscriptions.digests.cadenceLabel")}</span>
                <select
                  data-testid="digest-cadence-select"
                  value={digestForm.cadence}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      cadence: event.target.value as SubscriptionDigestCadence,
                    }))
                  }
                >
                  <option value="daily">
                    {t("settings.subscriptions.digests.cadence.daily")}
                  </option>
                  <option value="weekly">
                    {t("settings.subscriptions.digests.cadence.weekly")}
                  </option>
                </select>
              </label>

              {digestForm.cadence === "weekly" ? (
                <label className="settings-field">
                  <span>{t("settings.subscriptions.digests.weekdayLabel")}</span>
                  <select
                    data-testid="digest-weekday-select"
                    value={digestForm.scheduleWeekday}
                    onChange={(event) =>
                      setDigestForm((prev) => ({
                        ...prev,
                        scheduleWeekday: Number(event.target.value) || 1,
                      }))
                    }
                  >
                    {[1, 2, 3, 4, 5, 6, 7].map((wd) => (
                      <option key={wd} value={wd}>
                        {t(digestWeekdayKey(wd))}
                      </option>
                    ))}
                  </select>
                </label>
              ) : null}

              <label className="settings-field">
                <span>{t("settings.subscriptions.digests.hourLabel")}</span>
                <input
                  type="number"
                  min={0}
                  max={23}
                  data-testid="digest-hour-input"
                  value={digestForm.scheduleHour}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      scheduleHour: Math.max(
                        0,
                        Math.min(23, Number(event.target.value) || 0),
                      ),
                    }))
                  }
                />
              </label>

              <label className="settings-field">
                <span>{t("settings.subscriptions.digests.minuteLabel")}</span>
                <input
                  type="number"
                  min={0}
                  max={59}
                  data-testid="digest-minute-input"
                  value={digestForm.scheduleMinute}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      scheduleMinute: Math.max(
                        0,
                        Math.min(59, Number(event.target.value) || 0),
                      ),
                    }))
                  }
                />
              </label>

              <label className="settings-field">
                <span>{t("settings.subscriptions.digests.maxItemsLabel")}</span>
                <input
                  type="number"
                  min={1}
                  max={100}
                  data-testid="digest-max-items-input"
                  value={digestForm.maxSourceItems}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      maxSourceItems: Math.max(
                        1,
                        Math.min(100, Number(event.target.value) || 30),
                      ),
                    }))
                  }
                />
              </label>
            </div>

            <div className="watch-fields-grid">
              <label className="settings-field">
                <span>{t("settings.subscriptions.securityLabel")}</span>
                <select
                  data-testid="digest-security-select"
                  value={digestForm.securityLevel}
                  onChange={(event) => {
                    const sec = event.target.value as SecurityLevel;
                    setDigestForm((prev) => ({
                      ...prev,
                      securityLevel: sec,
                      cloudPolicy:
                        sec === "private" ? "local_only" : prev.cloudPolicy,
                    }));
                  }}
                >
                  <option value="normal">
                    {t("settings.subscriptions.securityNormal")}
                  </option>
                  <option value="private">
                    {t("settings.subscriptions.securityPrivate")}
                  </option>
                </select>
              </label>

              <label className="settings-field">
                <span>{t("settings.subscriptions.cloudLabel")}</span>
                <select
                  data-testid="digest-cloud-select"
                  value={
                    digestForm.securityLevel === "private"
                      ? "local_only"
                      : digestForm.cloudPolicy
                  }
                  disabled={digestForm.securityLevel === "private"}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      cloudPolicy: event.target.value as CloudPolicy,
                    }))
                  }
                >
                  <option value="cloud_allowed">
                    {t("settings.subscriptions.cloudAllowed")}
                  </option>
                  <option value="local_only">
                    {t("settings.subscriptions.cloudLocalOnly")}
                  </option>
                </select>
              </label>

              <label className="settings-field">
                <span>
                  {t("settings.subscriptions.digests.outputCategoryLabel")}
                </span>
                <input
                  type="text"
                  data-testid="digest-category-input"
                  value={digestForm.outputCategory}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      outputCategory: event.target.value,
                    }))
                  }
                />
              </label>

              <label className="settings-field">
                <span>
                  {t("settings.subscriptions.digests.outputTagsLabel")}
                </span>
                <input
                  type="text"
                  data-testid="digest-tags-input"
                  value={digestForm.outputTagsText}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      outputTagsText: event.target.value,
                    }))
                  }
                />
              </label>
            </div>

            <label className="settings-field">
              <span>{t("settings.subscriptions.digests.promptLabel")}</span>
              <textarea
                className="sub-digest-prompt"
                data-testid="digest-prompt-input"
                maxLength={500}
                value={digestForm.customPrompt}
                placeholder={t("settings.subscriptions.digests.promptPlaceholder")}
                onChange={(event) =>
                  setDigestForm((prev) => ({
                    ...prev,
                    customPrompt: event.target.value,
                  }))
                }
              />
            </label>

            <label className="watch-check-row">
              <input
                type="checkbox"
                data-testid="digest-skip-empty-checkbox"
                checked={digestForm.skipWhenEmpty}
                onChange={(event) =>
                  setDigestForm((prev) => ({
                    ...prev,
                    skipWhenEmpty: event.target.checked,
                  }))
                }
              />
              <span>{t("settings.subscriptions.digests.skipEmptyLabel")}</span>
            </label>

            {!digestForm.editingId ? (
              <label className="watch-check-row">
                <input
                  type="checkbox"
                  data-testid="digest-run-immediately-checkbox"
                  checked={digestForm.runImmediately}
                  onChange={(event) =>
                    setDigestForm((prev) => ({
                      ...prev,
                      runImmediately: event.target.checked,
                    }))
                  }
                />
                <span>
                  {t("settings.subscriptions.digests.runImmediatelyLabel")}
                </span>
              </label>
            ) : null}

            <div className="sub-inline-actions">
              <button
                type="submit"
                className="primary-button"
                data-testid="digest-form-save"
                disabled={busy}
              >
                {t("settings.subscriptions.digests.saveBtn")}
              </button>
              <button
                type="button"
                className="ghost-button"
                onClick={() => setDigestFormOpen(false)}
              >
                {t("settings.subscriptions.cancelBtn")}
              </button>
            </div>
          </form>
        ) : null}

        {digests.length === 0 ? (
          <p className="settings-hint">
            {t("settings.subscriptions.digests.emptyList")}
          </p>
        ) : (
          <div className="sub-list" data-testid="digest-list">
            {digests.map((digest) => {
              const runs = digestRunsById[digest.id] ?? [];
              const showRuns = digestRunsOpenId === digest.id;
              const isDeleting = digestDeleteTarget?.id === digest.id;
              const privacyBadge =
                digest.securityLevel === "private"
                  ? t("settings.subscriptions.privateLocalBadge")
                  : digest.cloudPolicy === "cloud_allowed"
                    ? t("settings.subscriptions.normalCloudBadge")
                    : t("settings.subscriptions.normalLocalBadge");

              return (
                <article
                  key={digest.id}
                  className="watch-settings-card sub-item-card"
                  data-testid={`digest-row-${digest.id}`}
                >
                  <div className="sub-item-head">
                    <div className="sub-item-title">
                      <strong>{digest.name}</strong>
                      <span
                        className={`sub-pill ${
                          digest.enabled
                            ? "sub-status-active"
                            : "sub-status-paused"
                        }`}
                        data-testid={`digest-status-${digest.id}`}
                      >
                        {digest.enabled
                          ? t("settings.subscriptions.digests.status.enabled")
                          : t("settings.subscriptions.digests.status.paused")}
                      </span>
                      <span className="sub-pill">
                        {formatDigestSchedule(digest)}
                      </span>
                      <span className="sub-pill">
                        {formatDigestScope(digest)}
                      </span>
                      <span className="sub-pill">{privacyBadge}</span>
                    </div>
                  </div>

                  <div className="sub-item-meta">
                    <span>
                      {digest.lastRunAt
                        ? t("settings.subscriptions.digests.lastRunAt", {
                            time: formatTime(digest.lastRunAt),
                          })
                        : t("settings.subscriptions.digests.neverRun")}
                    </span>
                    {digest.nextRunAt ? (
                      <span>
                        {t("settings.subscriptions.digests.nextRunAt", {
                          time: formatTime(digest.nextRunAt),
                        })}
                      </span>
                    ) : null}
                    {digest.latestRun ? (
                      <span>
                        {t("settings.subscriptions.digests.latestSummary", {
                          status: t(
                            digestRunStatusKey(digest.latestRun.status),
                          ),
                          sources: digest.latestRun.sourceItemCount,
                          cited: digest.latestRun.citedItemCount,
                        })}
                      </span>
                    ) : null}
                  </div>

                  {digest.lastErrorMessage ? (
                    <p className="field-error">{digest.lastErrorMessage}</p>
                  ) : null}

                  <div className="sub-inline-actions">
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`digest-run-${digest.id}`}
                      disabled={Boolean(runningDigestIds[digest.id])}
                      onClick={() => void handleRunDigestNow(digest)}
                    >
                      {runningDigestIds[digest.id]
                        ? t("settings.subscriptions.digests.action.running")
                        : t("settings.subscriptions.digests.action.runNow")}
                    </button>
                    {digest.lastDigestItemId && onOpenItem ? (
                      <button
                        type="button"
                        className="ghost-button"
                        data-testid={`digest-open-latest-${digest.id}`}
                        onClick={() => onOpenItem(digest.lastDigestItemId!)}
                      >
                        {t("settings.subscriptions.digests.action.openLatest")}
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`digest-toggle-${digest.id}`}
                      disabled={busy}
                      onClick={() => void handleToggleDigestEnabled(digest)}
                    >
                      {digest.enabled
                        ? t("settings.subscriptions.action.pause")
                        : t("settings.subscriptions.action.resume")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`digest-edit-${digest.id}`}
                      onClick={() => openEditDigestForm(digest)}
                    >
                      {t("settings.subscriptions.action.edit")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button"
                      data-testid={`digest-runs-${digest.id}`}
                      onClick={() => void handleToggleDigestRuns(digest)}
                    >
                      {showRuns
                        ? t("settings.subscriptions.action.hideRuns")
                        : t("settings.subscriptions.action.runs")}
                    </button>
                    <button
                      type="button"
                      className="ghost-button sub-danger-btn"
                      data-testid={`digest-delete-${digest.id}`}
                      onClick={() => {
                        setDigestDeleteTarget(digest);
                        setDigestDeleteItemsToo(false);
                      }}
                    >
                      {t("settings.subscriptions.action.delete")}
                    </button>
                  </div>

                  {isDeleting ? (
                    <div
                      className="sub-delete-confirm"
                      data-testid={`digest-delete-confirm-${digest.id}`}
                    >
                      <p>
                        {t("settings.subscriptions.digests.deleteConfirmPrompt", {
                          name: digest.name,
                        })}
                      </p>
                      <label className="watch-check-row">
                        <input
                          type="checkbox"
                          data-testid={`digest-delete-items-checkbox-${digest.id}`}
                          checked={digestDeleteItemsToo}
                          onChange={(event) =>
                            setDigestDeleteItemsToo(event.target.checked)
                          }
                        />
                        <span>
                          {t("settings.subscriptions.digests.deleteItemsCheckbox")}
                        </span>
                      </label>
                      <div className="sub-inline-actions">
                        <button
                          type="button"
                          className="primary-button"
                          data-testid={`digest-delete-confirm-btn-${digest.id}`}
                          disabled={busy}
                          onClick={() => void handleConfirmDeleteDigest()}
                        >
                          {t("settings.subscriptions.deleteConfirmBtn")}
                        </button>
                        <button
                          type="button"
                          className="ghost-button"
                          onClick={() => setDigestDeleteTarget(null)}
                        >
                          {t("settings.subscriptions.cancelBtn")}
                        </button>
                      </div>
                    </div>
                  ) : null}

                  {showRuns ? (
                    <div
                      className="sub-runs-box"
                      data-testid={`digest-runs-list-${digest.id}`}
                    >
                      <strong>
                        {t("settings.subscriptions.digests.runsHeading")}
                      </strong>
                      {runs.length === 0 ? (
                        <p className="settings-hint">
                          {t("settings.subscriptions.runsEmpty")}
                        </p>
                      ) : (
                        <ul>
                          {runs.map((run) => (
                            <li key={run.id}>
                              <span>{t(digestRunStatusKey(run.status))}</span>
                              <span>
                                {run.generationMode === "llm"
                                  ? t("settings.subscriptions.digests.mode.llm")
                                  : t(
                                      "settings.subscriptions.digests.mode.localExtractive",
                                    )}
                              </span>
                              <span>{formatTime(run.startedAt)}</span>
                              <span>
                                {t("settings.subscriptions.digests.runStats", {
                                  sources: run.sourceItemCount,
                                  cited: run.citedItemCount,
                                })}
                              </span>
                              {run.excludedPrivateCount > 0 ? (
                                <span>
                                  {t(
                                    "settings.subscriptions.digests.runExcludedPrivate",
                                    { count: run.excludedPrivateCount },
                                  )}
                                </span>
                              ) : null}
                              {run.errorMessage ? (
                                <span className="field-error">
                                  {run.errorMessage}
                                </span>
                              ) : null}
                              {run.digestItemId && onOpenItem ? (
                                <button
                                  type="button"
                                  className="ghost-button compact-btn"
                                  data-testid={`digest-run-open-${run.id}`}
                                  onClick={() => onOpenItem(run.digestItemId!)}
                                >
                                  {t(
                                    "settings.subscriptions.digests.action.openDigest",
                                  )}
                                </button>
                              ) : null}
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  ) : null}
                </article>
              );
            })}
          </div>
        )}
      </div>

      <form
        className="watch-settings-card sub-defaults-card"
        data-testid="sub-defaults-form"
        onSubmit={(event) => void handleSaveDefaults(event)}
      >
        <h4>{t("settings.subscriptions.defaultsHeading")}</h4>

        <label className="quick-search-toggle-row">
          <div>
            <strong>{t("settings.subscriptions.defaultsEnableTitle")}</strong>
            <span>{t("settings.subscriptions.defaultsEnableDesc")}</span>
          </div>
          <input
            type="checkbox"
            data-testid="sub-defaults-enabled"
            checked={settingsDraft.enabled}
            disabled={busy}
            onChange={(event) =>
              setSettingsDraft((prev) => ({
                ...prev,
                enabled: event.target.checked,
              }))
            }
          />
        </label>

        <div className="watch-fields-grid">
          <label className="settings-field">
            <span>{t("settings.subscriptions.defaultsPollLabel")}</span>
            <input
              type="number"
              min={300}
              max={86400}
              value={settingsDraft.defaultPollIntervalSec}
              disabled={busy}
              onChange={(event) =>
                setSettingsDraft((prev) => ({
                  ...prev,
                  defaultPollIntervalSec: Math.max(
                    300,
                    Number(event.target.value) || 300,
                  ),
                }))
              }
            />
          </label>
          <label className="settings-field">
            <span>{t("settings.subscriptions.defaultsMaxItemsLabel")}</span>
            <input
              type="number"
              min={1}
              max={200}
              value={settingsDraft.defaultMaxItemsPerSync}
              disabled={busy}
              onChange={(event) =>
                setSettingsDraft((prev) => ({
                  ...prev,
                  defaultMaxItemsPerSync: Math.max(
                    1,
                    Math.min(200, Number(event.target.value) || 1),
                  ),
                }))
              }
            />
          </label>
          <label className="settings-field">
            <span>{t("settings.subscriptions.securityLabel")}</span>
            <select
              value={settingsDraft.defaultSecurityLevel}
              disabled={busy}
              onChange={(event) => {
                const nextSec = event.target.value as SecurityLevel;
                setSettingsDraft((prev) => ({
                  ...prev,
                  defaultSecurityLevel: nextSec,
                  defaultCloudPolicy:
                    nextSec === "private" ? "local_only" : prev.defaultCloudPolicy,
                }));
              }}
            >
              <option value="normal">
                {t("settings.subscriptions.securityNormal")}
              </option>
              <option value="private">
                {t("settings.subscriptions.securityPrivate")}
              </option>
            </select>
          </label>
          <label className="settings-field">
            <span>{t("settings.subscriptions.cloudLabel")}</span>
            <select
              disabled={busy || settingsDraft.defaultSecurityLevel === "private"}
              value={
                settingsDraft.defaultSecurityLevel === "private"
                  ? "local_only"
                  : settingsDraft.defaultCloudPolicy
              }
              onChange={(event) =>
                setSettingsDraft((prev) => ({
                  ...prev,
                  defaultCloudPolicy: event.target.value as CloudPolicy,
                }))
              }
            >
              <option value="cloud_allowed">
                {t("settings.subscriptions.cloudAllowed")}
              </option>
              <option value="local_only">
                {t("settings.subscriptions.cloudLocalOnly")}
              </option>
            </select>
          </label>
        </div>

        <label className="watch-check-row">
          <input
            type="checkbox"
            checked={settingsDraft.pauseOnBattery}
            disabled={busy}
            onChange={(event) =>
              setSettingsDraft((prev) => ({
                ...prev,
                pauseOnBattery: event.target.checked,
              }))
            }
          />
          <span>{t("settings.subscriptions.defaultsPauseBatteryLabel")}</span>
        </label>

        <label className="watch-check-row">
          <input
            type="checkbox"
            checked={settingsDraft.pauseOnEnergySaver}
            disabled={busy}
            onChange={(event) =>
              setSettingsDraft((prev) => ({
                ...prev,
                pauseOnEnergySaver: event.target.checked,
              }))
            }
          />
          <span>{t("settings.subscriptions.defaultsPauseSaverLabel")}</span>
        </label>

        <div className="settings-actions">
          <div />
          <div className="settings-actions-right">
            <button
              type="submit"
              className="primary-button"
              data-testid="sub-defaults-save"
              disabled={busy || !defaultsDirty}
            >
              {t("settings.subscriptions.defaultsSaveBtn")}
            </button>
            <button type="button" className="ghost-button" onClick={onClose}>
              {t("common.done")}
            </button>
          </div>
        </div>
      </form>
    </section>
  );
}
