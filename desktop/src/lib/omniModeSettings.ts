import { useCallback, useSyncExternalStore } from "react";
import { t } from "../i18n";

/**
 * 统一输入台左侧 4 档开关偏好（纯界面偏好，仅写 localStorage，绝不提交给核心）。
 *
 * - `auto`：自动识别（默认，按类密码 → 纯链接 → 多行/长文 → 常规搜索顺序分流）；
 * - `search`：锁定仅检索与问 Agent；
 * - `capture_text`：锁定添加信息（文本 / 笔记 / 网页 / 文件）；
 * - `capture_secret`：锁定添加加密密码。
 *
 * 契约对齐 `iconSettings.ts`：
 * - 读取时绝不写入 `localStorage`；
 * - 首次无记录时返回 `auto`，一旦手动切换则记住上一次选择；
 * - 通过内存订阅 + `storage` 事件 + `BroadcastChannel` 在主窗口与快捷搜索浮窗间实时同步。
 */

export type OmniManualMode =
  | "auto"
  | "search"
  | "capture_text"
  | "capture_secret";

export const OMNI_MODE_STORAGE_KEY = "inflow.omni.mode";
const OMNI_MODE_BROADCAST_CHANNEL = "inflow.omni.mode";

export const DEFAULT_OMNI_MODE: OmniManualMode = "auto";

export const OMNI_MODES: ReadonlyArray<{
  value: OmniManualMode;
  label: string;
  shortLabel: string;
  hint: string;
}> = [
  {
    value: "auto",
    get label() {
      return t("omni.mode.auto.label");
    },
    get shortLabel() {
      return t("omni.mode.auto.short");
    },
    get hint() {
      return t("omni.mode.auto.hint");
    },
  },
  {
    value: "search",
    get label() {
      return t("omni.mode.search.label");
    },
    get shortLabel() {
      return t("omni.mode.search.short");
    },
    get hint() {
      return t("omni.mode.search.hint");
    },
  },
  {
    value: "capture_text",
    get label() {
      return t("omni.mode.capture_text.label");
    },
    get shortLabel() {
      return t("omni.mode.capture_text.short");
    },
    get hint() {
      return t("omni.mode.capture_text.hint");
    },
  },
  {
    value: "capture_secret",
    get label() {
      return t("omni.mode.capture_secret.label");
    },
    get shortLabel() {
      return t("omni.mode.capture_secret.short");
    },
    get hint() {
      return t("omni.mode.capture_secret.hint");
    },
  },
];

export function isOmniManualMode(value: unknown): value is OmniManualMode {
  return (
    typeof value === "string" &&
    OMNI_MODES.some((option) => option.value === value)
  );
}

function readRawStorage(): string | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage.getItem(OMNI_MODE_STORAGE_KEY);
  } catch {
    return null;
  }
}

function parseRawStorage(raw: string | null): OmniManualMode {
  if (!raw) {
    return DEFAULT_OMNI_MODE;
  }
  if (isOmniManualMode(raw)) {
    return raw;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (isOmniManualMode(parsed)) {
      return parsed;
    }
  } catch {
    // 忽略损坏的存储值，安全回退至自动识别。
  }
  return DEFAULT_OMNI_MODE;
}

let cachedRaw: string | null | undefined;
let cachedMode: OmniManualMode = DEFAULT_OMNI_MODE;
const listeners = new Set<() => void>();
let storageListenerAttached = false;
let broadcastChannel: BroadcastChannel | null = null;

function notifyListeners(): void {
  for (const listener of listeners) {
    listener();
  }
}

function handleExternalUpdate(): void {
  cachedRaw = undefined;
  notifyListeners();
}

function handleStorageEvent(event: StorageEvent): void {
  if (event.key === null || event.key === OMNI_MODE_STORAGE_KEY) {
    handleExternalUpdate();
  }
}

function ensureCrossWindowSync(): void {
  if (typeof window === "undefined") {
    return;
  }
  if (!storageListenerAttached) {
    window.addEventListener("storage", handleStorageEvent);
    storageListenerAttached = true;
  }
  if (!broadcastChannel && typeof BroadcastChannel !== "undefined") {
    try {
      const channel = new BroadcastChannel(OMNI_MODE_BROADCAST_CHANNEL);
      channel.onmessage = () => handleExternalUpdate();
      broadcastChannel = channel;
    } catch {
      // 受限环境不支持 BroadcastChannel 时仅依赖 storage 事件。
    }
  }
}

function teardownCrossWindowSyncIfIdle(): void {
  if (listeners.size > 0 || typeof window === "undefined") {
    return;
  }
  if (storageListenerAttached) {
    window.removeEventListener("storage", handleStorageEvent);
    storageListenerAttached = false;
  }
  if (broadcastChannel) {
    try {
      broadcastChannel.close();
    } catch {
      // 忽略关闭异常。
    }
    broadcastChannel = null;
  }
}

function postCrossWindowNotice(): void {
  if (broadcastChannel) {
    try {
      broadcastChannel.postMessage("updated");
      return;
    } catch {
      // 通道异常时回退到临时发送。
    }
  }
  if (typeof BroadcastChannel !== "undefined") {
    try {
      const temp = new BroadcastChannel(OMNI_MODE_BROADCAST_CHANNEL);
      temp.postMessage("updated");
      temp.close();
    } catch {
      // 静默忽略。
    }
  }
}

/** 读取当前生效的输入台模式（只读，绝不写入 localStorage）。 */
export function getStoredOmniMode(): OmniManualMode {
  const raw = readRawStorage();
  if (raw === cachedRaw) {
    return cachedMode;
  }
  const parsed = parseRawStorage(raw);
  cachedRaw = raw;
  cachedMode = parsed;
  return cachedMode;
}

/** 记住用户手动选择的档位，并实时同步给同一应用的所有窗口。 */
export function updateOmniMode(mode: OmniManualMode): OmniManualMode {
  const next = isOmniManualMode(mode) ? mode : DEFAULT_OMNI_MODE;
  cachedRaw = next;
  cachedMode = next;
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(OMNI_MODE_STORAGE_KEY, next);
    } catch {
      // 隐私模式等场景降级为仅当前会话生效。
    }
  }
  postCrossWindowNotice();
  notifyListeners();
  return cachedMode;
}

/** 清除记忆档位并回到默认「自动识别」。 */
export function resetOmniMode(): OmniManualMode {
  cachedRaw = null;
  cachedMode = DEFAULT_OMNI_MODE;
  if (typeof window !== "undefined") {
    try {
      window.localStorage.removeItem(OMNI_MODE_STORAGE_KEY);
    } catch {
      // 静默忽略。
    }
  }
  postCrossWindowNotice();
  notifyListeners();
  return cachedMode;
}

function subscribeOmniMode(listener: () => void): () => void {
  listeners.add(listener);
  ensureCrossWindowSync();
  return () => {
    listeners.delete(listener);
    teardownCrossWindowSyncIfIdle();
  };
}

/** 订阅统一输入台模式偏好（主窗口与快速搜索浮窗实时同步）。 */
export function useOmniMode(): [OmniManualMode, (mode: OmniManualMode) => void] {
  const mode = useSyncExternalStore(
    subscribeOmniMode,
    getStoredOmniMode,
    () => DEFAULT_OMNI_MODE,
  );
  const setMode = useCallback((next: OmniManualMode) => {
    updateOmniMode(next);
  }, []);
  return [mode, setMode];
}
