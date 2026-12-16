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
          setError(describeError(err, "无法读取系统右键菜单设置。"));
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
          setBrowserError(describeError(err, "无法读取浏览器扩展桥接设置。"));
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
          setSelectionError(describeError(err, "无法读取全局划词设置。"));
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
        setError(describeError(err, "保存系统右键菜单设置失败。"));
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
        setBrowserError(describeError(err, "保存浏览器扩展桥接设置失败。"));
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
        setSelectionError(describeError(err, "保存全局划词设置失败。"));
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
        `已将划词快捷键更新为 ${formatShortcutForDisplay(captured.shortcut)}。`,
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
      setBrowserError(describeError(err, "无法打开浏览器扩展目录。"));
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
      setSelectionError(describeError(err, "无法打开系统辅助功能设置。"));
    }
  }, [bridge]);

  const handleAddExcludedApp = useCallback(async () => {
    if (!selectionSettings) {
      return;
    }
    const clean = normalizeProcessEntry(excludedAppDraft);
    if (!clean) {
      setSelectionError("请输入要排除的应用进程名称（如 wechat.exe）。");
      return;
    }
    if (selectionSettings.excludedApps.includes(clean)) {
      setExcludedAppDraft("");
      setSelectionNotice(`${clean} 已在排除列表中。`);
      return;
    }
    const ok = await applySelectionPatch(
      { excludedApps: [...selectionSettings.excludedApps, clean] },
      `已将 ${clean} 加入排除列表。`,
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
    ? "读取中"
    : !settings.supported
      ? "当前平台不支持"
      : settings.errorMessage
        ? "同步异常"
        : settings.skippedInDev && !fullyRegistered
          ? "开发模式已跳过"
          : settings.enabled && fullyRegistered
            ? "已开启"
            : settings.enabled && mock
              ? "预览模式"
              : settings.enabled && !fullyRegistered
                ? "未注册"
                : "已关闭";

  const badgeAvailable = Boolean(
    settings?.supported &&
      !settings?.errorMessage &&
      settings?.enabled &&
      fullyRegistered,
  );

  const browserBadgeText = !browserSettings
    ? "读取中"
    : !browserSettings.supported
      ? "当前平台不支持"
      : browserSettings.errorMessage
        ? "同步异常"
        : !browserSettings.cliAvailable
          ? "缺少宿主程序"
          : browserSettings.skippedInDev && !browserSettings.registered
            ? "开发模式已跳过"
            : browserSettings.enabled && browserSettings.registered
              ? "已开启"
              : browserSettings.enabled && mock
                ? "预览模式"
                : browserSettings.enabled && !browserSettings.registered
                  ? "未注册"
                  : "已关闭";

  const browserBadgeAvailable = Boolean(
    browserSettings?.supported &&
      !browserSettings?.errorMessage &&
      browserSettings?.cliAvailable &&
      browserSettings?.enabled &&
      browserSettings?.registered,
  );

  const selectionBadgeText = !selectionSettings
    ? "读取中"
    : !selectionSettings.supported
      ? "当前平台不支持"
      : selectionSettings.errorMessage
        ? "同步异常"
        : selectionSettings.accessibilityRequired &&
            !selectionSettings.accessibilityGranted
          ? "等待辅助功能权限"
          : selectionSettings.hotkeyConflictMessage
            ? "快捷键冲突"
            : selectionSettings.skippedInDev && !selectionSettings.active
              ? "开发模式已跳过"
              : selectionSettings.enabled && selectionSettings.active
                ? "已开启"
                : selectionSettings.enabled && mock
                  ? "预览模式"
                  : selectionSettings.enabled && !selectionSettings.active
                    ? "未激活"
                    : "已关闭";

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
          "已恢复默认系统右键菜单设置。",
        ),
      );
    }
    if (browserSettings && browserSettings.supported && !isBrowserDefault) {
      tasks.push(
        applyBrowserPatch(
          { enabled: true, customExtensionIds: [] },
          "已恢复默认浏览器扩展桥接设置。",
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
          "已恢复默认全局划词设置。",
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
          <h3>采集与集成</h3>
          <p>管理从系统资源管理器、浏览器与桌面全局快速收入信息的方式。</p>
        </div>
      </div>

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          正在读取系统右键菜单设置…
        </p>
      ) : null}

      {settings ? (
        <div
          className="quick-search-settings-card"
          data-testid="context-menu-settings-card"
        >
          <div className="updater-card-header">
            <div className="updater-card-title">
              <strong>系统右键菜单</strong>
              <span className="updater-meta-line">
                在文件与文件夹右键菜单中显示「添加到信息流」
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
              <strong>启用系统右键菜单</strong>
              <span>
                {macos
                  ? "在 ~/Library/Services/ 写入「添加到信息流.workflow」快速操作，单次接收全部选中文件或文件夹"
                  : "为单个或多选文件、文件夹添加右键快捷入口（默认开启，仅写入当前用户 HKCU 注册表）"}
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
                    ? "已启用系统右键菜单。"
                    : "已关闭系统右键菜单。",
                )
              }
            />
          </label>

          {!macos ? (
            <label className="quick-search-toggle-row">
              <div>
                <strong>包含文件夹空白处右键</strong>
                <span>
                  在打开的文件夹空白处右键可直接将当前目录加入信息流（默认开启）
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
                      ? "已开启文件夹空白处右键入口。"
                      : "已关闭文件夹空白处右键入口。",
                  )
                }
              />
            </label>
          ) : null}

          {settings.skippedInDev ? (
            <p className="settings-hint" data-testid="context-menu-dev-hint">
              {macos
                ? "当前处于开发模式，启动时会自动跳过写入 ~/Library/Services/ 快速操作以免覆盖本机已安装版本；手动切换开关会立即生效。"
                : "当前处于开发模式，启动时会自动跳过写入系统注册表以免覆盖本机已安装版本；手动切换开关会立即生效。"}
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
          ? "应用内置 macOS 系统服务（NSServices，右键 → 服务 → 添加到信息流，支持文件/文本/网址/PNG/TIFF）；开启上方开关可额外生成 Finder「快速操作」工作流。从 DMG 或 AppTranslocation 运行时请先拖入“应用程序”文件夹。"
          : "Windows 10 默认直接在一级右键菜单显示「添加到信息流」；Windows 11 在引入签名包身份前位于「显示更多选项」（Shift+F10）子菜单中，且经典多选单次上限为 15 项。"}
      </p>

      {browserLoading && !browserSettings ? (
        <p className="settings-hint" role="status">
          正在读取浏览器扩展桥接设置…
        </p>
      ) : null}

      {browserSettings ? (
        <div
          className="quick-search-settings-card"
          data-testid="browser-bridge-settings-card"
        >
          <div className="updater-card-header">
            <div className="updater-card-title">
              <strong>浏览器右键剪藏</strong>
              <span className="updater-meta-line">
                右键网页图片、选中文字或页面，通过 Native Messaging 快速收入信息流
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
              <strong>启用浏览器扩展桥接</strong>
              <span>
                {macos
                  ? "自动向 ~/Library/Application Support/ 写入 Chrome / Edge / Brave / Arc / Firefox 的原生宿主清单（默认开启）"
                  : "自动维护 Chrome / Edge / Brave / Firefox 的原生宿主清单与当前用户注册表（默认开启）"}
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
                    ? "已启用浏览器扩展桥接。"
                    : "已关闭浏览器扩展桥接。",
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
              打开扩展目录
            </button>
            <span className="quick-capture-id-pill">
              <span>内置扩展 ID</span>
              <code>{browserSettings.builtinExtensionId}</code>
            </span>
          </div>

          <label className="settings-field">
            <span>自定义 Chromium 扩展 ID（可选，多个以逗号或空格分隔）</span>
            <div className="quick-capture-custom-row">
              <input
                type="text"
                data-testid="browser-bridge-custom-ids"
                value={customIdsDraft}
                disabled={browserSaving || !browserSettings.supported}
                placeholder="例如：32 位本地调试扩展 ID"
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
                    "已更新浏览器扩展白名单。",
                  )
                }
              >
                保存扩展 ID
              </button>
            </div>
          </label>

          {browserSettings.skippedInDev ? (
            <p className="settings-hint" data-testid="browser-bridge-dev-hint">
              当前处于开发模式，启动时会自动跳过写入系统注册表以免覆盖本机已安装版本；手动切换或保存扩展 ID 会立即生效。
            </p>
          ) : null}

          {!browserSettings.cliAvailable ? (
            <p
              className="field-error"
              role="alert"
              data-testid="browser-bridge-missing-cli"
            >
              未检测到随应用分发的 inflow CLI 宿主程序，浏览器扩展将无法连接本地信息流。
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
          ? "安装扩展：在 Chrome / Edge / Brave / Arc 打开扩展管理页 → 开启「开发者模式」→ 点击「加载已解压的扩展程序」并选择打开的目录；Firefox 可在 about:debugging 加载 manifest.firefox.json。从 DMG 运行时请先拖入“应用程序”文件夹。"
          : "安装扩展：在 Chrome / Edge 打开扩展管理页 → 开启「开发者模式」→ 点击「加载已解压的扩展程序」并选择打开的目录。"}
      </p>

      {selectionLoading && !selectionSettings ? (
        <p className="settings-hint" role="status">
          正在读取全局划词设置…
        </p>
      ) : null}

      {selectionSettings ? (
        <div
          className="quick-search-settings-card"
          data-testid="selection-capture-settings-card"
        >
          <div className="updater-card-header">
            <div className="updater-card-title">
              <strong>全局划词添加</strong>
              <span className="updater-meta-line">
                选中任意应用文字后在光标附近弹出「添加为信息」，也可在托盘右键菜单随时开关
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
              <strong>启用全局划词添加</strong>
              <span>
                选中文本后弹出轻量化操作胶囊，全文仅暂存本地内存，确认后才入库（默认开启）
              </span>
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
                    ? "已启用全局划词添加。"
                    : "已关闭全局划词添加。",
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
                前往系统设置授权
              </button>
              <span className="settings-hint">
                macOS 需在「系统设置 → 隐私与安全性 → 辅助功能」勾选信息流后方可生效，授权后会自动激活。
              </span>
            </div>
          ) : null}

          <label className="settings-field">
            <span>触发方式</span>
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
                  "已更新划词触发方式。",
                )
              }
            >
              <option value="auto">自动弹出（拖拽或双三击）</option>
              <option value="modifier_alt">按住 Alt / Option 划词弹出</option>
              <option value="hotkey_only">仅使用全局快捷键</option>
            </select>
          </label>

          <div className="filter-group">
            <span className="filter-group-label">全局划词快捷键</span>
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
                  ? "按下新的快捷键（Esc 取消）…"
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
                {selectionRecording ? "取消录制" : "修改快捷键"}
              </button>
            </div>
            <div className="quick-search-presets" aria-label="常用划词快捷键预设">
              <span className="quick-search-preset-label">常用组合：</span>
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
                        `已切换划词快捷键为 ${displayLabel}。`,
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
              <strong>允许剪贴板受控回退</strong>
              <span>
                {macos
                  ? "覆盖无辅助树文本接口的应用（自动跳过终端与密码输入，绝不向 Terminal/iTerm2 等发送 Cmd+C，读取后还原原剪贴板并附加隐私标记）"
                  : "覆盖无辅助树文本接口的应用（自动跳过终端绝不发 Ctrl+C，读取后还原原剪贴板并屏蔽 Win+V 历史）"}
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
                    ? "已开启剪贴板受控回退。"
                    : "已关闭剪贴板受控回退（仅使用系统辅助树读取）。",
                )
              }
            />
          </label>

          <label className="quick-search-toggle-row">
            <div>
              <strong>全屏时自动抑制</strong>
              <span>全屏游戏、幻灯片演示或视频播放期间不弹出划词胶囊</span>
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
                    ? "已开启全屏自动抑制。"
                    : "已关闭全屏自动抑制。",
                )
              }
            />
          </label>

          <div className="settings-field">
            <span>排除应用列表（命中的进程与密码管理器不会触发划词）</span>
            <div className="quick-capture-custom-row">
              <input
                type="text"
                data-testid="selection-capture-excluded-input"
                value={excludedAppDraft}
                disabled={selectionSaving || !selectionSettings.supported}
                placeholder="例如：wechat.exe"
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
                添加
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
                      aria-label={`移除 ${appName}`}
                      disabled={selectionSaving || !selectionSettings.supported}
                      onClick={() =>
                        void applySelectionPatch(
                          {
                            excludedApps: selectionSettings.excludedApps.filter(
                              (entry) => entry !== appName,
                            ),
                          },
                          `已从排除列表移除 ${appName}。`,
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
              当前处于开发模式，启动时未挂载系统低级鼠标钩子；手动切换设置可立即生效，或点击托盘「划词添加」开启。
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
          恢复默认
        </button>
        <div className="settings-actions-right">
          <button type="button" className="primary-button" onClick={onClose}>
            完成
          </button>
        </div>
      </div>
    </div>
  );
}
