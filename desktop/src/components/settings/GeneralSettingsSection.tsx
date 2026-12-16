import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  AiOutputLanguage,
  AutostartSettings,
  LocalePreference,
} from "../../bridge/types";
import type { AppUpdaterController } from "../../hooks/useAppUpdater";
import {
  applyLocaleSettingsSnapshot,
  t as translate,
  translateForLocale,
  useI18n,
} from "../../i18n";
import { isMacOS } from "../../lib/platform";
import { UpdateSettingsCard } from "./UpdateSettingsCard";

interface GeneralSettingsSectionProps {
  active: boolean;
  bridge: DesktopBridge;
  updater?: AppUpdaterController;
  agentBusy?: boolean;
  mock?: boolean;
  onClose: () => void;
}

/**
 * 「常规」设置分区：
 * - 管理界面语言（本机 `locale.json`）与 AI 生成语言（库级 `app_metadata`）；
 * - 控制是否随 Windows / macOS 登录自动启动信息流（默认开启）；
 * - 实时展示系统启动项注册状态与错误信息；
 * - 接入基于 GitHub Release 的应用内检查、下载与更新重启。
 */
export function GeneralSettingsSection({
  active,
  bridge,
  updater,
  agentBusy = false,
  mock = false,
  onClose,
}: GeneralSettingsSectionProps) {
  const macos = isMacOS();
  const { t, locale, preference, systemLocale, aiOutputLanguage } = useI18n();
  const [settings, setSettings] = useState<AutostartSettings | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [localeSaving, setLocaleSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [localeError, setLocaleError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);
  const localeRequestRef = useRef(0);

  const loadSettings = useCallback(async () => {
    const reqId = ++requestRef.current;
    setLoading(true);
    setError(null);
    try {
      const next = await bridge.getAutostartSettings();
      if (reqId === requestRef.current) {
        setSettings(next);
      }
    } catch (err) {
      if (reqId === requestRef.current) {
        setError(describeError(err, translate("settings.general.loadError")));
      }
    } finally {
      if (reqId === requestRef.current) {
        setLoading(false);
      }
    }
  }, [bridge]);

  const loadLocaleSettings = useCallback(async () => {
    const reqId = ++localeRequestRef.current;
    setLocaleError(null);
    try {
      const next = await bridge.getLocaleSettings();
      if (reqId === localeRequestRef.current) {
        applyLocaleSettingsSnapshot(next, {
          syncStorage: true,
          broadcast: false,
        });
      }
    } catch (err) {
      if (reqId === localeRequestRef.current) {
        setLocaleError(
          describeError(err, translate("settings.locale.loadError")),
        );
      }
    }
  }, [bridge]);

  useEffect(() => {
    if (!active) {
      return;
    }
    setNotice(null);
    void loadSettings();
    void loadLocaleSettings();
  }, [active, loadSettings, loadLocaleSettings]);

  const applyEnabled = useCallback(
    async (enabled: boolean, successText: string) => {
      setSaving(true);
      setError(null);
      setNotice(null);
      try {
        const updated = await bridge.updateAutostartSettings({ enabled });
        setSettings(updated);
        setNotice(successText);
      } catch (err) {
        setError(describeError(err, translate("settings.general.saveError")));
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  const applyLocalePatch = useCallback(
    async (patch: {
      preference?: LocalePreference;
      aiOutputLanguage?: AiOutputLanguage;
    }) => {
      // Advance read guard so an older in-flight `getLocaleSettings` cannot overwrite.
      localeRequestRef.current += 1;
      setLocaleSaving(true);
      setLocaleError(null);
      setNotice(null);
      try {
        const updated = await bridge.updateLocaleSettings(patch);
        applyLocaleSettingsSnapshot(updated, {
          syncStorage: true,
          broadcast: bridge.info.runtime !== "tauri",
        });
        setNotice(
          translateForLocale(updated.resolved, "settings.locale.savedNotice"),
        );
      } catch (err) {
        setLocaleError(
          describeError(err, translate("settings.locale.saveError")),
        );
      } finally {
        setLocaleSaving(false);
      }
    },
    [bridge],
  );

  const isAutostartDefault = Boolean(
    settings &&
      settings.enabled &&
      (settings.registered || mock) &&
      !settings.errorMessage,
  );
  const canResetAutostart = Boolean(settings?.supported && !isAutostartDefault);
  const canResetLocale =
    preference !== "system" || aiOutputLanguage !== "follow_content";

  const handleResetDefaults = useCallback(async () => {
    setNotice(null);
    setError(null);
    setLocaleError(null);
    let autostartOk = true;
    let localeOk = true;

    if (canResetAutostart) {
      setSaving(true);
      try {
        const updated = await bridge.updateAutostartSettings({ enabled: true });
        setSettings(updated);
      } catch (err) {
        autostartOk = false;
        setError(describeError(err, translate("settings.general.saveError")));
      } finally {
        setSaving(false);
      }
    }

    let nextLocale = locale;
    if (canResetLocale) {
      localeRequestRef.current += 1;
      setLocaleSaving(true);
      try {
        const updated = await bridge.updateLocaleSettings({
          preference: "system",
          aiOutputLanguage: "follow_content",
        });
        nextLocale = updated.resolved;
        applyLocaleSettingsSnapshot(updated, {
          syncStorage: true,
          broadcast: bridge.info.runtime !== "tauri",
        });
      } catch (err) {
        localeOk = false;
        setLocaleError(
          describeError(err, translate("settings.locale.saveError")),
        );
      } finally {
        setLocaleSaving(false);
      }
    }

    if (autostartOk && localeOk) {
      setNotice(
        translateForLocale(nextLocale, "settings.general.resetSuccess"),
      );
    }
  }, [bridge, canResetAutostart, canResetLocale, locale]);

  if (!active) {
    return null;
  }

  const badgeText = !settings
    ? t("common.loading")
    : !settings.supported
      ? t("common.unsupportedPlatform")
      : settings.errorMessage
        ? t("settings.general.badge.syncError")
        : settings.enabled && settings.registered
          ? t("common.enabled")
          : settings.enabled && mock
            ? t("common.previewMode")
            : settings.enabled && !settings.registered
              ? t("settings.general.badge.unregistered")
              : t("common.disabled");

  const badgeAvailable = Boolean(
    settings?.supported &&
      !settings?.errorMessage &&
      settings?.enabled &&
      settings?.registered,
  );

  const systemLanguageName =
    systemLocale === "zh-CN"
      ? t("locale.native.zh-CN")
      : t("locale.native.en");

  return (
    <div
      id="settings-panel-general"
      role="tabpanel"
      aria-labelledby="settings-tab-general"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.general.title")}</h3>
          <p>{t("settings.general.subtitle")}</p>
        </div>
        <span
          className={`availability-badge${badgeAvailable ? " is-available" : ""}`}
          data-testid="autostart-status-badge"
        >
          {badgeText}
        </span>
      </div>

      <div
        className="quick-search-settings-card"
        data-testid="locale-settings-card"
      >
        <div className="quick-search-toggle-row">
          <div>
            <strong>{t("settings.locale.heading")}</strong>
          </div>
        </div>
        <div className="settings-grid">
          <label className="settings-field">
            <span>{t("settings.locale.interfaceLabel")}</span>
            <select
              data-testid="locale-preference-select"
              value={preference}
              disabled={localeSaving}
              onChange={(event) =>
                void applyLocalePatch({
                  preference: event.target.value as LocalePreference,
                })
              }
            >
              <option value="system">
                {t("settings.locale.systemOption", {
                  language: systemLanguageName,
                })}
              </option>
              <option value="zh-CN">{t("locale.native.zh-CN")}</option>
              <option value="en">{t("locale.native.en")}</option>
            </select>
            <span>{t("settings.locale.interfaceHint")}</span>
          </label>

          <label className="settings-field">
            <span>{t("settings.locale.aiLabel")}</span>
            <select
              data-testid="ai-output-language-select"
              value={aiOutputLanguage}
              disabled={localeSaving}
              onChange={(event) =>
                void applyLocalePatch({
                  aiOutputLanguage: event.target.value as AiOutputLanguage,
                })
              }
            >
              <option value="follow_content">
                {t("settings.locale.ai.follow_content")}
              </option>
              <option value="follow_ui">
                {t("settings.locale.ai.follow_ui")}
              </option>
              <option value="zh-CN">{t("settings.locale.ai.zh-CN")}</option>
              <option value="en">{t("settings.locale.ai.en")}</option>
            </select>
            <span>{t("settings.locale.aiHint")}</span>
          </label>
        </div>
      </div>

      {localeError ? (
        <p className="field-error" role="alert" data-testid="locale-error">
          {localeError}
        </p>
      ) : null}

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          {t("settings.general.loading")}
        </p>
      ) : null}

      {settings ? (
        <div className="quick-search-settings-card">
          <label className="quick-search-toggle-row">
            <div>
              <strong>{t("settings.general.autostart.label")}</strong>
              <span>
                {macos
                  ? t("settings.general.autostart.descMac")
                  : t("settings.general.autostart.descWin")}
              </span>
            </div>
            <input
              type="checkbox"
              data-testid="autostart-enabled"
              checked={settings.enabled}
              disabled={saving || !settings.supported}
              onChange={(event) =>
                void applyEnabled(
                  event.target.checked,
                  event.target.checked
                    ? t("settings.general.autostart.enabledNotice")
                    : t("settings.general.autostart.disabledNotice"),
                )
              }
            />
          </label>
        </div>
      ) : null}

      {settings?.errorMessage ? (
        <p className="field-error" role="alert" data-testid="autostart-error">
          {settings.errorMessage}
        </p>
      ) : null}

      {error ? (
        <p className="field-error" role="alert">
          {error}
        </p>
      ) : null}

      {notice ? (
        <p className="settings-saved" role="status">
          {notice}
        </p>
      ) : null}

      <p className="settings-hint">
        {macos
          ? t("settings.general.autostart.hintMac")
          : t("settings.general.autostart.hintWin")}
      </p>

      {updater ? (
        <UpdateSettingsCard updater={updater} agentBusy={agentBusy} mock={mock} />
      ) : null}

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={
            saving ||
            localeSaving ||
            !settings ||
            (!canResetAutostart && !canResetLocale)
          }
          onClick={() => void handleResetDefaults()}
        >
          {t("common.resetDefaults")}
        </button>
        <div className="settings-actions-right">
          <button type="button" className="primary-button" onClick={onClose}>
            {t("common.done")}
          </button>
        </div>
      </div>
    </div>
  );
}
