import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  TestWebToolsResult,
  WebToolsSettings,
} from "../../bridge/types";
import { DEFAULT_WEB_TOOLS_SETTINGS } from "../../bridge/types";
import { t as translate, useI18n } from "../../i18n";
import { secretStorageLabel } from "../../lib/platform";

interface WebToolsSettingsSectionProps {
  active: boolean;
  embedded?: boolean;
  bridge: DesktopBridge;
  mock?: boolean;
  onClose: () => void;
}

/**
 * 「联网工具」设置分区：
 * - 配置 DeepSeek Web Tools (`POST /v1/tools/fetch`) API 密钥与接口地址；
 * - 未启用或未配置密钥时自动回退信息流内置 HTTP 抓取器；
 * - 密钥经核心 DPAPI 加密写入 `secrets.json`，从不回显。
 */
export function WebToolsSettingsSection({
  active,
  embedded = false,
  bridge,
  mock = false,
  onClose,
}: WebToolsSettingsSectionProps) {
  const { t } = useI18n();
  const [settings, setSettings] = useState<WebToolsSettings | null>(null);
  const [enabledDraft, setEnabledDraft] = useState(
    DEFAULT_WEB_TOOLS_SETTINGS.enabled,
  );
  const [baseUrlDraft, setBaseUrlDraft] = useState(
    DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl,
  );
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [testUrlDraft, setTestUrlDraft] = useState("");
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<TestWebToolsResult | null>(null);
  const requestRef = useRef(0);
  const explicitlyToggledRef = useRef(false);

  const applyLoaded = useCallback((next: WebToolsSettings) => {
    explicitlyToggledRef.current = false;
    setSettings(next);
    setEnabledDraft(next.enabled);
    setBaseUrlDraft(next.deepseekBaseUrl);
  }, []);

  const loadSettings = useCallback(async () => {
    const reqId = ++requestRef.current;
    setLoading(true);
    setError(null);
    try {
      const next = await bridge.getWebToolsSettings();
      if (reqId === requestRef.current) {
        applyLoaded(next);
      }
    } catch (err) {
      if (reqId === requestRef.current) {
        setError(describeError(err, translate("settings.webTools.loadError")));
      }
    } finally {
      if (reqId === requestRef.current) {
        setLoading(false);
      }
    }
  }, [applyLoaded, bridge]);

  useEffect(() => {
    if (!active) {
      return;
    }
    setNotice(null);
    setTestResult(null);
    void loadSettings();
    return () => {
      requestRef.current += 1;
    };
  }, [active, loadSettings]);

  const handleSave = useCallback(async () => {
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const trimmedKey = apiKeyDraft.trim();
      const updated = await bridge.updateWebToolsSettings({
        enabled: enabledDraft,
        deepseekBaseUrl: baseUrlDraft.trim(),
        ...(trimmedKey ? { apiKey: trimmedKey } : {}),
      });
      applyLoaded(updated);
      setApiKeyDraft("");
      setNotice(translate("settings.webTools.savedNotice"));
    } catch (err) {
      setError(describeError(err, translate("settings.webTools.saveError")));
    } finally {
      setSaving(false);
    }
  }, [apiKeyDraft, applyLoaded, baseUrlDraft, bridge, enabledDraft]);

  const handleClearKey = useCallback(async () => {
    setSaving(true);
    setError(null);
    setNotice(null);
    setTestResult(null);
    try {
      const updated = await bridge.updateWebToolsSettings({ clearApiKey: true });
      applyLoaded(updated);
      setApiKeyDraft("");
      setNotice(translate("settings.webTools.clearedNotice"));
    } catch (err) {
      setError(describeError(err, translate("settings.webTools.clearError")));
    } finally {
      setSaving(false);
    }
  }, [applyLoaded, bridge]);

  const handleQuickEnable = useCallback(async () => {
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const updated = await bridge.updateWebToolsSettings({ enabled: true });
      applyLoaded(updated);
      setNotice(translate("settings.webTools.quickEnabledNotice"));
    } catch (err) {
      setError(
        describeError(err, translate("settings.webTools.quickEnableError")),
      );
    } finally {
      setSaving(false);
    }
  }, [applyLoaded, bridge]);

  const handleTest = useCallback(async () => {
    setTesting(true);
    setError(null);
    setNotice(null);
    setTestResult(null);
    try {
      const res = await bridge.testWebTools({
        deepseekBaseUrl: baseUrlDraft.trim() || undefined,
        apiKey: apiKeyDraft.trim() || undefined,
        testUrl: testUrlDraft.trim() || undefined,
      });
      setTestResult(res);
    } catch (err) {
      setError(describeError(err, translate("settings.webTools.testError")));
    } finally {
      setTesting(false);
    }
  }, [apiKeyDraft, baseUrlDraft, bridge, testUrlDraft]);

  const handleResetDefaults = useCallback(async () => {
    setSaving(true);
    setError(null);
    setNotice(null);
    setTestResult(null);
    try {
      const updated = await bridge.updateWebToolsSettings({
        enabled: DEFAULT_WEB_TOOLS_SETTINGS.enabled,
        deepseekBaseUrl: DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl,
      });
      applyLoaded(updated);
      setApiKeyDraft("");
      setTestUrlDraft("");
      setNotice(translate("settings.webTools.resetNotice"));
    } catch (err) {
      setError(describeError(err, translate("settings.webTools.resetError")));
    } finally {
      setSaving(false);
    }
  }, [applyLoaded, bridge]);

  if (!active) {
    return null;
  }

  const badgeText = !settings
    ? t("common.loading")
    : settings.enabled && settings.apiKeyConfigured
      ? t("settings.webTools.badge.enabled")
      : !settings.enabled && settings.apiKeyConfigured
        ? t("settings.webTools.badge.paused")
        : t("settings.webTools.badge.builtinOnly");

  const badgeAvailable = Boolean(
    settings?.enabled && settings?.apiKeyConfigured,
  );

  const hasUnsavedChanges = Boolean(
    apiKeyDraft.trim() ||
      (settings !== null &&
        (enabledDraft !== settings.enabled ||
          baseUrlDraft.trim() !== settings.deepseekBaseUrl)),
  );

  const isDefault = Boolean(
    settings &&
      settings.enabled === DEFAULT_WEB_TOOLS_SETTINGS.enabled &&
      settings.deepseekBaseUrl === DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl &&
      enabledDraft === DEFAULT_WEB_TOOLS_SETTINGS.enabled &&
      baseUrlDraft.trim() === DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl &&
      !apiKeyDraft.trim(),
  );

  const busy = saving || testing;

  return (
    <div
      id={embedded ? undefined : "settings-panel-web_tools"}
      role={embedded ? undefined : "tabpanel"}
      aria-labelledby={embedded ? undefined : "settings-tab-web_tools"}
      className={embedded ? "settings-embedded-section" : "settings-panel"}
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.webTools.title")}</h3>
          <p>{t("settings.webTools.subtitle")}</p>
        </div>
        <span
          className={`availability-badge${badgeAvailable ? " is-available" : ""}`}
          data-testid="web-tools-status-badge"
        >
          {badgeText}
        </span>
      </div>

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          {t("settings.webTools.loading")}
        </p>
      ) : null}

      {settings && !settings.enabled && settings.apiKeyConfigured ? (
        <div
          className="web-tools-paused-banner"
          role="status"
          data-testid="web-tools-disabled-warning"
        >
          <span>{t("settings.webTools.pausedBanner")}</span>
          <button
            type="button"
            className="primary-button primary-button-small"
            data-testid="web-tools-quick-enable"
            disabled={busy}
            onClick={() => void handleQuickEnable()}
          >
            {t("settings.webTools.quickEnable")}
          </button>
        </div>
      ) : null}

      <div className="quick-search-settings-card web-tools-card">
        <label className="quick-search-toggle-row">
          <div>
            <strong>{t("settings.webTools.enableTitle")}</strong>
            <span>{t("settings.webTools.enableDesc")}</span>
          </div>
          <input
            type="checkbox"
            data-testid="web-tools-enabled"
            checked={enabledDraft}
            disabled={busy || !settings}
            onChange={(event) => {
              explicitlyToggledRef.current = true;
              setEnabledDraft(event.target.checked);
              setNotice(null);
            }}
          />
        </label>

        <div className="web-tools-divider">
          <div className="settings-field settings-field-wide">
            <label htmlFor="web-tools-api-key">
              {t("settings.webTools.apiKeyLabel")}
            </label>
            <div className="web-tools-key-row">
              <input
                id="web-tools-api-key"
                type="password"
                autoComplete="off"
                data-testid="web-tools-api-key"
                placeholder={
                  settings?.apiKeyConfigured
                    ? t("settings.webTools.apiKeyPlaceholderConfigured")
                    : t("settings.webTools.apiKeyPlaceholderEmpty")
                }
                value={apiKeyDraft}
                disabled={busy}
                onChange={(event) => {
                  const val = event.target.value;
                  setApiKeyDraft(val);
                  if (
                    val.trim() &&
                    !enabledDraft &&
                    !explicitlyToggledRef.current
                  ) {
                    setEnabledDraft(true);
                  }
                  setNotice(null);
                }}
              />
              {settings?.apiKeyConfigured ? (
                <button
                  type="button"
                  className="ghost-button"
                  data-testid="web-tools-clear-key"
                  disabled={busy}
                  onClick={() => void handleClearKey()}
                >
                  {t("settings.webTools.clearKey")}
                </button>
              ) : null}
            </div>
            <div className="web-tools-key-meta">
              <span>
                {settings?.apiKeyConfigured
                  ? t("settings.webTools.apiKeyMetaConfigured", {
                      storage: secretStorageLabel(),
                    })
                  : t("settings.webTools.apiKeyMetaEmpty")}
              </span>
            </div>
          </div>
        </div>

        <div className="settings-field settings-field-wide">
          <label htmlFor="web-tools-base-url">
            {t("settings.webTools.baseUrlLabel")}
          </label>
          <input
            id="web-tools-base-url"
            type="url"
            data-testid="web-tools-base-url"
            placeholder={DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl}
            value={baseUrlDraft}
            disabled={busy}
            onChange={(event) => {
              setBaseUrlDraft(event.target.value);
              setNotice(null);
            }}
          />
        </div>

        <div className="web-tools-divider">
          <div className="settings-field settings-field-wide">
            <label htmlFor="web-tools-test-url">
              {t("settings.webTools.testUrlLabel")}
            </label>
            <div className="web-tools-test-row">
              <input
                id="web-tools-test-url"
                type="text"
                inputMode="url"
                spellCheck={false}
                data-testid="web-tools-test-url"
                placeholder={t("settings.webTools.testUrlPlaceholder")}
                value={testUrlDraft}
                disabled={busy}
                onChange={(event) => setTestUrlDraft(event.target.value)}
              />
              <button
                type="button"
                className="ghost-button"
                data-testid="web-tools-test"
                disabled={busy}
                onClick={() => void handleTest()}
              >
                {testing
                  ? t("settings.webTools.testing")
                  : t("settings.webTools.testBtn")}
              </button>
            </div>
          </div>
        </div>

        {testResult ? (
          <div
            className="web-tools-test-result"
            role="status"
            data-testid="web-tools-test-result"
          >
            {t("settings.webTools.testResult", {
              title: testResult.fetchedTitle ?? t("settings.webTools.untitled"),
              chars: testResult.contentChars,
              ms: testResult.latencyMs,
            })}
            {hasUnsavedChanges ? t("settings.webTools.testResultUnsaved") : ""}
          </div>
        ) : null}
      </div>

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
        {t("settings.webTools.hintPrefix")}{" "}
        <code>https://api-docs.deepseek.com/zh-cn/guides/web_tools/</code>
        {mock
          ? t("settings.webTools.hintSuffixMock")
          : t("settings.webTools.hintSuffix")}
      </p>

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={busy || !settings || isDefault}
          onClick={() => void handleResetDefaults()}
        >
          {t("common.resetDefaults")}
        </button>
        <div className="settings-actions-right">
          {!embedded ? (
            <button
              type="button"
              className="ghost-button"
              onClick={onClose}
            >
              {t("common.done")}
            </button>
          ) : null}
          <button
            type="button"
            className="primary-button"
            data-testid="web-tools-save"
            disabled={busy || !settings}
            onClick={() => void handleSave()}
          >
            {saving ? t("settings.actions.saving") : t("settings.webTools.save")}
          </button>
        </div>
      </div>
    </div>
  );
}
