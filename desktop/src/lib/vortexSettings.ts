import { useSyncExternalStore } from "react";

/**
 * 漩涡图标与悬浮球外观偏好（纯界面偏好，只写 localStorage，不经过核心）。
 *
 * - `dotSize`：光点大小倍数（应用内品牌标 + 悬浮球）
 * - `density`：颗粒数（应用内品牌标 + 悬浮球）
 * - `floatSpeed`：悬浮球转动速度倍数（仅作用于动态浮窗与动态预览；0 表示静止）
 * - `base`：底色款式（纯色 / 柔光 / 底渐隐 / 整体渐隐 / 磨砂 / 自适应）
 * - `transition`：白 ↔ 黑 过渡方式（直接切换 / 渐变 / 翻面 / 经透明）
 * - `fadeStart`：渐隐起点（半径比例），只在底渐隐 / 整体渐隐下生效
 *
 * 读取时绝不写入 localStorage（保持 E2E localStorage 基线不变）；
 * 修改时通过内存订阅 + `storage` 事件 / `BroadcastChannel` 实时同步到主窗口与悬浮球窗口。
 */

export type VortexBaseStyle =
  | "flat"
  | "soft"
  | "edge"
  | "full"
  | "frost"
  | "auto";
export type VortexTransition = "cut" | "fade" | "flip" | "dip";

export interface VortexUserSettings {
  /** 光点大小倍数（对应 VortexParams.size） */
  dotSize: number;
  /** 光点密度 / 颗粒数（对应 VortexParams.density） */
  density: number;
  /** 浮窗转动速度倍数（对应 VortexParams.speed） */
  floatSpeed: number;
  /** 底色款式 */
  base: VortexBaseStyle;
  /** 白 ↔ 黑 过渡方式 */
  transition: VortexTransition;
  /** 渐隐起点（半径比例），只在 edge / full 下生效 */
  fadeStart: number;
}

/** 数值型设置项（其余是枚举）。 */
export type VortexNumericSetting =
  | "dotSize"
  | "density"
  | "floatSpeed"
  | "fadeStart";

export interface NumericRangeSpec {
  min: number;
  max: number;
  step: number;
  defaultValue: number;
}

export const VORTEX_SETTINGS_STORAGE_KEY = "infoworld.vortex";
const VORTEX_BROADCAST_CHANNEL = "infoworld.vortex";

export const VORTEX_SETTINGS_LIMITS: Record<
  VortexNumericSetting,
  NumericRangeSpec
> = {
  dotSize: { min: 0.5, max: 2, step: 0.05, defaultValue: 1 },
  density: { min: 20, max: 400, step: 5, defaultValue: 200 },
  floatSpeed: { min: 0, max: 6, step: 0.05, defaultValue: 3 },
  fadeStart: { min: 0.3, max: 0.85, step: 0.05, defaultValue: 0.5 },
};

/** 底色款式：顺序即设置页里的展示顺序，界面与测试共用这一份。 */
export const VORTEX_BASE_STYLES: ReadonlyArray<{
  value: VortexBaseStyle;
  label: string;
}> = [
  { value: "flat", label: "纯色" },
  { value: "soft", label: "柔光" },
  { value: "edge", label: "底渐隐" },
  { value: "full", label: "整体渐隐" },
  { value: "frost", label: "磨砂" },
  { value: "auto", label: "自适应" },
];

/** 白 ↔ 黑 过渡方式。 */
export const VORTEX_TRANSITIONS: ReadonlyArray<{
  value: VortexTransition;
  label: string;
}> = [
  { value: "cut", label: "直接切换" },
  { value: "fade", label: "渐变" },
  { value: "flip", label: "翻面" },
  { value: "dip", label: "经透明" },
];

/** 默认保持现状：纯色底、白直接换墨。 */
export const DEFAULT_VORTEX_SETTINGS: VortexUserSettings = {
  dotSize: VORTEX_SETTINGS_LIMITS.dotSize.defaultValue,
  density: VORTEX_SETTINGS_LIMITS.density.defaultValue,
  floatSpeed: VORTEX_SETTINGS_LIMITS.floatSpeed.defaultValue,
  base: "flat",
  transition: "cut",
  fadeStart: VORTEX_SETTINGS_LIMITS.fadeStart.defaultValue,
};

function clampStep(value: unknown, spec: NumericRangeSpec, integer = false): number {
  const num = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(num)) {
    return spec.defaultValue;
  }
  const clamped = Math.min(spec.max, Math.max(spec.min, num));
  if (integer) {
    return Math.round(clamped);
  }
  return Math.round(clamped * 100) / 100;
}

function pickEnum<T extends string>(
  value: unknown,
  allowed: ReadonlyArray<{ value: T }>,
  fallback: T,
): T {
  return typeof value === "string" && allowed.some((o) => o.value === value)
    ? (value as T)
    : fallback;
}

