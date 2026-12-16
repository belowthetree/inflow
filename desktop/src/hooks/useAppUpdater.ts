import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  UpdateChannel,
  UpdateSettings,
  UpdateSettingsInput,
  UpdateStatus,
} from "../bridge/types";
import { t } from "../i18n";

const AUTO_CHECK_DELAY_MS = 15_000;
const STATUS_POLL_INTERVAL_MS = 500;

/** 把字节数格式化为人类可读体积（KB / MB / GB）。 */
export function formatUpdaterBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(0)} KB`;
  }
  return `${bytes} B`;
}

export interface AppUpdaterController {
  settings: UpdateSettings | null;
  status: UpdateStatus | null;
  loading: boolean;
  checking: boolean;
  saving: boolean;
  installing: boolean;
  error: string | null;
  hasVisibleUpdate: boolean;
  refresh: () => Promise<void>;
  checkNow: () => Promise<void>;
  updateSettings: (input: UpdateSettingsInput) => Promise<void>;
  setChannel: (channel: UpdateChannel) => Promise<void>;
  startDownload: () => Promise<void>;
  cancelDownload: () => Promise<void>;
  skipCurrentRelease: () => Promise<void>;
  installAndRestart: () => Promise<void>;
  openReleasePage: (url?: string) => Promise<void>;
}

function isPollingState(state: UpdateStatus["state"] | undefined): boolean {
  return (
    state === "checking" ||
    state === "downloading" ||
    state === "verifying" ||
    state === "installing"
  );
}

/**
 * 主窗口与设置共享的 GitHub 自动更新控制器：
 * - 启动读取持久化设置与运行态快照；
 * - 非 mock 且开启自动检查时延迟 15 秒静默调用 `checkForUpdates(false)`（受后端 24 小时冷却约束）；
 * - 检查/下载/校验阶段以 500ms 轮询 `getUpdateStatus`，同时避免与 `App` 关闭设置后丢失下载进度。
 */
export function useAppUpdater(
  bridge: DesktopBridge,
  mock = false,
): AppUpdaterController {
  const [settings, setSettings] = useState<UpdateSettings | null>(null);
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [checking, setChecking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const mountedRef = useRef(true);
  const autoCheckedRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const refresh = useCallback(async () => {
    setError(null);
    try {
      const [nextSettings, nextStatus] = await Promise.all([
        bridge.getUpdateSettings(),
        bridge.getUpdateStatus(),
      ]);
      if (!mountedRef.current) {
        return;
      }
      setSettings(nextSettings);
      setStatus(nextStatus);
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err, t("hook.updater.loadFailed")));
      }
    } finally {
      if (mountedRef.current) {
        setLoading(false);
      }
    }
  }, [bridge]);

  useEffect(() => {
    autoCheckedRef.current = false;
    setLoading(true);
    void refresh();
  }, [refresh]);

  // 启动后延迟 15 秒静默检查（仅非 mock 且启用自动检查时执行一次）。
  useEffect(() => {
    if (mock || !settings?.autoCheck || autoCheckedRef.current) {
      return;
    }
    const timer = window.setTimeout(() => {
      if (!mountedRef.current || autoCheckedRef.current) {
        return;
      }
      autoCheckedRef.current = true;
      void bridge
        .checkForUpdates(false)
        .then(async (nextStatus) => {
          if (!mountedRef.current) {
            return;
          }
          setStatus(nextStatus);
          const nextSettings = await bridge.getUpdateSettings();
          if (mountedRef.current) {
            setSettings(nextSettings);
          }
        })
        .catch(() => {
          // 后台静默检查不弹出全局干扰提示。
        });
    }, AUTO_CHECK_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [bridge, mock, settings?.autoCheck]);

  // 检查、下载、校验与安装过渡态时按 500ms 轮询状态。
  const polling = isPollingState(status?.state);
  useEffect(() => {
    if (!polling) {
      return;
    }
    const timer = window.setInterval(() => {
      void bridge
        .getUpdateStatus()
        .then((nextStatus) => {
          if (mountedRef.current) {
            setStatus(nextStatus);
          }
        })
        .catch(() => {
          // 忽略单次瞬时轮询抖动。
        });
    }, STATUS_POLL_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [bridge, polling]);

  const checkNow = useCallback(async () => {
    setChecking(true);
    setError(null);
    try {
      const nextStatus = await bridge.checkForUpdates(true);
      const nextSettings = await bridge.getUpdateSettings();
      if (!mountedRef.current) {
        return;
      }
      setStatus(nextStatus);
      setSettings(nextSettings);
      if (
        nextStatus.state === "error" &&
        !nextStatus.errorCode &&
        nextStatus.errorMessage
      ) {
        setError(nextStatus.errorMessage);
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err, t("hook.updater.checkFailed")));
      }
    } finally {
      if (mountedRef.current) {
        setChecking(false);
      }
    }
  }, [bridge]);

  const updateSettings = useCallback(
    async (input: UpdateSettingsInput) => {
      setSaving(true);
      setError(null);
      try {
        const nextSettings = await bridge.updateUpdateSettings(input);
        const nextStatus = await bridge.getUpdateStatus();
        if (!mountedRef.current) {
          return;
        }
        setSettings(nextSettings);
        setStatus(nextStatus);
      } catch (err) {
        if (mountedRef.current) {
          setError(describeError(err, t("hook.updater.saveFailed")));
        }
      } finally {
        if (mountedRef.current) {
          setSaving(false);
        }
      }
    },
    [bridge],
  );

  const setChannel = useCallback(
    async (channel: UpdateChannel) => {
      setSaving(true);
      setError(null);
      try {
        const nextSettings = await bridge.updateUpdateSettings({ channel });
        if (!mountedRef.current) {
          return;
        }
        setSettings(nextSettings);
      } catch (err) {
        if (mountedRef.current) {
          setError(describeError(err, t("hook.updater.channelFailed")));
        }
        return;
      } finally {
        if (mountedRef.current) {
          setSaving(false);
        }
      }
      await checkNow();
    },
    [bridge, checkNow],
  );

  const startDownload = useCallback(async () => {
    setError(null);
    try {
      const nextStatus = await bridge.downloadUpdate();
      if (mountedRef.current) {
        setStatus(nextStatus);
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err, t("hook.updater.downloadFailed")));
      }
    }
  }, [bridge]);

  const cancelDownload = useCallback(async () => {
    setError(null);
    try {
      const nextStatus = await bridge.cancelUpdateDownload();
      if (mountedRef.current) {
        setStatus(nextStatus);
      }
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err, t("hook.updater.cancelDownloadFailed")));
      }
    }
  }, [bridge]);

  const skipCurrentRelease = useCallback(async () => {
    const version = status?.release?.version;
    if (!version) {
      return;
    }
    await updateSettings({ skippedVersion: version });
  }, [status?.release?.version, updateSettings]);

  const installAndRestart = useCallback(async () => {
    setInstalling(true);
    setError(null);
    try {
      await bridge.installUpdateAndRestart();
    } catch (err) {
      if (mountedRef.current) {
        setError(describeError(err, t("hook.updater.installFailed")));
        setInstalling(false);
      }
    }
  }, [bridge]);

  const openReleasePage = useCallback(
    async (url?: string) => {
      const target =
        url ??
        status?.release?.releaseUrl ??
        "https://github.com/belowthetree/inflow/releases";
      setError(null);
      try {
        await bridge.openUpdateReleasePage(target);
      } catch (err) {
        if (mountedRef.current) {
          setError(describeError(err, t("hook.updater.openReleaseFailed")));
        }
      }
    },
    [bridge, status?.release?.releaseUrl],
  );

  const hasVisibleUpdate = useMemo(() => {
    if (!status?.release) {
      return false;
    }
    const activeState =
      status.state === "available" ||
      status.state === "downloading" ||
      status.state === "verifying" ||
      status.state === "ready_to_install";
    if (!activeState) {
      return false;
    }
    return status.release.version !== settings?.skippedVersion;
  }, [settings?.skippedVersion, status]);

  return {
    settings,
    status,
    loading,
    checking: checking || status?.state === "checking",
    saving,
    installing: installing || status?.state === "installing",
    error: error ?? (status?.state === "error" ? status.errorMessage : null),
    hasVisibleUpdate,
    refresh,
    checkNow,
    updateSettings,
    setChannel,
    startDownload,
    cancelDownload,
    skipCurrentRelease,
    installAndRestart,
    openReleasePage,
  };
}
