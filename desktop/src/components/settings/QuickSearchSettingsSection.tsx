import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  QuickSearchSettings,
  QuickSearchSettingsInput,
} from "../../bridge/types";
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
        setError(describeError(err, "无法读取快捷搜索设置。"));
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
        setError(describeError(err, "保存快捷搜索设置失败。"));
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
        `已将全局快捷键更新为 ${formatShortcutForDisplay(captured.shortcut)}。`,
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
    ? "读取中"
    : !settings.enabled
      ? "已关闭"
      : settings.conflictMessage
        ? "快捷键冲突"
        : settings.registered
          ? "已生效"
          : mock
            ? "预览模式"
            : "未注册";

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
          <h3>快捷搜索</h3>
          <p>
            使用全局快捷键在屏幕中间偏上唤出悬浮搜索框，不打开主窗口即可实时检索本地内容与获取
            Agent 建议，按 ESC 关闭。
          </p>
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
          正在读取快捷搜索配置…
        </p>
      ) : null}

      {settings ? (
        <div className="quick-search-settings-card">
          <label className="quick-search-toggle-row">
            <div>
              <strong>启用全局快捷键唤出</strong>
              <span>
                {macos
                  ? "应用驻留顶部菜单栏时也能直接按快捷键打开搜索框"
                  : "应用驻留系统托盘时也能直接按快捷键打开搜索框"}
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
                    ? `已启用全局快捷键（${formatShortcutForDisplay(settings.shortcut)}）。`
                    : "已关闭全局快捷键。",
                )
              }
            />
          </label>

          <div className="filter-group">
            <span className="filter-group-label">唤出快捷键</span>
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
                  ? "请按下组合键（ESC 取消）…"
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
                {recording ? "取消录制" : "修改快捷键"}
              </button>
            </div>

            <div className="quick-search-presets" aria-label="常用快捷键预设">
              <span className="quick-search-preset-label">常用组合：</span>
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
                        `已切换为 ${displayLabel}。`,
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
              <strong>点击窗口外自动隐藏</strong>
              <span>切换到其他应用时自动收起搜索框；关闭后仅按 ESC 或再次按快捷键关闭</span>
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
                    ? "已开启失焦自动隐藏。"
                    : "已关闭失焦自动隐藏。",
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
        快捷键仅保存在当前电脑的桌面壳配置中，不随信息库同步。如果默认组合与其他启动器冲突，请选择其他
        {macos ? " Ctrl / Option / Cmd 组合键。" : " Ctrl / Alt 组合键。"}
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
              "已恢复默认快捷搜索设置。",
            );
          }}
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
