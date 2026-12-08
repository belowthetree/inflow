import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  WatchReconcileResult,
  WatchRuntimeStatus,
  WatchSettings,
} from "../bridge/types";

export interface UseWatchSettingsResult {
  settings: WatchSettings | null;
  status: WatchRuntimeStatus | null;
  loading: boolean;
  saving: boolean;
  reconciling: boolean;
  error: string | null;
  notice: string | null;
  refresh: () => Promise<void>;
  save: (next: WatchSettings) => Promise<boolean>;
  reconcileNow: () => Promise<WatchReconcileResult | null>;
  clearFeedback: () => void;
}

/**
 * 读取、保存外部监控与节能设置，并在分区打开时拉取实时电源档位与句柄状态。
 */
export function useWatchSettings(
  bridge: DesktopBridge,
  active: boolean,
): UseWatchSettingsResult {
  const [settings, setSettings] = useState<WatchSettings | null>(null);
  const [status, setStatus] = useState<WatchRuntimeStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [reconciling, setReconciling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const requestRef = useRef(0);

  const refresh = useCallback(async () => {
    const reqId = ++requestRef.current;
    setLoading(true);
    setError(null);
    try {
      const [nextSettings, nextStatus] = await Promise.all([
        bridge.getWatchSettings(),
        bridge.getWatchStatus(),
      ]);
      if (reqId === requestRef.current) {
        setSettings(nextSettings);
        setStatus(nextStatus);
      }
    } catch (err) {
      if (reqId === requestRef.current) {
        setError(describeError(err, "无法读取外部监控设置。"));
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
    void refresh();
  }, [active, refresh]);

  const save = useCallback(
    async (next: WatchSettings): Promise<boolean> => {
      setSaving(true);
      setError(null);
      setNotice(null);
      try {
        const saved = await bridge.updateWatchSettings(next);
        setSettings(saved);
        try {
          const updatedStatus = await bridge.getWatchStatus();
          setStatus(updatedStatus);
        } catch {
          // 保存已成功；状态刷新失败不覆盖已保存配置。
        }
        setNotice("已保存外部监控与节能设置并立即生效。");
        return true;
      } catch (err) {
        setError(describeError(err, "保存外部监控设置失败。"));
        return false;
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  const reconcileNow = useCallback(async (): Promise<WatchReconcileResult | null> => {
    setReconciling(true);
    setError(null);
    setNotice(null);
    try {
      const result = await bridge.reconcileWatchedNow();
      try {
        const updatedStatus = await bridge.getWatchStatus();
        setStatus(updatedStatus);
      } catch {
        // 对账结果优先展示。
      }
      const parts = [
        `已检查 ${result.checkedTargets} 个监控目标`,
        `触发 ${result.enqueuedFiles} 个文件 / ${result.enqueuedFolders} 个文件夹重新分析`,
        `${result.unchangedSkipped} 个无变化跳过`,
      ];
      if (result.missingDetected > 0) {
        parts.push(`${result.missingDetected} 个路径失效`);
      }
      if (result.cloudPlaceholdersSkipped > 0) {
        parts.push(`${result.cloudPlaceholdersSkipped} 个云端占位跳过`);
      }
      setNotice(`${parts.join("，")}。`);
      return result;
    } catch (err) {
      setError(describeError(err, "立即检查外部变动失败。"));
      return null;
    } finally {
      setReconciling(false);
    }
  }, [bridge]);

  const clearFeedback = useCallback(() => {
    setError(null);
    setNotice(null);
  }, []);

  return {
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
  };
}
