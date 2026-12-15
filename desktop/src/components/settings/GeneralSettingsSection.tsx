import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type { AutostartSettings } from "../../bridge/types";
import type { AppUpdaterController } from "../../hooks/useAppUpdater";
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
 * - 控制是否随 Windows 登录自动启动信息流（默认开启）；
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
  const [settings, setSettings] = useState<AutostartSettings | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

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
        setError(describeError(err, "无法读取开机自动启动设置。"));
      }
    } finally {
      if (reqId === requestRef.current) {
        setLoading(false);
      }
    }
  }, [bridge]);

  useEffect(() => {
    if (!active) {
      return;
    }
    setNotice(null);
    void loadSettings();
  }, [active, loadSettings]);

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
        setError(describeError(err, "保存开机自动启动设置失败。"));
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  if (!active) {
    return null;
  }

  const badgeText = !settings
    ? "读取中"
    : !settings.supported
      ? "当前平台不支持"
      : settings.errorMessage
        ? "同步异常"
        : settings.enabled && settings.registered
          ? "已开启"
          : settings.enabled && mock
            ? "预览模式"
            : settings.enabled && !settings.registered
              ? "未注册"
              : "已关闭";

  const badgeAvailable = Boolean(
    settings?.supported &&
      !settings?.errorMessage &&
      settings?.enabled &&
      settings?.registered,
  );

  const isDefault = Boolean(
    settings &&
      settings.enabled &&
      (settings.registered || mock) &&
      !settings.errorMessage,
  );

  return (
    <div
      id="settings-panel-general"
      role="tabpanel"
      aria-labelledby="settings-tab-general"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>常规</h3>
          <p>
            管理信息流的桌面启动方式与默认驻留行为。
          </p>
        </div>
        <span
          className={`availability-badge${badgeAvailable ? " is-available" : ""}`}
          data-testid="autostart-status-badge"
        >
          {badgeText}
        </span>
      </div>

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          正在读取常规设置…
        </p>
      ) : null}

      {settings ? (
        <div className="quick-search-settings-card">
          <label className="quick-search-toggle-row">
            <div>
              <strong>开机自动启动</strong>
              <span>
                {macos
                  ? "登录 macOS 后自动静默启动，仅驻留顶部菜单栏与桌面悬浮球，默认开启"
                  : "登录 Windows 系统后自动静默启动，仅驻留系统托盘与桌面悬浮球，默认开启"}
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
                    ? "已开启开机自动启动。"
                    : "已关闭开机自动启动。",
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
          ? "开启后会在当前 macOS 用户的登录启动项（LaunchAgents）中注册信息流，仅影响当前电脑，不随信息库同步。"
          : "开启后会在当前 Windows 用户的登录启动项中注册信息流，仅影响当前电脑，不随信息库同步。"}
      </p>

      {updater ? (
        <UpdateSettingsCard updater={updater} agentBusy={agentBusy} mock={mock} />
      ) : null}

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={saving || !settings || !settings.supported || isDefault}
          onClick={() =>
            void applyEnabled(true, "已恢复默认常规设置。")
          }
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
