import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MESSAGES } from "./messages";
import type {
  AiOutputLanguage,
  Locale,
  LocalePreference,
  LocaleSettingsView,
  LocaleState,
  MessageKey,
  WindowKind,
} from "./types";

/**
 * First-paint anti-flash cache for explicit interface locale preference.
 *
 * Only stores `"zh-CN"` or `"en"`. When preference is `"system"`, the key is
 * omitted (never written during cold read) so E2E `localStorage.length`
 * baseline invariants remain intact.
 */
export const LOCALE_STORAGE_KEY = "inflow.locale";
export const LOCALE_BROADCAST_CHANNEL = "inflow.locale";
export const LOCALE_CHANGED_EVENT = "locale:changed";

const DEFAULT_LOCALE: Locale = "en";
const DEFAULT_AI_LANGUAGE: AiOutputLanguage = "follow_content";

const WINDOW_TITLE_KEYS: Record<WindowKind, MessageKey> = {
  main: "window.title.main",
  floating: "window.title.floating",
  "quick-search": "window.title.quick-search",
  "capture-overlay": "window.title.capture-overlay",
};

interface BroadcastPayload {
  kind: "locale-updated";
  view?: LocaleSettingsView;
}

export function isLocale(value: unknown): value is Locale {
  return value === "zh-CN" || value === "en";
}

export function isLocalePreference(value: unknown): value is LocalePreference {
  return value === "system" || isLocale(value);
}

export function isAiOutputLanguage(value: unknown): value is AiOutputLanguage {
  return (
    value === "follow_content" ||
    value === "follow_ui" ||
    value === "zh-CN" ||
    value === "en"
  );
}

/**
 * Map a single BCP-47 or POSIX locale tag to a supported locale.
 *
 * Mirrors `inflow_domain::locale::match_locale_tag` verbatim:
 * - empty / whitespace -> `null`
 * - `C` / `POSIX` -> `"en"`
 * - `zh` / `zh-*` -> `"zh-CN"`
 * - `en` / `en-*` -> `"en"`
 * - unsupported -> `null`
 */
export function matchLocaleTag(raw: string): Locale | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  const withoutEncoding = trimmed.split(/[.@]/, 1)[0] ?? "";
  const normalized = withoutEncoding.replace(/_/g, "-").toLowerCase();
  if (!normalized) {
    return null;
  }
  if (normalized === "c" || normalized === "posix") {
    return "en";
  }
  const primary = normalized.split("-", 1)[0] ?? "";
  if (primary === "zh") {
    return "zh-CN";
  }
  if (primary === "en") {
    return "en";
  }
  return null;
}

/**
 * Resolve a concrete locale from a preference and an ordered list of preferred
 * OS/browser language tags (highest priority first).
 */
export function resolveLocale(
  preference: LocalePreference,
  preferredTags: readonly string[],
): Locale {
  if (preference === "zh-CN" || preference === "en") {
    return preference;
  }
  for (const tag of preferredTags) {
    const matched = matchLocaleTag(tag);
    if (matched) {
      return matched;
    }
  }
  return DEFAULT_LOCALE;
}

let testSystemLocaleOverride: Locale | null = null;
let activeWindowKind: WindowKind | null = null;
let mutationEpoch = 0;

/** Detect the browser's preferred locale (read-only). */
export function detectBrowserLocale(): Locale {
  if (testSystemLocaleOverride !== null) {
    return testSystemLocaleOverride;
  }
  if (typeof navigator === "undefined") {
    return DEFAULT_LOCALE;
  }
  const tags: string[] = [];
  if (Array.isArray(navigator.languages)) {
    tags.push(...navigator.languages);
  }
  if (typeof navigator.language === "string" && navigator.language) {
    tags.push(navigator.language);
  }
  return resolveLocale("system", tags);
}

/** Read cached explicit preference without ever writing to `localStorage`. */
export function readStoredLocalePreference(): Locale | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    const raw = window.localStorage.getItem(LOCALE_STORAGE_KEY);
    return isLocale(raw) ? raw : null;
  } catch {
    return null;
  }
}

function writeStoredLocalePreference(preference: LocalePreference): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    const current = window.localStorage.getItem(LOCALE_STORAGE_KEY);
    if (preference === "system") {
      if (current !== null) {
        window.localStorage.removeItem(LOCALE_STORAGE_KEY);
      }
      return;
    }
    if (current !== preference) {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, preference);
    }
  } catch {
    // Ignore restricted-storage errors (private browsing, quota, etc.).
  }
}

