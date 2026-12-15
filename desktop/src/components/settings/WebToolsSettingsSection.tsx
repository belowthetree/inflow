import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  TestWebToolsResult,
  WebToolsSettings,
} from "../../bridge/types";
import { DEFAULT_WEB_TOOLS_SETTINGS } from "../../bridge/types";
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
        setError(describeError(err, "无法读取联网工具设置。"));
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
      setNotice("已保存联网工具设置。");
    } catch (err) {
      setError(describeError(err, "保存联网工具设置失败。"));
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
      setNotice("已清除 DeepSeek API 密钥，后续抓取将回退到内置抓取器。");
    } catch (err) {
      setError(describeError(err, "清除密钥失败。"));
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
      setNotice("已开启 DeepSeek 网页抓取，后续链接抓取与重试将优先通过 DeepSeek fetch。");
    } catch (err) {
      setError(describeError(err, "开启 DeepSeek 网页抓取失败。"));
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
      setError(describeError(err, "测试 DeepSeek 网页抓取失败。"));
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
      setNotice("已恢复默认联网工具设置。");
    } catch (err) {
      setError(describeError(err, "恢复默认设置失败。"));
    } finally {
      setSaving(false);
    }
  }, [applyLoaded, bridge]);

  if (!active) {
    return null;
  }

  const badgeText = !settings
    ? "读取中"
    : settings.enabled && settings.apiKeyConfigured
      ? "DeepSeek Fetch 已启用"
      : !settings.enabled && settings.apiKeyConfigured
        ? "已暂停（当前用内置抓取）"
        : "内置抓取模式（未配置密钥）";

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
          <h3>联网工具</h3>
          <p>
            配置 DeepSeek Web Tools（fetch）代理抓取网页正文；未启用或未配置密钥时自动使用内置抓取器。
          </p>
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
          正在读取联网工具设置…
        </p>
      ) : null}

      {settings && !settings.enabled && settings.apiKeyConfigured ? (
        <div
          className="web-tools-paused-banner"
          role="status"
          data-testid="web-tools-disabled-warning"
        >
          <span>
            已保存 DeepSeek API 密钥，但「启用 DeepSeek 网页抓取」当前关闭；后台抓取仍使用内置抓取器（部分站点可能返回 403）。
          </span>
          <button
            type="button"
            className="primary-button primary-button-small"
            data-testid="web-tools-quick-enable"
            disabled={busy}
            onClick={() => void handleQuickEnable()}
          >
            立即启用 DeepSeek 抓取
          </button>
        </div>
      ) : null}

      <div className="quick-search-settings-card web-tools-card">
        <label className="quick-search-toggle-row">
          <div>
            <strong>启用 DeepSeek 网页抓取</strong>
            <span>
              对允许云端处理的普通网页优先调用 DeepSeek fetch API，适合存在反爬拦截（如 403）的站点
            </span>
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
            <label htmlFor="web-tools-api-key">DeepSeek API 密钥</label>
            <div className="web-tools-key-row">
              <input
                id="web-tools-api-key"
                type="password"
                autoComplete="off"
                data-testid="web-tools-api-key"
                placeholder={
                  settings?.apiKeyConfigured
                    ? "已配置密钥（留空保留原密钥，输入新值可替换）"
                    : "输入 DeepSeek API Key (sk-...)"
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
                  清除密钥
                </button>
              ) : null}
            </div>
            <div className="web-tools-key-meta">
              <span>
                {settings?.apiKeyConfigured
                  ? `密钥已通过${secretStorageLabel()}加密存储在本地凭据库（secrets.json），不会明文回显。`
                  : "未保存密钥；保存密钥并开启上方开关后才会使用 DeepSeek 抓取。"}
              </span>
            </div>
          </div>
        </div>

        <div className="settings-field settings-field-wide">
          <label htmlFor="web-tools-base-url">DeepSeek 接口地址</label>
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
            <label htmlFor="web-tools-test-url">连通性测试 URL（可选）</label>
            <div className="web-tools-test-row">
              <input
                id="web-tools-test-url"
                type="text"
                inputMode="url"
                spellCheck={false}
                data-testid="web-tools-test-url"
                placeholder="example.com 或 https://example.com"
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
                {testing ? "测试中…" : "测试抓取"}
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
            测试成功 · 标题「{testResult.fetchedTitle ?? "（无标题）"}」 · 正文{" "}
            {testResult.contentChars} 字 · 耗时 {testResult.latencyMs} ms
            {hasUnsavedChanges
              ? "（当前更改尚未保存，请点击下方「保存联网设置」后在后台抓取中生效）"
              : ""}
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
        私密或禁止云端的外链始终只保留在本地抓取，绝不发送到 DeepSeek 云端。接口规范见{" "}
        <code>https://api-docs.deepseek.com/zh-cn/guides/web_tools/</code>
        {mock ? "（当前为浏览器预览模式，配置仅保存在内存。）" : "。"}
      </p>

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={busy || !settings || isDefault}
          onClick={() => void handleResetDefaults()}
        >
          恢复默认
        </button>
        <div className="settings-actions-right">
          {!embedded ? (
            <button
              type="button"
              className="ghost-button"
              onClick={onClose}
            >
              完成
            </button>
          ) : null}
          <button
            type="button"
            className="primary-button"
            data-testid="web-tools-save"
            disabled={busy || !settings}
            onClick={() => void handleSave()}
          >
            {saving ? "保存中…" : "保存联网设置"}
          </button>
        </div>
      </div>
    </div>
  );
}
