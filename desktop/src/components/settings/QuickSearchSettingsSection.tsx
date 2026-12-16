import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  QuickSearchSettings,
  QuickSearchSettingsInput,
} from "../../bridge/types";
import { t as translate, useI18n } from "../../i18n";
import { isMacOS } from "../../lib/platform";
import {
  DEFAULT_QUICK_SEARCH_SHORTCUT,
  formatShortcutForDisplay,
  getPresetShortcuts,
  shortcutFromKeyboardEvent,
} from "../../lib/quickSearchShortcut";

interface QuickSearchSettingsSectionProps {
  active: boolean;
  bridge: DesktopBridge;
  mock?: boolean;
  onClose: () => void;
}

/**
 * 「快捷搜索」设置分区：
 * - 控制全局快捷键启停、快捷键录制与预设一键切换、失焦自动隐藏；
 * - 实时展示系统热键注册状态与冲突原因，改键走 Rust 原子重绑并写入桌面壳配置。
 */
export function QuickSearchSettingsSection({
  active,
  bridge,
  mock = false,
  onClose,
}: QuickSearchSettingsSectionProps) {
  const { t } = useI18n();
  const macos = isMacOS();
  const presetShortcuts = getPresetShortcuts();
  const [settings, setSettings] = useState<QuickSearchSettings | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  const loadSettings = useCallback(async () => {
    const reqId = ++requestRef.current;
    setLoading(true);
    setError(null);
    try {
      const next = await bridge.getQuickSearchSettings();
      if (reqId === requestRef.current) {
        setSettings(next);
      }
    } catch (err) {
      if (reqId === requestRef.current) {
        setError(describeError(err, translate("settings.quickSearch.loadError")));
      }
    } finally {
      if (reqId === requestRef.current) {
        setLoading(false);
      }
    }
  }, [bridge]);

  useEffect(() => {
    if (!active) {
      setRecording(false);
      return;
    }
    setNotice(null);
    void loadSettings();
  }, [active, loadSettings]);

  const applyPatch = useCallback(
    async (patch: QuickSearchSettingsInput, successText: string) => {
      setSaving(true);
      setError(null);
      setNotice(null);
      try {
        const updated = await bridge.updateQuickSearchSettings(patch);
        setSettings(updated);
        setNotice(successText);
      } catch (err) {
        setError(describeError(err, translate("settings.quickSearch.saveError")));
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  // 录制模式下捕获全局键盘输入；按 Escape 仅取消录制，不关闭外层设置对话框。
  useEffect(() => {
    if (!recording) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        setRecording(false);
        return;
      }
      const captured = shortcutFromKeyboardEvent(event);
      if (captured === null) {
        // 仅按下了修饰键，继续等待主键。
        return;
      }
      setRecording(false);
      if (!captured.ok) {
        setError(captured.error);
        return;
      }
      void applyPatch(
        { shortcut: captured.shortcut, enabled: true },
        translate("settings.quickSearch.hotkeyUpdated", {
          shortcut: formatShortcutForDisplay(captured.shortcut),
        }),
      );
    };
    window.addEventListener("keydown", handleKeyDown, true);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, true);
    };
  }, [applyPatch, recording]);

  if (!active) {
    return null;
  }

  const isDefault =
    settings !== null &&
    settings.enabled &&
    settings.hideOnBlur &&
    settings.shortcut === (settings.defaultShortcut || DEFAULT_QUICK_SEARCH_SHORTCUT);

  const badgeText = !settings
    ? t("common.loading")
    : !settings.enabled
      ? t("common.disabled")
      : settings.conflictMessage
        ? t("settings.quickSearch.badge.conflict")
        : settings.registered
          ? t("settings.quickSearch.badge.active")
          : mock
            ? t("common.previewMode")
            : t("settings.quickSearch.badge.unregistered");

  const badgeAvailable =
    Boolean(settings?.enabled && settings?.registered && !settings?.conflictMessage);

  return (
    <div
      id="settings-panel-quick_search"
      role="tabpanel"
      aria-labelledby="settings-tab-quick_search"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.quickSearch.title")}</h3>
          <p>{t("settings.quickSearch.subtitle")}</p>
        </div>
        <span
          className={`availability-badge${badgeAvailable ? " is-available" : ""}`}
          data-testid="quick-search-status-badge"
        >
          {badgeText}
        </span>
      </div>

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          {t("settings.quickSearch.loading")}
        </p>
      ) : null}

      {settings ? (
        <div className="quick-search-settings-card">
          <label className="quick-search-toggle-row">
            <div>
              <strong>{t("settings.quickSearch.enableTitle")}</strong>
              <span>
                {macos
                  ? t("settings.quickSearch.enableDescMacos")
                  : t("settings.quickSearch.enableDescWindows")}
              </span>
            </div>
            <input
              type="checkbox"
              data-testid="quick-search-enabled"
              checked={settings.enabled}
              disabled={saving}
              onChange={(event) =>
                void applyPatch(
                  { enabled: event.target.checked },
                  event.target.checked
                    ? translate("settings.quickSearch.enabledNotice", {
                        shortcut: formatShortcutForDisplay(settings.shortcut),
                      })
                    : translate("settings.quickSearch.disabledNotice"),
                )
              }
            />
          </label>

          <div className="filter-group">
            <span className="filter-group-label">
              {t("settings.quickSearch.hotkeyLabel")}
            </span>
            <div className="quick-search-hotkey-row">
              <button
                type="button"
                className={`quick-search-recorder${recording ? " is-recording" : ""}`}
                data-testid="quick-search-recorder"
                disabled={saving}
                aria-pressed={recording}
                onClick={() => {
                  setError(null);
                  setNotice(null);
                  setRecording((prev) => !prev);
                }}
              >
                {recording
                  ? t("settings.quickSearch.recordingPrompt")
                  : formatShortcutForDisplay(settings.shortcut)}
              </button>
              <button
                type="button"
                className="ghost-button compact-btn"
                disabled={saving}
                onClick={() => {
                  setError(null);
                  setNotice(null);
                  setRecording((prev) => !prev);
                }}
              >
                {recording
                  ? t("settings.quickSearch.cancelRecord")
                  : t("settings.quickSearch.changeHotkey")}
              </button>
            </div>

            <div
              className="quick-search-presets"
              aria-label={t("settings.quickSearch.presetsAria")}
            >
              <span className="quick-search-preset-label">
                {t("settings.quickSearch.presetsLabel")}
              </span>
              {presetShortcuts.map((preset) => {
                const displayLabel = formatShortcutForDisplay(preset);
                return (
                  <button
                    key={preset}
                    type="button"
                    className={`filter-pill${settings.shortcut === preset ? " is-active" : ""}`}
                    disabled={saving}
                    onClick={() => {
                      setRecording(false);
                      void applyPatch(
                        { shortcut: preset, enabled: true },
                        translate("settings.quickSearch.hotkeySwitched", {
                          shortcut: displayLabel,
                        }),
                      );
                    }}
                  >
                    {displayLabel}
                  </button>
                );
              })}
            </div>
          </div>

          <label className="quick-search-toggle-row">
            <div>
              <strong>{t("settings.quickSearch.hideOnBlurTitle")}</strong>
              <span>{t("settings.quickSearch.hideOnBlurDesc")}</span>
            </div>
            <input
              type="checkbox"
              data-testid="quick-search-hide-on-blur"
              checked={settings.hideOnBlur}
              disabled={saving}
              onChange={(event) =>
                void applyPatch(
                  { hideOnBlur: event.target.checked },
                  event.target.checked
                    ? translate("settings.quickSearch.hideOnBlurEnabledNotice")
                    : translate("settings.quickSearch.hideOnBlurDisabledNotice"),
                )
              }
            />
          </label>
        </div>
      ) : null}

      {settings?.conflictMessage ? (
        <p className="field-error" role="alert" data-testid="quick-search-conflict">
          {settings.conflictMessage}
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
          ? t("settings.quickSearch.hintMacos")
          : t("settings.quickSearch.hintWindows")}
      </p>

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={saving || !settings || isDefault}
          onClick={() => {
            setRecording(false);
            void applyPatch(
              {
                enabled: true,
                shortcut: settings?.defaultShortcut || DEFAULT_QUICK_SEARCH_SHORTCUT,
                hideOnBlur: true,
              },
              translate("settings.quickSearch.resetNotice"),
            );
          }}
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