function computeInitialState(): LocaleState {
  const systemLocale = detectBrowserLocale();
  const cached = readStoredLocalePreference();
  const preference: LocalePreference = cached ?? "system";
  const resolved = cached ?? systemLocale;
  return {
    preference,
    resolved,
    systemLocale,
    aiOutputLanguage: DEFAULT_AI_LANGUAGE,
    hydrated: false,
  };
}

let currentState: LocaleState | null = null;
const SERVER_SNAPSHOT: LocaleState = {
  preference: "system",
  resolved: DEFAULT_LOCALE,
  systemLocale: DEFAULT_LOCALE,
  aiOutputLanguage: DEFAULT_AI_LANGUAGE,
  hydrated: false,
};

function statesEqual(a: LocaleState, b: LocaleState): boolean {
  return (
    a.preference === b.preference &&
    a.resolved === b.resolved &&
    a.systemLocale === b.systemLocale &&
    a.aiOutputLanguage === b.aiOutputLanguage &&
    a.hydrated === b.hydrated
  );
}

export function getLocaleState(): LocaleState {
  if (currentState === null) {
    currentState = computeInitialState();
  }
  return currentState;
}

export function getLocaleServerState(): LocaleState {
  return SERVER_SNAPSHOT;
}

export function getLocale(): Locale {
  return getLocaleState().resolved;
}

export function getLocalePreference(): LocalePreference {
  return getLocaleState().preference;
}

export function getAiOutputLanguage(): AiOutputLanguage {
  return getLocaleState().aiOutputLanguage;
}

function applyDocumentLocale(locale: Locale): void {
  if (typeof document === "undefined") {
    return;
  }
  if (document.documentElement.lang !== locale) {
    document.documentElement.lang = locale;
  }
  if (activeWindowKind !== null) {
    const title = MESSAGES[locale][WINDOW_TITLE_KEYS[activeWindowKind]];
    if (document.title !== title) {
      document.title = title;
    }
  }
}

const listeners = new Set<() => void>();
let syncAttached = false;
let broadcastChannel: BroadcastChannel | null = null;

function notifyListeners(): void {
  for (const listener of listeners) {
    listener();
  }
}

function commitState(next: LocaleState): void {
  const prev = getLocaleState();
  if (statesEqual(prev, next)) {
    applyDocumentLocale(next.resolved);
    return;
  }
  currentState = next;
  applyDocumentLocale(next.resolved);
  notifyListeners();
}

function isValidSettingsView(value: unknown): value is LocaleSettingsView {
  if (!value || typeof value !== "object") {
    return false;
  }
  const record = value as Record<string, unknown>;
  return (
    isLocalePreference(record.preference) &&
    isLocale(record.resolved) &&
    isLocale(record.systemLocale) &&
    isAiOutputLanguage(record.aiOutputLanguage)
  );
}

function postBroadcast(view: LocaleSettingsView): void {
  const payload: BroadcastPayload = { kind: "locale-updated", view };
  if (broadcastChannel) {
    try {
      broadcastChannel.postMessage(payload);
      return;
    } catch {
      // Fall through to temporary channel.
    }
  }
  if (typeof BroadcastChannel !== "undefined") {
    try {
      const temp = new BroadcastChannel(LOCALE_BROADCAST_CHANNEL);
      temp.postMessage(payload);
      temp.close();
    } catch {
      // Ignore unsupported environments.
    }
  }
}

function handleExternalStorage(event: StorageEvent): void {
  if (event.key !== null && event.key !== LOCALE_STORAGE_KEY) {
    return;
  }
  const prev = getLocaleState();
  const cached = readStoredLocalePreference();
  const preference: LocalePreference = cached ?? "system";
  const resolved = cached ?? prev.systemLocale;
  commitState({
    ...prev,
    preference,
    resolved,
  });
}

function ensureCrossWindowSync(): void {
  if (syncAttached || typeof window === "undefined") {
    return;
  }
  syncAttached = true;
  window.addEventListener("storage", handleExternalStorage);
  if (typeof BroadcastChannel !== "undefined") {
    try {
      const channel = new BroadcastChannel(LOCALE_BROADCAST_CHANNEL);
      channel.onmessage = (event: MessageEvent<unknown>) => {
        const data = event.data;
        if (
          data &&
          typeof data === "object" &&
          (data as { kind?: unknown }).kind === "locale-updated" &&
          isValidSettingsView((data as { view?: unknown }).view)
        ) {
          applyLocaleSettingsSnapshot((data as { view: LocaleSettingsView }).view, {
            syncStorage: false,
            broadcast: false,
          });
          return;
        }
        const prev = getLocaleState();
        const cached = readStoredLocalePreference();
        const preference: LocalePreference = cached ?? "system";
        commitState({
          ...prev,
          preference,
          resolved: cached ?? prev.systemLocale,
        });
      };
      broadcastChannel = channel;
    } catch {
      // Restricted environment without BroadcastChannel.
    }
  }
}

