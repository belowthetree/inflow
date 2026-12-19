import { useSyncExternalStore } from "react";
import { t } from "../i18n";

/**
 * 图标背景色偏好（纯界面偏好，只写 localStorage，不经过核心）。
 *
 * - `app`：应用内图标（侧栏、主页、Agent 头像、详情占位）的背景色；
 * - `floating`：桌面浮窗磁贴的背景色；
 * - 两份设置互相独立，改一个不会影响另一个。
 *
 * 读取时绝不写入 localStorage（保持 E2E localStorage 基线不变）；
 * 修改时通过内存订阅 + `storage` 事件 / `BroadcastChannel` 实时同步到主窗口与浮窗窗口。
 */

export type IconBackground =
  | "transparent"
  | "ink"
  | "blue"
  | "green"
  | "red"
  | "white";
export type IconSurface = "app" | "floating";

/** 一种背景色下三块颜色的取值：磁贴底、前片、后片。 */
export interface IconPalette {
  tile: string;
  front: string;
  back: string;
  /** 磁贴内缘的细描边；只在白底上需要，用来在浅色界面上界定边缘。 */
  edge: string | null;
}

/** 背景色选项：顺序即设置页里的展示顺序，界面与测试共用这一份。 */
export const ICON_BACKGROUNDS: ReadonlyArray<{
  value: IconBackground;
  label: string;
} & IconPalette> = [
  {
    value: "transparent",
    get label() {
      return t("icon.bg.transparent");
    },
    tile: "transparent",
    front: "#4285F4",
    back: "#FFFFFF",
    edge: null,
  },
  {
    value: "ink",
    get label() {
      return t("icon.bg.ink");
    },
    tile: "#0F172A",
    front: "#4285F4",
    back: "#FFFFFF",
    edge: null,
  },
  {
    value: "blue",
    get label() {
      return t("icon.bg.blue");
    },
    tile: "#4285F4",
    front: "#0F172A",
    back: "#FFFFFF",
    edge: null,
  },
  {
    value: "green",
    get label() {
      return t("icon.bg.green");
    },
    tile: "#34A853",
    front: "#0F172A",
    back: "#FFFFFF",
    edge: null,
  },
  {
    value: "red",
    get label() {
      return t("icon.bg.red");
    },
    tile: "#EA4335",
    front: "#0F172A",
    back: "#FFFFFF",
    edge: null,
  },
  {
    value: "white",
    get label() {
      return t("icon.bg.white");
    },
    tile: "#FFFFFF",
    front: "#4285F4",
    back: "#0F172A",
    edge: "rgba(15,23,42,.12)",
  },
];

/** 两处图标的说明：顺序即设置页里的展示顺序。 */
export const ICON_SURFACES: ReadonlyArray<{
  value: IconSurface;
  label: string;
  hint: string;
}> = [
  {
    value: "app",
    get label() {
      return t("icon.surface.app.label");
    },
    get hint() {
      return t("icon.surface.app.hint");
    },
  },
  {
    value: "floating",
    get label() {
      return t("icon.surface.floating.label");
    },
    get hint() {
      return t("icon.surface.floating.hint");
    },
  },
];

export interface IconSettings {
  app: IconBackground;
  floating: IconBackground;
}

export const ICON_SETTINGS_STORAGE_KEY = "inflow.icon";
const ICON_BROADCAST_CHANNEL = "inflow.icon";

export const DEFAULT_ICON_SETTINGS: IconSettings = {
  app: "transparent",
  floating: "transparent",
};

export function isIconBackground(value: unknown): value is IconBackground {
  return (
    typeof value === "string" &&
    ICON_BACKGROUNDS.some((option) => option.value === value)
  );
}

/** 取某种背景色的调色板；未知取值回退到默认背景色。 */
export function getIconPalette(background: IconBackground): IconPalette {
  const found =
    ICON_BACKGROUNDS.find((option) => option.value === background) ??
    ICON_BACKGROUNDS[0]!;
  return {
    tile: found.tile,
    front: found.front,
    back: found.back,
    edge: found.edge,
  };
}

