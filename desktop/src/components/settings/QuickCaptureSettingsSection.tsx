import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  BrowserBridgeSettings,
  BrowserBridgeSettingsInput,
  ContextMenuSettings,
  ContextMenuSettingsInput,
  SelectionCaptureSettings,
  SelectionCaptureSettingsInput,
  SelectionTriggerMode,
} from "../../bridge/types";
import { t as translate, useI18n } from "../../i18n";
import { isMacOS } from "../../lib/platform";
import {
  formatShortcutForDisplay,
  shortcutFromKeyboardEvent,
} from "../../lib/quickSearchShortcut";

interface QuickCaptureSettingsSectionProps {
  active: boolean;
  bridge: DesktopBridge;
  mock?: boolean;
  onClose: () => void;
}

const SELECTION_PRESET_SHORTCUTS = [
  "Alt+Shift+S",
  "Ctrl+Shift+S",
] as const;

function parseCustomExtensionIds(raw: string): string[] {
  return raw
    .split(/[\s,，;；]+/)
    .map((entry) => entry.trim())
    .filter(Boolean);
}

function normalizeProcessEntry(raw: string): string {
  return (raw.trim().split(/[/\\]/).pop() ?? "").trim().toLowerCase();
}

function arraysEqual(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((item, idx) => item === b[idx]);
}

/**
 * 「采集与集成」设置分区：
 * - 系统右键菜单卡片：Windows 资源管理器经典菜单开关与空白处右键控制；
 * - 浏览器右键剪藏卡片：Native Messaging 宿主注册、打开扩展目录与自定义扩展 ID；
 * - 全局划词添加卡片：划词触发模式、全局快捷键录制、受控剪贴板回退与排除应用列表；
 * - 三张卡片各自独立加载与报错，任一卡片异常均不遮挡其他卡片；
 * - 遵循晨雾 / 石墨规范，仅在状态徽标使用语义色，控件保持中性灰度。
 */