export function sanitizeVortexSettings(
  input: Partial<VortexUserSettings> | null | undefined,
): VortexUserSettings {
  if (!input || typeof input !== "object") {
    return { ...DEFAULT_VORTEX_SETTINGS };
  }
  return {
    dotSize: clampStep(input.dotSize, VORTEX_SETTINGS_LIMITS.dotSize),
    density: clampStep(input.density, VORTEX_SETTINGS_LIMITS.density, true),
    floatSpeed: clampStep(input.floatSpeed, VORTEX_SETTINGS_LIMITS.floatSpeed),
    base: pickEnum(
      input.base,
      VORTEX_BASE_STYLES,
      DEFAULT_VORTEX_SETTINGS.base,
    ),
    transition: pickEnum(
      input.transition,
      VORTEX_TRANSITIONS,
      DEFAULT_VORTEX_SETTINGS.transition,
    ),
    fadeStart: clampStep(input.fadeStart, VORTEX_SETTINGS_LIMITS.fadeStart),
  };
}

export function vortexSettingsEqual(
  a: VortexUserSettings,
  b: VortexUserSettings,
): boolean {
  return (
    a.dotSize === b.dotSize &&
    a.density === b.density &&
    a.floatSpeed === b.floatSpeed &&
    a.base === b.base &&
    a.transition === b.transition &&
    a.fadeStart === b.fadeStart
  );
}

export function isDefaultVortexSettings(settings: VortexUserSettings): boolean {
  return vortexSettingsEqual(settings, DEFAULT_VORTEX_SETTINGS);
}

function readRawStorage(): string | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage.getItem(VORTEX_SETTINGS_STORAGE_KEY);
  } catch {
    return null;
  }
}

function parseRawStorage(raw: string | null): VortexUserSettings {
  if (!raw) {
    return DEFAULT_VORTEX_SETTINGS;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === "object") {
      return sanitizeVortexSettings(parsed as Partial<VortexUserSettings>);
    }
  } catch {
    // 忽略损坏的 JSON，回退默认值。
  }
  return DEFAULT_VORTEX_SETTINGS;
}

let cachedRaw: string | null | undefined;
let cachedSettings: VortexUserSettings = DEFAULT_VORTEX_SETTINGS;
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
  if (event.key === null || event.key === VORTEX_SETTINGS_STORAGE_KEY) {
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
      const channel = new BroadcastChannel(VORTEX_BROADCAST_CHANNEL);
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
      const temp = new BroadcastChannel(VORTEX_BROADCAST_CHANNEL);
      temp.postMessage("updated");
      temp.close();
    } catch {
      // 静默忽略。
    }
  }
}

/** 读取当前生效的漩涡图标设置（只读，不写入 localStorage）。 */
export function getStoredVortexSettings(): VortexUserSettings {
  const raw = readRawStorage();
  if (raw === cachedRaw) {
    return cachedSettings;
  }
  const parsed = parseRawStorage(raw);
  cachedRaw = raw;
  if (!vortexSettingsEqual(parsed, cachedSettings)) {
    cachedSettings = parsed;
  }
  return cachedSettings;
}

/** 保存完整设置并通知所有窗口实时更新。 */
export function saveVortexSettings(
  next: Partial<VortexUserSettings>,
): VortexUserSettings {
  const sanitized = sanitizeVortexSettings(next);
  const serialized = JSON.stringify(sanitized);
  cachedRaw = serialized;
  if (!vortexSettingsEqual(sanitized, cachedSettings)) {
    cachedSettings = sanitized;
  }
  if (typeof window !== "undefined") {
    try {
      window.localStorage.setItem(VORTEX_SETTINGS_STORAGE_KEY, serialized);
    } catch {
      // 隐私模式等场景降级为仅当前会话生效。
    }
  }
  postCrossWindowNotice();
  notifyListeners();
  return cachedSettings;
}

/** 局部更新设置并通知所有窗口实时更新。 */
export function updateVortexSettings(
  patch: Partial<VortexUserSettings>,
): VortexUserSettings {
  return saveVortexSettings({ ...getStoredVortexSettings(), ...patch });
}

/** 恢复默认参数并清理持久化键。 */
export function resetVortexSettings(): VortexUserSettings {
  cachedRaw = null;
  cachedSettings = DEFAULT_VORTEX_SETTINGS;
  if (typeof window !== "undefined") {
    try {
      window.localStorage.removeItem(VORTEX_SETTINGS_STORAGE_KEY);
    } catch {
      // 静默忽略。
    }
  }
  postCrossWindowNotice();
  notifyListeners();
  return cachedSettings;
}

function subscribeVortexSettings(listener: () => void): () => void {
  listeners.add(listener);
  ensureCrossWindowSync();
  return () => {
    listeners.delete(listener);
    teardownCrossWindowSyncIfIdle();
  };
}

/** 订阅漩涡图标设置（主窗口与悬浮球自动实时同步）。 */
export function useVortexSettings(): VortexUserSettings {
  return useSyncExternalStore(
    subscribeVortexSettings,
    getStoredVortexSettings,
    () => DEFAULT_VORTEX_SETTINGS,
  );
}
