import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  WatchAutoPipelineMode,
  WatchPowerMode,
  WatchSettings,
} from "../../bridge/types";
import {
  DEFAULT_WATCH_SETTINGS,
  POWER_PROFILE_LABELS,
  WATCH_AUTO_PIPELINE_LABELS,
  WATCH_POWER_MODE_LABELS,
} from "../../bridge/types";
import { useWatchSettings } from "../../hooks/useWatchSettings";
import { useI18n } from "../../i18n";

interface WatchSettingsSectionProps {
  active: boolean;
  bridge: DesktopBridge;
  mock?: boolean;
  onClose: () => void;
}

const POWER_MODES: WatchPowerMode[] = ["auto", "eco", "ac_only", "performance"];
const AUTO_PIPELINE_MODES: WatchAutoPipelineMode[] = [
  "on_meaningful_change",
  "local_only",
  "always",
];

function parseIgnorePatterns(raw: string): string[] {
  return raw
    .split(/[\n,，]+/)
    .map((part) => part.trim())
    .filter(Boolean);
}

function isWatchSettingsDirty(
  draft: WatchSettings,
  ignoreText: string,
  baseline: WatchSettings | null,
): boolean {
  if (!baseline) {
    return false;
  }
  if (
    draft.enabled !== baseline.enabled ||
    draft.watchFolders !== baseline.watchFolders ||
    draft.watchReferenceFiles !== baseline.watchReferenceFiles ||
    draft.watchManagedFiles !== baseline.watchManagedFiles ||
    draft.powerMode !== baseline.powerMode ||
    draft.batteryPauseThresholdPercent !== baseline.batteryPauseThresholdPercent ||
    draft.deferHeavyOnBattery !== baseline.deferHeavyOnBattery ||
    draft.debounceSeconds !== baseline.debounceSeconds ||
    draft.autoPipelineMode !== baseline.autoPipelineMode ||
    draft.watchNetworkDrives !== baseline.watchNetworkDrives
  ) {
    return true;
  }
  const patterns = parseIgnorePatterns(ignoreText);
  return (
    patterns.length !== baseline.extraIgnorePatterns.length ||
    patterns.some((pattern, index) => pattern !== baseline.extraIgnorePatterns[index])
  );
}

/**
 * 「监控与节能」设置分区：
 * - 实时展示电源档位、OS 监听句柄数与各状态监控目标计数；
 * - 配置监控范围（文件夹 / 原址引用 / 受管文件原路径）、电源策略、防抖静默时间、
 *   AI 流水线自动触发门控与自定义忽略规则；
 * - 提供「立即检查全部变动」显式对账入口。
 */