function pickBackground(
  value: unknown,
  fallback: IconBackground,
): IconBackground {
  return isIconBackground(value) ? value : fallback;
}

/** 把任意输入（localStorage 读出的 JSON、界面传来的补丁）收敛成合法设置。 */
export function sanitizeIconSettings(input: unknown): IconSettings {
  if (!input || typeof input !== "object") {
    return { ...DEFAULT_ICON_SETTINGS };
  }
  const record = input as Record<string, unknown>;
  return {
    app: pickBackground(record.app, DEFAULT_ICON_SETTINGS.app),
    floating: pickBackground(record.floating, DEFAULT_ICON_SETTINGS.floating),
  };
}

export function iconSettingsEqual(a: IconSettings, b: IconSettings): boolean {
  return a.app === b.app && a.floating === b.floating;
}

export function isDefaultIconSettings(settings: IconSettings): boolean {
  return iconSettingsEqual(settings, DEFAULT_ICON_SETTINGS);
}

function readRawStorage(): string | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage.getItem(ICON_SETTINGS_STORAGE_KEY);
  } catch {
    return null;
  }
}

function parseRawStorage(raw: string | null): IconSettings {
  if (!raw) {
    return DEFAULT_ICON_SETTINGS;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === "object") {
      return sanitizeIconSettings(parsed);
    }
  } catch {
    // 忽略损坏的 JSON，回退默认值。
  }
  return DEFAULT_ICON_SETTINGS;
}

let cachedRaw: string | null | undefined;
let cachedSettings: IconSettings = DEFAULT_ICON_SETTINGS;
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
  if (event.key === null || event.key === ICON_SETTINGS_STORAGE_KEY) {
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
      const channel = new BroadcastChannel(ICON_BROADCAST_CHANNEL);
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
      const temp = new BroadcastChannel(ICON_BROADCAST_CHANNEL);
      temp.postMessage("updated");
      temp.close();
    } catch {
      // 静默忽略。
    }
  }
}

/** 读取当前生效的图标背景色设置（只读，不写入 localStorage）。 */
export function getStoredIconSettings(): IconSettings {
  const raw = readRawStorage();
  if (raw === cachedRaw) {
    return cachedSettings;
  }
  const parsed = parseRawStorage(raw);
  cachedRaw = raw;
  if (!iconSettingsEqual(parsed, cachedSettings)) {
    cachedSettings = parsed;
  }
  return cachedSettings;
}

/** 保存设置（与当前值合并）并通知所有窗口实时更新。 */
export function updateIconSettings(
  patch: Partial<IconSettings>,
): IconSettings {
  const sanitized = sanitizeIconSettings({
    ...getStoredIconSettings(),
    ...patch,
  });
  const serialized = JSON.stringify(sanitized);
  cachedRaw = serialized;
  if (!iconSettingsEqual(sanitized, cachedSettings)) {
    cachedSettings = sanitized;
  }
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(ICON_SETTINGS_STORAGE_KEY, serialized);
    } catch {
      // 隐私模式等场景降级为仅当前会话生效。
    }
  }
  postCrossWindowNotice();
  notifyListeners();
  return cachedSettings;
}

/** 恢复默认背景色并清理持久化键。 */
export function resetIconSettings(): IconSettings {
  cachedRaw = null;
  cachedSettings = DEFAULT_ICON_SETTINGS;
  if (typeof window !== "undefined") {
    try {
      window.localStorage.removeItem(ICON_SETTINGS_STORAGE_KEY);
    } catch {
      // 静默忽略。
    }
  }
  postCrossWindowNotice();
  notifyListeners();
  return cachedSettings;
}

function subscribeIconSettings(listener: () => void): () => void {
  listeners.add(listener);
  ensureCrossWindowSync();
  return () => {
    listeners.delete(listener);
    teardownCrossWindowSyncIfIdle();
  };
}

/** 订阅图标背景色设置（主窗口与桌面浮窗自动实时同步）。 */
export function useIconSettings(): IconSettings {
  return useSyncExternalStore(
    subscribeIconSettings,
    getStoredIconSettings,
    () => DEFAULT_ICON_SETTINGS,
  );
}
