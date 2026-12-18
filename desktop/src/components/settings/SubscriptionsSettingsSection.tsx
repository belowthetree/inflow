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
  SubscriptionDto,
  SubscriptionFeedContentMode,
  SubscriptionKind,
  SubscriptionRunDto,
  SubscriptionRuntimeStatus,
  SubscriptionSettings,
  TestSubscriptionResult,
} from "../../bridge/types";
import { DEFAULT_SUBSCRIPTION_SETTINGS } from "../../bridge/types";
import { useI18n } from "../../i18n";

interface SubscriptionsSettingsSectionProps {
  active: boolean;
  bridge: DesktopBridge;
  mock?: boolean;
  onRefresh: () => void;
  onLibraryMutated?: () => void;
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
}

function emptyForm(defaults: SubscriptionSettings): SubscriptionFormState {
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
  };
}

function formFromSubscription(sub: SubscriptionDto): SubscriptionFormState {
  return {
    editingId: sub.id,
    url: sub.config.url,
    name: sub.name,
    kind: sub.kind,
    contentMode: sub.config.contentMode,
    allowPrivateNetwork: sub.config.allowPrivateNetwork,
    initialMaxItems: sub.config.initialMaxItems,
    followItemUpdates: sub.config.followItemUpdates,
    pollIntervalSec: sub.pollIntervalSec,
    maxItemsPerSync: sub.maxItemsPerSync,
    autoPipelineMode: sub.autoPipelineMode,
    securityLevel: sub.securityLevel,
    cloudPolicy: sub.cloudPolicy,
    defaultCategory: sub.defaultCategory ?? "",
    defaultTagsText: sub.defaultTags.join(", "),
    includeKeywordsText: sub.config.filters.includeKeywords.join(", "),
    excludeKeywordsText: sub.config.filters.excludeKeywords.join(", "),
    authKind: "none",
    headerName: "",
    token: "",
    username: "",
    password: "",
    clearCredential: false,
  };
}

function splitCommaList(raw: string): string[] {
  return raw
    .split(/[,，\n]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function buildCredentialInput(
  form: SubscriptionFormState,
): SubscriptionCredentialInput | undefined {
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
  | "settings.subscriptions.kind.web_page" {
  switch (kind) {
    case "json_feed":
      return "settings.subscriptions.kind.json_feed";
    case "email_imap":
      return "settings.subscriptions.kind.email_imap";
    case "web_page":
      return "settings.subscriptions.kind.web_page";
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

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [loadedSettings, loadedRuntime, loadedSubs] = await Promise.all([
        bridge.getSubscriptionSettings(),
        bridge.getSubscriptionRuntimeStatus(),
        bridge.listSubscriptions(),
      ]);
      setSettings(loadedSettings);
      setSettingsDraft(loadedSettings);
      setRuntime(loadedRuntime);
      setSubscriptions(loadedSubs);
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
    setTestResult(null);
    setForm(emptyForm(settings));
    setFormOpen(true);
  };

  const openEditForm = (sub: SubscriptionDto) => {
    clearFeedback();
    setDiscovered([]);
    setTestResult(null);
    setForm(formFromSubscription(sub));
    setFormOpen(true);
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
    setTesting(true);
    setTestResult(null);
    try {
      const res = await bridge.testSubscriptionConnection({
        kind: form.kind,
        config: {
          url: form.url,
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
        },
        credential: buildCredentialInput(form),
      });
      setTestResult(res);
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
    setBusy(true);
    try {
      const config = {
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

          {form.editingId ? (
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
              {t("settings.subscriptions.testSuccess", {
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
              disabled={testing || !form.url.trim()}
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

                  <p className="sub-item-url">{sub.config.url}</p>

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