function teardownCrossWindowSync(): void {
  if (typeof window !== "undefined" && syncAttached) {
    window.removeEventListener("storage", handleExternalStorage);
    syncAttached = false;
  }
  if (broadcastChannel) {
    try {
      broadcastChannel.close();
    } catch {
      // Ignore close errors.
    }
    broadcastChannel = null;
  }
}

export interface ApplySnapshotOptions {
  /** Sync `localStorage["inflow.locale"]` (omits key when preference is `"system"`). */
  syncStorage?: boolean;
  /** Notify sibling browser windows via `BroadcastChannel`. */
  broadcast?: boolean;
}

/**
 * Apply an authoritative [`LocaleSettingsView`] returned by the bridge or the
 * `locale:changed` Tauri event, advancing the mutation epoch so stale initial
 * hydration reads cannot overwrite a newer selection.
 */
export function applyLocaleSettingsSnapshot(
  view: LocaleSettingsView,
  options: ApplySnapshotOptions = {},
): LocaleState {
  const { syncStorage = true, broadcast = true } = options;
  mutationEpoch += 1;
  if (syncStorage) {
    writeStoredLocalePreference(view.preference);
  }
  const next: LocaleState = {
    preference: view.preference,
    resolved: view.resolved,
    systemLocale: view.systemLocale,
    aiOutputLanguage: view.aiOutputLanguage,
    hydrated: true,
  };
  commitState(next);
  if (broadcast) {
    postBroadcast(view);
  }
  return next;
}

/**
 * Call synchronously before React mounts (right after `applyInitialTheme`) in
 * each window entry to set `<html lang>` and `document.title` without flash.
 *
 * Strictly read-only on `localStorage`.
 */
export function applyInitialLocale(windowKind: WindowKind): LocaleState {
  activeWindowKind = windowKind;
  currentState = computeInitialState();
  applyDocumentLocale(currentState.resolved);
  ensureCrossWindowSync();
  return currentState;
}

/**
 * Reconcile the initial snapshot with the desktop bridge (`getLocaleSettings`)
 * and, under Tauri, subscribe to `locale:changed` events across all windows.
 */
export function hydrateLocaleFromBridge(
  bridge: DesktopBridge,
  windowKind?: WindowKind,
): () => void {
  if (windowKind !== undefined) {
    activeWindowKind = windowKind;
  }
  ensureCrossWindowSync();
  let disposed = false;
  let unlisten: (() => void) | undefined;
  const startEpoch = mutationEpoch;

  void bridge
    .getLocaleSettings()
    .then((view) => {
      if (disposed || mutationEpoch !== startEpoch || !isValidSettingsView(view)) {
        return;
      }
      applyLocaleSettingsSnapshot(view, {
        syncStorage: true,
        broadcast: false,
      });
    })
    .catch(() => {
      // Keep the initial browser-detected / cached locale when hydration fails.
    });

  if (bridge.info.runtime === "tauri") {
    void import("@tauri-apps/api/event")
      .then(async ({ listen }) => {
        if (disposed) {
          return;
        }
        const stop = await listen<unknown>(LOCALE_CHANGED_EVENT, (event) => {
          if (disposed || !isValidSettingsView(event.payload)) {
            return;
          }
          applyLocaleSettingsSnapshot(event.payload, {
            syncStorage: true,
            broadcast: false,
          });
        });
        if (disposed) {
          stop();
        } else {
          unlisten = stop;
        }
      })
      .catch(() => {
        // Ignore when event module cannot be loaded outside Tauri.
      });
  }

  return () => {
    disposed = true;
    unlisten?.();
  };
}

export function subscribeLocale(listener: () => void): () => void {
  listeners.add(listener);
  ensureCrossWindowSync();
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Test helper (called from `desktop/src/test/setup.ts`).
 *
 * Pass `"zh-CN"` (default) to keep existing Chinese-assertion tests deterministic
 * regardless of jsdom's default `en-US`, or pass `null` to exercise real
 * `navigator.languages` / `navigator.language` detection.
 */
export function resetLocaleForTests(
  systemLocaleOverride: Locale | null = "zh-CN",
): void {
  teardownCrossWindowSync();
  listeners.clear();
  testSystemLocaleOverride = systemLocaleOverride;
  activeWindowKind = null;
  mutationEpoch = 0;
  if (typeof window !== "undefined") {
    try {
      window.localStorage.removeItem(LOCALE_STORAGE_KEY);
    } catch {
      // Ignore.
    }
  }
  currentState = computeInitialState();
  applyDocumentLocale(currentState.resolved);
}
