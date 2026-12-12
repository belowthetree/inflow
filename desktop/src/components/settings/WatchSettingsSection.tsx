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
    ? "读取中"
    : !status.enabled
      ? "已关闭"
      : `${POWER_PROFILE_LABELS[status.powerProfile]}${
          status.batteryPercent !== undefined
            ? ` · ${status.batteryPercent}%`
            : ""
        }${status.energySaver ? "（系统省电）" : ""}`;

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
          <h3>监控与节能</h3>
          <p>
            基于操作系统底层文件系统事件（非定时轮询）自动感知外部文件与文件夹变动，并在电池或系统省电模式下自动降频、延后重型解析与启用
            EcoQoS。
          </p>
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
          正在读取外部监控配置…
        </p>
      ) : null}

      {status ? (
        <div className="watch-telemetry-grid" data-testid="watch-telemetry">
          <div className="watch-telemetry-cell">
            <span>监控引擎</span>
            <strong>
              {status.running ? "运行中" : mock ? "预览模式" : "待机"}
            </strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>OS 监听句柄</span>
            <strong>{status.osHandleCount} / 64</strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>活跃目标</span>
            <strong>{status.activeTargets}</strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>省电延后 / 节流</span>
            <strong>
              {status.deferredTargets} / {status.throttledTargets}
            </strong>
          </div>
          <div className="watch-telemetry-cell">
            <span>失效 / 云端占位</span>
            <strong>
              {status.missingTargets} / {status.cloudPlaceholderTargets}
            </strong>
          </div>
        </div>
      ) : null}

      <div className="watch-settings-card">
        <label className="quick-search-toggle-row">
          <div>
            <strong>启用外部文件与文件夹监控</strong>
            <span>关闭后将释放全部操作系统目录监听句柄，零后台唤醒</span>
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
          <span className="filter-group-label">默认监控范围</span>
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
            <span>已收入文件夹（自动增量指纹比对与复用采样摘要）</span>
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
            <span>原址引用文件（不复制字节，原文件改动后自动重解析）</span>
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
            <span>
              受管复制文件的原路径（默认关闭以保持快照独立；也可在条目详情单独开启）
            </span>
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
            <span>允许监控网络共享盘 / UNC 路径（不推荐，可能增加网络 I/O）</span>
          </label>
        </div>

        <div className="watch-fields-grid">
          <label className="settings-field">
            <span>电源与节能策略</span>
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
            <span>防抖静默时间（秒，1–300）</span>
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
            <span>低电量暂停阈值（%，5–80）</span>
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
            <span>自动 AI 流水线门控</span>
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
          <span>
            使用电池时延后大文件（≥ 20 MiB）、3D 模型、PDF 与音视频重解析，插电后自动补跑
          </span>
        </label>

        <label className="settings-field">
          <span>附加忽略规则（逗号分隔，支持 `*` 通配符）</span>
          <input
            type="text"
            data-testid="watch-extra-ignore"
            placeholder="例如：*.bak, *.log, draft_*"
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

      <p className="settings-hint">
        外部文件被删除或移动时，InfoWorld 绝不会删除已入库条目或受管副本，仅标记为「路径失效」。OneDrive
        等云端占位文件不会触发自动下载。
      </p>

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          data-testid="watch-reconcile-now"
          disabled={reconciling || saving || !draft.enabled}
          onClick={() => void reconcileNow()}
        >
          {reconciling ? "正在检查…" : "立即检查全部变动"}
        </button>
        <div className="settings-actions-right">
          <button
            type="button"
            className="ghost-button"
            disabled={loading || saving}
            onClick={() => void refresh()}
          >
            刷新状态
          </button>
          <button
            type="submit"
            className="primary-button"
            data-testid="watch-save-button"
            disabled={saving || !dirty}
          >
            {saving ? "保存中…" : "保存设置"}
          </button>
          <button type="button" className="ghost-button" onClick={onClose}>
            完成
          </button>
        </div>
      </div>
    </form>
  );
}