export function WatchSettingsSection({
  active,
  bridge,
  mock = false,
  onClose,
}: WatchSettingsSectionProps) {
  const { t } = useI18n();
  const {
    settings,
    status,
    loading,
    saving,
    reconciling,
    error,
    notice,
    refresh,
    save,
    reconcileNow,
    clearFeedback,
  } = useWatchSettings(bridge, active);

  const [draft, setDraft] = useState<WatchSettings>({
    ...DEFAULT_WATCH_SETTINGS,
  });
  const [ignoreText, setIgnoreText] = useState("");

  useEffect(() => {
    if (settings) {
      setDraft({
        ...settings,
        extraIgnorePatterns: [...settings.extraIgnorePatterns],
      });
      setIgnoreText(settings.extraIgnorePatterns.join(", "));
    }
  }, [settings]);

  if (!active) {
    return null;
  }

  const dirty = isWatchSettingsDirty(draft, ignoreText, settings);

  const updateDraft = <K extends keyof WatchSettings>(
    key: K,
    value: WatchSettings[K],
  ) => {
    clearFeedback();
    setDraft((prev) => ({ ...prev, [key]: value }));
  };

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (!dirty || saving) {
      return;
    }
    const next: WatchSettings = {
      ...draft,
      extraIgnorePatterns: parseIgnorePatterns(ignoreText),
    };
    await save(next);
  };

  const powerBadgeLabel = !status
    ? t("common.loading")
    : !status.enabled
      ? t("common.disabled")
      : `${POWER_PROFILE_LABELS[status.powerProfile]}${
          status.batteryPercent !== undefined
            ? ` · ${status.batteryPercent}%`
            : ""
        }${status.energySaver ? t("settings.watch.energySaverSuffix") : ""}`;

  const badgeActive = Boolean(
    status?.enabled && status.powerProfile !== "eco_saver",
  );

  return (
    <form
      id="settings-panel-watch"
      role="tabpanel"
      aria-labelledby="settings-tab-watch"
      className="settings-panel"
      onSubmit={(event) => void handleSubmit(event)}
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.watch.title")}</h3>
          <p>{t("settings.watch.subtitle")}</p>
        </div>
        <span
          className={`availability-badge${badgeActive ? " is-available" : ""}`}
          data-testid="watch-power-badge"
        >
          {powerBadgeLabel}
        </span>
      </div>

      {loading && !settings ? (
        <p className="settings-hint" role="status">
          {t("settings.watch.loading")}
        </p>
      ) : null}

      {status ? (
        <div className="watch-telemetry-grid" data-testid="watch-telemetry">
          <div className="watch-telemetry-cell">
            <span>{t("settings.watch.telemetry.engine")}</span>
            <strong>
              {status.running
                ? t("settings.watch.telemetry.running")
                : mock
                  ? t("common.previewMode")
                  : t("settings.watch.telemetry.standby")}
            </strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>{t("settings.watch.telemetry.handles")}</span>
            <strong>{status.osHandleCount} / 64</strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>{t("settings.watch.telemetry.activeTargets")}</span>
            <strong>{status.activeTargets}</strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>{t("settings.watch.telemetry.deferredThrottled")}</span>
            <strong>
              {status.deferredTargets} / {status.throttledTargets}
            </strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>{t("settings.watch.telemetry.missingCloud")}</span>
            <strong>
              {status.missingTargets} / {status.cloudPlaceholderTargets}
            </strong>
          </div>
        </div>
      ) : null}

      <div className="watch-settings-card">
        <label className="quick-search-toggle-row">
          <div>
            <strong>{t("settings.watch.enableTitle")}</strong>
            <span>{t("settings.watch.enableDesc")}</span>
          </div>
          <input
            type="checkbox"
            data-testid="watch-enabled"
            checked={draft.enabled}
            disabled={saving}
            onChange={(event) => updateDraft("enabled", event.target.checked)}
          />
        </label>

        <div className="watch-scope-group">
          <span className="filter-group-label">
            {t("settings.watch.scopeLabel")}
          </span>
          <label className="watch-check-row">
            <input
              type="checkbox"
              data-testid="watch-folders"
              checked={draft.watchFolders}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft("watchFolders", event.target.checked)
              }
            />
            <span>{t("settings.watch.scopeFolders")}</span>
          </label>
          <label className="watch-check-row">
            <input
              type="checkbox"
              data-testid="watch-reference-files"
              checked={draft.watchReferenceFiles}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft("watchReferenceFiles", event.target.checked)
              }
            />
            <span>{t("settings.watch.scopeReferenceFiles")}</span>
          </label>
          <label className="watch-check-row">
            <input
              type="checkbox"
              data-testid="watch-managed-files"
              checked={draft.watchManagedFiles}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft("watchManagedFiles", event.target.checked)
              }
            />
            <span>{t("settings.watch.scopeManagedFiles")}</span>
          </label>
          <label className="watch-check-row">
            <input
              type="checkbox"
              data-testid="watch-network-drives"
              checked={draft.watchNetworkDrives}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft("watchNetworkDrives", event.target.checked)
              }
            />
            <span>{t("settings.watch.scopeNetworkDrives")}</span>
          </label>
        </div>

        <div className="watch-fields-grid">
          <label className="settings-field">
            <span>{t("settings.watch.powerModeLabel")}</span>
            <select
              data-testid="watch-power-mode"
              value={draft.powerMode}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft("powerMode", event.target.value as WatchPowerMode)
              }
            >
              {POWER_MODES.map((mode) => (
                <option key={mode} value={mode}>
                  {WATCH_POWER_MODE_LABELS[mode]}
                </option>
              ))}
            </select>
          </label>

          <label className="settings-field">
            <span>{t("settings.watch.debounceLabel")}</span>
            <input
              type="number"
              min={1}
              max={300}
              data-testid="watch-debounce-seconds"
              value={draft.debounceSeconds}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft(
                  "debounceSeconds",
                  Math.max(1, Math.min(300, Number(event.target.value) || 5)),
                )
              }
            />
          </label>

          <label className="settings-field">
            <span>{t("settings.watch.batteryThresholdLabel")}</span>
            <input
              type="number"
              min={5}
              max={80}
              data-testid="watch-battery-threshold"
              value={draft.batteryPauseThresholdPercent}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft(
                  "batteryPauseThresholdPercent",
                  Math.max(5, Math.min(80, Number(event.target.value) || 20)),
                )
              }
            />
          </label>

          <label className="settings-field">
            <span>{t("settings.watch.autoPipelineLabel")}</span>
            <select
              data-testid="watch-auto-pipeline-mode"
              value={draft.autoPipelineMode}
              disabled={saving || !draft.enabled}
              onChange={(event) =>
                updateDraft(
                  "autoPipelineMode",
                  event.target.value as WatchAutoPipelineMode,
                )
              }
            >
              {AUTO_PIPELINE_MODES.map((mode) => (
                <option key={mode} value={mode}>
                  {WATCH_AUTO_PIPELINE_LABELS[mode]}
                </option>
              ))}
            </select>
          </label>
        </div>

        <label className="watch-check-row">
          <input
            type="checkbox"
            data-testid="watch-defer-heavy"
            checked={draft.deferHeavyOnBattery}
            disabled={saving || !draft.enabled}
            onChange={(event) =>
              updateDraft("deferHeavyOnBattery", event.target.checked)
            }
          />
          <span>{t("settings.watch.deferHeavyLabel")}</span>
        </label>

        <label className="settings-field">
          <span>{t("settings.watch.extraIgnoreLabel")}</span>
          <input
            type="text"
            data-testid="watch-extra-ignore"
            placeholder={t("settings.watch.extraIgnorePlaceholder")}
            value={ignoreText}
            disabled={saving || !draft.enabled}
            onChange={(event) => {
              clearFeedback();
              setIgnoreText(event.target.value);
            }}
          />
        </label>
      </div>

      {error ? (
        <p className="field-error" role="alert">
          {error}
        </p>
      ) : null}

      {notice ? (
        <p className="settings-saved" role="status" data-testid="watch-notice">
          {notice}
        </p>
      ) : null}

      <p className="settings-hint">{t("settings.watch.hint")}</p>

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          data-testid="watch-reconcile-now"
          disabled={reconciling || saving || !draft.enabled}
          onClick={() => void reconcileNow()}
        >
          {reconciling
            ? t("settings.watch.reconciling")
            : t("settings.watch.reconcileNow")}
        </button>
        <div className="settings-actions-right">
          <button
            type="button"
            className="ghost-button"
            disabled={loading || saving}
            onClick={() => void refresh()}
          >
            {t("settings.watch.refreshStatus")}
          </button>
          <button
            type="submit"
            className="primary-button"
            data-testid="watch-save-button"
            disabled={saving || !dirty}
          >
            {saving ? t("settings.actions.saving") : t("settings.actions.save")}
          </button>
          <button type="button" className="ghost-button" onClick={onClose}>
            {t("common.done")}
          </button>
        </div>
      </div>
    </form>
  );
}