export function QuickCaptureSettingsSection({
  active,
  bridge,
  mock = false,
  onClose,
}: QuickCaptureSettingsSectionProps) {
  const { t } = useI18n();
  const macos = isMacOS();
  const [settings, setSettings] = useState<ContextMenuSettings | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [browserSettings, setBrowserSettings] =
    useState<BrowserBridgeSettings | null>(null);
  const [browserLoading, setBrowserLoading] = useState(false);
  const [browserSaving, setBrowserSaving] = useState(false);
  const [browserError, setBrowserError] = useState<string | null>(null);
  const [browserNotice, setBrowserNotice] = useState<string | null>(null);
  const [customIdsDraft, setCustomIdsDraft] = useState("");

  const [selectionSettings, setSelectionSettings] =
    useState<SelectionCaptureSettings | null>(null);
  const [selectionLoading, setSelectionLoading] = useState(false);
  const [selectionSaving, setSelectionSaving] = useState(false);
  const [selectionError, setSelectionError] = useState<string | null>(null);
  const [selectionNotice, setSelectionNotice] = useState<string | null>(null);
  const [selectionRecording, setSelectionRecording] = useState(false);
  const [excludedAppDraft, setExcludedAppDraft] = useState("");

  const requestRef = useRef(0);

  const loadSettings = useCallback(async () => {
    const reqId = ++requestRef.current;
    setLoading(true);
    setBrowserLoading(true);
    setSelectionLoading(true);
    setError(null);
    setBrowserError(null);
    setSelectionError(null);

    const contextPromise = bridge
      .getContextMenuSettings()
      .then((next) => {
        if (reqId === requestRef.current) {
          setSettings(next);
        }
      })
      .catch((err) => {
        if (reqId === requestRef.current) {
          setError(
            describeError(
              err,
              translate("settings.quickCapture.contextMenu.loadError"),
            ),
          );
        }
      })
      .finally(() => {
        if (reqId === requestRef.current) {
          setLoading(false);
        }
      });

    const browserPromise = bridge
      .getBrowserBridgeSettings()
      .then((next) => {
        if (reqId === requestRef.current) {
          setBrowserSettings(next);
          setCustomIdsDraft(next.customExtensionIds.join(", "));
        }
      })
      .catch((err) => {
        if (reqId === requestRef.current) {
          setBrowserError(
            describeError(
              err,
              translate("settings.quickCapture.browser.loadError"),
            ),
          );
        }
      })
      .finally(() => {
        if (reqId === requestRef.current) {
          setBrowserLoading(false);
        }
      });

    const selectionPromise = bridge
      .getSelectionCaptureSettings()
      .then((next) => {
        if (reqId === requestRef.current) {
          setSelectionSettings(next);
        }
      })
      .catch((err) => {
        if (reqId === requestRef.current) {
          setSelectionError(
            describeError(
              err,
              translate("settings.quickCapture.selection.loadError"),
            ),
          );
        }
      })
      .finally(() => {
        if (reqId === requestRef.current) {
          setSelectionLoading(false);
        }
      });

    await Promise.all([contextPromise, browserPromise, selectionPromise]);
  }, [bridge]);

  useEffect(() => {
    if (!active) {
      setSelectionRecording(false);
      return;
    }
    setNotice(null);
    setBrowserNotice(null);
    setSelectionNotice(null);
    void loadSettings();
  }, [active, loadSettings]);

  useEffect(() => {
    if (!active || bridge.info.runtime !== "tauri") {
      return;
    }
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void import("@tauri-apps/api/event")
      .then(async ({ listen }) => {
        if (disposed) {
          return;
        }
        const stop = await listen<SelectionCaptureSettings>(
          "selection-capture:settings-changed",
          (event) => {
            if (!disposed && event.payload) {
              setSelectionSettings(event.payload);
            }
          },
        );
        if (disposed) {
          stop();
          return;
        }
        unlisten = stop;
      })
      .catch(() => {
        // 非 Tauri 运行时忽略。
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [active, bridge.info.runtime]);

  const applyPatch = useCallback(
    async (input: ContextMenuSettingsInput, successText: string) => {
      setSaving(true);
      setError(null);
      setNotice(null);
      try {
        const updated = await bridge.updateContextMenuSettings(input);
        setSettings(updated);
        setNotice(successText);
      } catch (err) {
        setError(
          describeError(
            err,
            translate("settings.quickCapture.contextMenu.saveError"),
          ),
        );
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  const applyBrowserPatch = useCallback(
    async (input: BrowserBridgeSettingsInput, successText: string) => {
      setBrowserSaving(true);
      setBrowserError(null);
      setBrowserNotice(null);
      try {
        const updated = await bridge.updateBrowserBridgeSettings(input);
        setBrowserSettings(updated);
        setCustomIdsDraft(updated.customExtensionIds.join(", "));
        setBrowserNotice(successText);
      } catch (err) {
        setBrowserError(
          describeError(
            err,
            translate("settings.quickCapture.browser.saveError"),
          ),
        );
      } finally {
        setBrowserSaving(false);
      }
    },
    [bridge],
  );

  const applySelectionPatch = useCallback(
    async (input: SelectionCaptureSettingsInput, successText: string) => {
      setSelectionSaving(true);
      setSelectionError(null);
      setSelectionNotice(null);
      try {
        const updated = await bridge.updateSelectionCaptureSettings(input);
        setSelectionSettings(updated);
        setSelectionNotice(successText);
        return true;
      } catch (err) {
        setSelectionError(
          describeError(
            err,
            translate("settings.quickCapture.selection.saveError"),
          ),
        );
        return false;
      } finally {
        setSelectionSaving(false);
      }
    },
    [bridge],
  );

  useEffect(() => {
    if (!selectionRecording) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        setSelectionRecording(false);
        return;
      }
      const captured = shortcutFromKeyboardEvent(event);
      if (captured === null) {
        return;
      }
      setSelectionRecording(false);
      if (!captured.ok) {
        setSelectionError(captured.error);
        return;
      }
      void applySelectionPatch(
        { hotkey: captured.shortcut },
        translate("settings.quickCapture.selection.hotkeyUpdated", {
          shortcut: formatShortcutForDisplay(captured.shortcut),
        }),
      );
    };
    window.addEventListener("keydown", handleKeyDown, true);
    return () => {
      window.removeEventListener("keydown", handleKeyDown, true);
    };
  }, [applySelectionPatch, selectionRecording]);

  const handleOpenExtensionFolder = useCallback(async () => {
    setBrowserError(null);
    setBrowserNotice(null);
    try {
      await bridge.openBrowserExtensionFolder();
    } catch (err) {
      setBrowserError(
        describeError(
          err,
          translate("settings.quickCapture.browser.openFolderError"),
        ),
      );
    }
  }, [bridge]);

  const needsAccessibility = Boolean(
    active &&
      selectionSettings?.accessibilityRequired &&
      !selectionSettings?.accessibilityGranted,
  );

  useEffect(() => {
    if (!needsAccessibility) {
      return;
    }
    const timer = window.setInterval(() => {
      void bridge
        .getSelectionCaptureSettings()
        .then((next) => {
          setSelectionSettings(next);
        })
        .catch(() => {
          // 轮询期间静默忽略瞬时读取异常。
        });
    }, 2000);
    return () => {
      window.clearInterval(timer);
    };
  }, [bridge, needsAccessibility]);

  const handleOpenAccessibilitySettings = useCallback(async () => {
    setSelectionError(null);
    setSelectionNotice(null);
    try {
      await bridge.openSelectionAccessibilitySettings();
    } catch (err) {
      setSelectionError(
        describeError(
          err,
          translate("settings.quickCapture.selection.openAccessibilityError"),
        ),
      );
    }
  }, [bridge]);

  const handleAddExcludedApp = useCallback(async () => {
    if (!selectionSettings) {
      return;
    }
    const clean = normalizeProcessEntry(excludedAppDraft);
    if (!clean) {
      setSelectionError(
        translate("settings.quickCapture.selection.excludedEmpty"),
      );
      return;
    }
    if (selectionSettings.excludedApps.includes(clean)) {
      setExcludedAppDraft("");
      setSelectionNotice(
        translate("settings.quickCapture.selection.excludedExists", {
          app: clean,
        }),
      );
      return;
    }
    const ok = await applySelectionPatch(
      { excludedApps: [...selectionSettings.excludedApps, clean] },
      translate("settings.quickCapture.selection.excludedAdded", {
        app: clean,
      }),
    );
    if (ok) {
      setExcludedAppDraft("");
    }
  }, [applySelectionPatch, excludedAppDraft, selectionSettings]);

  if (!active) {
    return null;
  }

  const fullyRegistered = Boolean(
    settings &&
      settings.registered &&
      (!settings.includeBackground || settings.backgroundRegistered),
  );

  const badgeText = !settings
    ? t("common.loading")
    : !settings.supported
      ? t("common.unsupportedPlatform")
      : settings.errorMessage
        ? t("settings.quickCapture.badge.syncError")
        : settings.skippedInDev && !fullyRegistered
          ? t("settings.quickCapture.badge.skippedInDev")
          : settings.enabled && fullyRegistered
            ? t("common.enabled")
            : settings.enabled && mock
              ? t("common.previewMode")
              : settings.enabled && !fullyRegistered
                ? t("settings.quickCapture.badge.unregistered")
                : t("common.disabled");

  const badgeAvailable = Boolean(
    settings?.supported &&
      !settings?.errorMessage &&
      settings?.enabled &&
      fullyRegistered,
  );

  const browserBadgeText = !browserSettings
    ? t("common.loading")
    : !browserSettings.supported
      ? t("common.unsupportedPlatform")
      : browserSettings.errorMessage
        ? t("settings.quickCapture.badge.syncError")
        : !browserSettings.cliAvailable
          ? t("settings.quickCapture.badge.missingHost")
          : browserSettings.skippedInDev && !browserSettings.registered
            ? t("settings.quickCapture.badge.skippedInDev")
            : browserSettings.enabled && browserSettings.registered
              ? t("common.enabled")
              : browserSettings.enabled && mock
                ? t("common.previewMode")
                : browserSettings.enabled && !browserSettings.registered
                  ? t("settings.quickCapture.badge.unregistered")
                  : t("common.disabled");

  const browserBadgeAvailable = Boolean(
    browserSettings?.supported &&
      !browserSettings?.errorMessage &&
      browserSettings?.cliAvailable &&
      browserSettings?.enabled &&
      browserSettings?.registered,
  );

  const selectionBadgeText = !selectionSettings
    ? t("common.loading")
    : !selectionSettings.supported
      ? t("common.unsupportedPlatform")
      : selectionSettings.errorMessage
        ? t("settings.quickCapture.badge.syncError")
        : selectionSettings.accessibilityRequired &&
            !selectionSettings.accessibilityGranted
          ? t("settings.quickCapture.badge.awaitingAccessibility")
          : selectionSettings.hotkeyConflictMessage
            ? t("settings.quickCapture.badge.hotkeyConflict")
            : selectionSettings.skippedInDev && !selectionSettings.active
              ? t("settings.quickCapture.badge.skippedInDev")
              : selectionSettings.enabled && selectionSettings.active
                ? t("common.enabled")
                : selectionSettings.enabled && mock
                  ? t("common.previewMode")
                  : selectionSettings.enabled && !selectionSettings.active
                    ? t("settings.quickCapture.badge.inactive")
                    : t("common.disabled");

  const selectionBadgeAvailable = Boolean(
    selectionSettings?.supported &&
      !selectionSettings?.errorMessage &&
      !selectionSettings?.hotkeyConflictMessage &&
      selectionSettings?.enabled &&
      selectionSettings?.accessibilityGranted &&
      !selectionSettings?.skippedInDev &&
      selectionSettings?.active,
  );

  const isContextDefault = Boolean(
    settings &&
      settings.enabled &&
      settings.includeBackground &&
      (fullyRegistered || mock) &&
      !settings.errorMessage &&
      !settings.skippedInDev,
  );

  const isBrowserDefault = Boolean(
    !browserSettings ||
      !browserSettings.supported ||
      (browserSettings.enabled &&
        browserSettings.customExtensionIds.length === 0 &&
        (browserSettings.registered || mock) &&
        !browserSettings.errorMessage &&
        !browserSettings.skippedInDev),
  );

  const isSelectionDefault = Boolean(
    !selectionSettings ||
      !selectionSettings.supported ||
      (selectionSettings.enabled &&
        selectionSettings.triggerMode === "auto" &&
        selectionSettings.hotkey === selectionSettings.defaultHotkey &&
        selectionSettings.clipboardFallback &&
        selectionSettings.ignoreFullscreen &&
        selectionSettings.minChars === 1 &&
        selectionSettings.autoHideMs === 5000 &&
        arraysEqual(
          selectionSettings.excludedApps,
          selectionSettings.defaultExcludedApps,
        ) &&
        (selectionSettings.active ||
          (selectionSettings.accessibilityRequired &&
            !selectionSettings.accessibilityGranted) ||
          mock) &&
        !selectionSettings.errorMessage &&
        !selectionSettings.hotkeyConflictMessage &&
        !selectionSettings.skippedInDev),
  );

  const canResetAny = Boolean(
    (settings && settings.supported && !isContextDefault) ||
      (browserSettings && browserSettings.supported && !isBrowserDefault) ||
      (selectionSettings && selectionSettings.supported && !isSelectionDefault),
  );

  const handleResetDefaults = async () => {
    const tasks: Array<Promise<unknown>> = [];
    if (settings && settings.supported && !isContextDefault) {
      tasks.push(
        applyPatch(
          { enabled: true, includeBackground: true },
          translate("settings.quickCapture.contextMenu.resetNotice"),
        ),
      );
    }
    if (browserSettings && browserSettings.supported && !isBrowserDefault) {
      tasks.push(
        applyBrowserPatch(
          { enabled: true, customExtensionIds: [] },
          translate("settings.quickCapture.browser.resetNotice"),
        ),
      );
    }
    if (selectionSettings && selectionSettings.supported && !isSelectionDefault) {
      tasks.push(
        applySelectionPatch(
          {
            enabled: true,
            triggerMode: "auto",
            hotkey: selectionSettings.defaultHotkey,
            clipboardFallback: true,
            ignoreFullscreen: true,
            minChars: 1,
            autoHideMs: 5000,
            excludedApps: [...selectionSettings.defaultExcludedApps],
          },
          translate("settings.quickCapture.selection.resetNotice"),
        ),
      );
    }
    await Promise.all(tasks);
  };

  return (
    <div
      id="settings-panel-quick_capture"
      role="tabpanel"
      aria-labelledby="settings-tab-quick_capture"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.quickCapture.title")}</h3>
          <p>{t("settings.quickCapture.subtitle")}</p>
        </div>
      </div>

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          {t("settings.quickCapture.contextMenu.loading")}
        </p>
      ) : null}

      {settings ? (
        <div
          className="quick-search-settings-card"
          data-testid="context-menu-settings-card"
        >
          <div className="updater-card-header">
            <div className="updater-card-title">
              <strong>{t("settings.quickCapture.contextMenu.title")}</strong>
              <span className="updater-meta-line">
                {t("settings.quickCapture.contextMenu.desc")}
              </span>
            </div>
            <span
              className={`availability-badge${badgeAvailable ? " is-available" : ""}`}
              data-testid="context-menu-status-badge"
            >
              {badgeText}
            </span>
          </div>

          <label className="quick-search-toggle-row">
            <div>
              <strong>
                {t("settings.quickCapture.contextMenu.enableTitle")}
              </strong>
              <span>
                {macos
                  ? t("settings.quickCapture.contextMenu.enableDescMacos")
                  : t("settings.quickCapture.contextMenu.enableDescWindows")}
              </span>
            </div>
            <input
              type="checkbox"
              data-testid="context-menu-enabled"
              checked={settings.enabled}
              disabled={saving || !settings.supported}
              onChange={(event) =>
                void applyPatch(
                  { enabled: event.target.checked },
                  event.target.checked
                    ? translate("settings.quickCapture.contextMenu.enabledNotice")
                    : translate(
                        "settings.quickCapture.contextMenu.disabledNotice",
                      ),
                )
              }
            />
          </label>

          {!macos ? (
            <label className="quick-search-toggle-row">
              <div>
                <strong>
                  {t("settings.quickCapture.contextMenu.backgroundTitle")}
                </strong>
                <span>
                  {t("settings.quickCapture.contextMenu.backgroundDesc")}
                </span>
              </div>
              <input
                type="checkbox"
                data-testid="context-menu-include-background"
                checked={settings.includeBackground}
                disabled={saving || !settings.supported || !settings.enabled}
                onChange={(event) =>
                  void applyPatch(
                    { includeBackground: event.target.checked },
                    event.target.checked
                      ? translate(
                          "settings.quickCapture.contextMenu.backgroundEnabledNotice",
                        )
                      : translate(
                          "settings.quickCapture.contextMenu.backgroundDisabledNotice",
                        ),
                  )
                }
              />
            </label>
          ) : null}

          {settings.skippedInDev ? (
            <p className="settings-hint" data-testid="context-menu-dev-hint">
              {macos
                ? t("settings.quickCapture.contextMenu.devHintMacos")
                : t("settings.quickCapture.contextMenu.devHintWindows")}
            </p>
          ) : null}

          {settings.errorMessage ? (
            <p className="field-error" role="alert" data-testid="context-menu-error">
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
        </div>
      ) : error ? (
        <p className="field-error" role="alert">
          {error}
        </p>
      ) : null}

      <p className="settings-hint">
        {macos
          ? t("settings.quickCapture.contextMenu.hintMacos")
          : t("settings.quickCapture.contextMenu.hintWindows")}
      </p>

      {browserLoading && !browserSettings ? (
        <p className="settings-hint" role="status">
          {t("settings.quickCapture.browser.loading")}
        </p>
      ) : null}

      {browserSettings ? (
        <div
          className="quick-search-settings-card"
          data-testid="browser-bridge-settings-card"
        >
          <div className="updater-card-header">
            <div className="updater-card-title">
              <strong>{t("settings.quickCapture.browser.title")}</strong>
              <span className="updater-meta-line">
                {t("settings.quickCapture.browser.desc")}
              </span>
            </div>
            <span
              className={`availability-badge${browserBadgeAvailable ? " is-available" : ""}`}
              data-testid="browser-bridge-status-badge"
            >
              {browserBadgeText}
            </span>
          </div>

          <label className="quick-search-toggle-row">
            <div>
              <strong>{t("settings.quickCapture.browser.enableTitle")}</strong>
              <span>
                {macos
                  ? t("settings.quickCapture.browser.enableDescMacos")
                  : t("settings.quickCapture.browser.enableDescWindows")}
              </span>
            </div>
            <input
              type="checkbox"
              data-testid="browser-bridge-enabled"
              checked={browserSettings.enabled}
              disabled={browserSaving || !browserSettings.supported}
              onChange={(event) =>
                void applyBrowserPatch(
                  { enabled: event.target.checked },
                  event.target.checked
                    ? translate("settings.quickCapture.browser.enabledNotice")
                    : translate("settings.quickCapture.browser.disabledNotice"),
                )
              }
            />
          </label>

          <div className="quick-capture-action-row">
            <button
              type="button"
              className="ghost-button"
              data-testid="open-browser-extension-folder"
              disabled={browserSaving || !browserSettings.extensionDirAvailable}
              onClick={() => void handleOpenExtensionFolder()}
            >
              {t("settings.quickCapture.browser.openFolder")}
            </button>
            <span className="quick-capture-id-pill">
              <span>{t("settings.quickCapture.browser.builtinIdLabel")}</span>
              <code>{browserSettings.builtinExtensionId}</code>
            </span>
          </div>

          <label className="settings-field">
            <span>{t("settings.quickCapture.browser.customIdsLabel")}</span>
            <div className="quick-capture-custom-row">
              <input
                type="text"
                data-testid="browser-bridge-custom-ids"
                value={customIdsDraft}
                disabled={browserSaving || !browserSettings.supported}
                placeholder={t(
                  "settings.quickCapture.browser.customIdsPlaceholder",
                )}
                onChange={(event) => setCustomIdsDraft(event.target.value)}
              />
              <button
                type="button"
                className="ghost-button"
                data-testid="save-browser-custom-ids"
                disabled={browserSaving || !browserSettings.supported}
                onClick={() =>
                  void applyBrowserPatch(
                    {
                      customExtensionIds: parseCustomExtensionIds(customIdsDraft),
                    },
                    translate("settings.quickCapture.browser.savedIdsNotice"),
                  )
                }
              >
                {t("settings.quickCapture.browser.saveIds")}
              </button>
            </div>
          </label>

          {browserSettings.skippedInDev ? (
            <p className="settings-hint" data-testid="browser-bridge-dev-hint">
              {t("settings.quickCapture.browser.devHint")}
            </p>
          ) : null}

          {!browserSettings.cliAvailable ? (
            <p
              className="field-error"
              role="alert"
              data-testid="browser-bridge-missing-cli"
            >
              {t("settings.quickCapture.browser.missingCli")}
            </p>
          ) : null}

          {browserSettings.errorMessage ? (
            <p
              className="field-error"
              role="alert"
              data-testid="browser-bridge-error"
            >
              {browserSettings.errorMessage}
            </p>
          ) : null}

          {browserError ? (
            <p className="field-error" role="alert">
              {browserError}
            </p>
          ) : null}

          {browserNotice ? (
            <p className="settings-saved" role="status">
              {browserNotice}
            </p>
          ) : null}
        </div>
      ) : browserError ? (
        <p className="field-error" role="alert">
          {browserError}
        </p>
      ) : null}

      <p className="settings-hint">
        {macos
          ? t("settings.quickCapture.browser.hintMacos")
          : t("settings.quickCapture.browser.hintWindows")}
      </p>

      {selectionLoading && !selectionSettings ? (
        <p className="settings-hint" role="status">
          {t("settings.quickCapture.selection.loading")}
        </p>
      ) : null}

      {selectionSettings ? (
        <div
          className="quick-search-settings-card"
          data-testid="selection-capture-settings-card"
        >
          <div className="updater-card-header">
            <div className="updater-card-title">
              <strong>{t("settings.quickCapture.selection.title")}</strong>
              <span className="updater-meta-line">
                {t("settings.quickCapture.selection.desc")}
              </span>
            </div>
            <span
              className={`availability-badge${selectionBadgeAvailable ? " is-available" : ""}`}
              data-testid="selection-capture-status-badge"
            >
              {selectionBadgeText}
            </span>
          </div>

          <label className="quick-search-toggle-row">
            <div>
              <strong>
                {t("settings.quickCapture.selection.enableTitle")}
              </strong>
              <span>{t("settings.quickCapture.selection.enableDesc")}</span>
            </div>
            <input
              type="checkbox"
              data-testid="selection-capture-enabled"
              checked={selectionSettings.enabled}
              disabled={selectionSaving || !selectionSettings.supported}
              onChange={(event) =>
                void applySelectionPatch(
                  { enabled: event.target.checked },
                  event.target.checked
                    ? translate("settings.quickCapture.selection.enabledNotice")
                    : translate(
                        "settings.quickCapture.selection.disabledNotice",
                      ),
                )
              }
            />
          </label>

          {selectionSettings.accessibilityRequired &&
          !selectionSettings.accessibilityGranted ? (
            <div
              className="quick-capture-action-row"
              data-testid="selection-accessibility-prompt"
            >
              <button
                type="button"
                className="ghost-button"
                data-testid="open-selection-accessibility-settings"
                disabled={selectionSaving}
                onClick={() => void handleOpenAccessibilitySettings()}
              >
                {t("settings.quickCapture.selection.grantAccessibility")}
              </button>
              <span className="settings-hint">
                {t("settings.quickCapture.selection.accessibilityHint")}
              </span>
            </div>
          ) : null}

          <label className="settings-field">
            <span>{t("settings.quickCapture.selection.triggerModeLabel")}</span>
            <select
              className="quick-capture-select"
              data-testid="selection-capture-trigger-mode"
              value={selectionSettings.triggerMode}
              disabled={
                selectionSaving ||
                !selectionSettings.supported ||
                !selectionSettings.enabled
              }
              onChange={(event) =>
                void applySelectionPatch(
                  { triggerMode: event.target.value as SelectionTriggerMode },
                  translate(
                    "settings.quickCapture.selection.triggerModeUpdated",
                  ),
                )
              }
            >
              <option value="auto">
                {t("settings.quickCapture.selection.triggerAuto")}
              </option>
              <option value="modifier_alt">
                {t("settings.quickCapture.selection.triggerAlt")}
              </option>
              <option value="hotkey_only">
                {t("settings.quickCapture.selection.triggerHotkeyOnly")}
              </option>
            </select>
          </label>

          <div className="filter-group">
            <span className="filter-group-label">
              {t("settings.quickCapture.selection.hotkeyLabel")}
            </span>
            <div className="quick-search-hotkey-row">
              <button
                type="button"
                className={`quick-search-recorder${selectionRecording ? " is-recording" : ""}`}
                data-testid="selection-capture-recorder"
                disabled={
                  selectionSaving ||
                  !selectionSettings.supported ||
                  !selectionSettings.enabled
                }
                aria-pressed={selectionRecording}
                onClick={() => {
                  setSelectionError(null);
                  setSelectionNotice(null);
                  setSelectionRecording((prev) => !prev);
                }}
              >
                {selectionRecording
                  ? t("settings.quickCapture.selection.recordingPrompt")
                  : formatShortcutForDisplay(selectionSettings.hotkey)}
              </button>
              <button
                type="button"
                className="ghost-button compact-btn"
                disabled={
                  selectionSaving ||
                  !selectionSettings.supported ||
                  !selectionSettings.enabled
                }
                onClick={() => {
                  setSelectionError(null);
                  setSelectionNotice(null);
                  setSelectionRecording((prev) => !prev);
                }}
              >
                {selectionRecording
                  ? t("settings.quickCapture.selection.cancelRecord")
                  : t("settings.quickCapture.selection.changeHotkey")}
              </button>
            </div>
            <div
              className="quick-search-presets"
              aria-label={t("settings.quickCapture.selection.presetsAria")}
            >
              <span className="quick-search-preset-label">
                {t("settings.quickCapture.selection.presetsLabel")}
              </span>
              {SELECTION_PRESET_SHORTCUTS.map((preset) => {
                const displayLabel = formatShortcutForDisplay(preset);
                return (
                  <button
                    key={preset}
                    type="button"
                    className={`filter-pill${selectionSettings.hotkey === preset ? " is-active" : ""}`}
                    disabled={
                      selectionSaving ||
                      !selectionSettings.supported ||
                      !selectionSettings.enabled
                    }
                    onClick={() => {
                      setSelectionRecording(false);
                      void applySelectionPatch(
                        { hotkey: preset },
                        translate(
                          "settings.quickCapture.selection.hotkeySwitched",
                          { shortcut: displayLabel },
                        ),
                      );
                    }}
                  >
                    {displayLabel}
                  </button>
                );
              })}
            </div>
            {selectionSettings.hotkeyConflictMessage ? (
              <p
                className="field-error"
                role="alert"
                data-testid="selection-capture-hotkey-conflict"
              >
                {selectionSettings.hotkeyConflictMessage}
              </p>
            ) : null}
          </div>

          <label className="quick-search-toggle-row">
            <div>
              <strong>
                {t("settings.quickCapture.selection.clipboardTitle")}
              </strong>
              <span>
                {macos
                  ? t("settings.quickCapture.selection.clipboardDescMacos")
                  : t("settings.quickCapture.selection.clipboardDescWindows")}
              </span>
            </div>
            <input
              type="checkbox"
              data-testid="selection-capture-clipboard-fallback"
              checked={selectionSettings.clipboardFallback}
              disabled={selectionSaving || !selectionSettings.supported}
              onChange={(event) =>
                void applySelectionPatch(
                  { clipboardFallback: event.target.checked },
                  event.target.checked
                    ? translate(
                        "settings.quickCapture.selection.clipboardEnabledNotice",
                      )
                    : translate(
                        "settings.quickCapture.selection.clipboardDisabledNotice",
                      ),
                )
              }
            />
          </label>

          <label className="quick-search-toggle-row">
            <div>
              <strong>
                {t("settings.quickCapture.selection.fullscreenTitle")}
              </strong>
              <span>{t("settings.quickCapture.selection.fullscreenDesc")}</span>
            </div>
            <input
              type="checkbox"
              data-testid="selection-capture-ignore-fullscreen"
              checked={selectionSettings.ignoreFullscreen}
              disabled={selectionSaving || !selectionSettings.supported}
              onChange={(event) =>
                void applySelectionPatch(
                  { ignoreFullscreen: event.target.checked },
                  event.target.checked
                    ? translate(
                        "settings.quickCapture.selection.fullscreenEnabledNotice",
                      )
                    : translate(
                        "settings.quickCapture.selection.fullscreenDisabledNotice",
                      ),
                )
              }
            />
          </label>

          <div className="settings-field">
            <span>{t("settings.quickCapture.selection.excludedLabel")}</span>
            <div className="quick-capture-custom-row">
              <input
                type="text"
                data-testid="selection-capture-excluded-input"
                value={excludedAppDraft}
                disabled={selectionSaving || !selectionSettings.supported}
                placeholder={t(
                  "settings.quickCapture.selection.excludedPlaceholder",
                )}
                onChange={(event) => setExcludedAppDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    void handleAddExcludedApp();
                  }
                }}
              />
              <button
                type="button"
                className="ghost-button"
                data-testid="selection-capture-excluded-add"
                disabled={selectionSaving || !selectionSettings.supported}
                onClick={() => void handleAddExcludedApp()}
              >
                {t("settings.quickCapture.selection.excludedAdd")}
              </button>
            </div>
            {selectionSettings.excludedApps.length > 0 ? (
              <div
                className="quick-capture-chip-list"
                data-testid="selection-capture-excluded-list"
              >
                {selectionSettings.excludedApps.map((appName) => (
                  <span key={appName} className="quick-capture-chip">
                    <span>{appName}</span>
                    <button
                      type="button"
                      className="quick-capture-chip-remove"
                      aria-label={t(
                        "settings.quickCapture.selection.excludedRemoveAria",
                        { app: appName },
                      )}
                      disabled={selectionSaving || !selectionSettings.supported}
                      onClick={() =>
                        void applySelectionPatch(
                          {
                            excludedApps: selectionSettings.excludedApps.filter(
                              (entry) => entry !== appName,
                            ),
                          },
                          translate(
                            "settings.quickCapture.selection.excludedRemoved",
                            { app: appName },
                          ),
                        )
                      }
                    >
                      ×
                    </button>
                  </span>
                ))}
              </div>
            ) : null}
          </div>

          {selectionSettings.skippedInDev ? (
            <p className="settings-hint" data-testid="selection-capture-dev-hint">
              {t("settings.quickCapture.selection.devHint")}
            </p>
          ) : null}

          {selectionSettings.errorMessage ? (
            <p
              className="field-error"
              role="alert"
              data-testid="selection-capture-error"
            >
              {selectionSettings.errorMessage}
            </p>
          ) : null}

          {selectionError ? (
            <p className="field-error" role="alert">
              {selectionError}
            </p>
          ) : null}

          {selectionNotice ? (
            <p className="settings-saved" role="status">
              {selectionNotice}
            </p>
          ) : null}
        </div>
      ) : selectionError ? (
        <p className="field-error" role="alert">
          {selectionError}
        </p>
      ) : null}

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={
            saving || browserSaving || selectionSaving || !canResetAny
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
