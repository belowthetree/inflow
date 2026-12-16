import { useCallback, useSyncExternalStore } from "react";
import { interpolate, selectPluralCategory } from "./format";
import {
  getLocale,
  getLocaleServerState,
  getLocaleState,
  subscribeLocale,
} from "./locale";
import { MESSAGES } from "./messages";
import type {
  Locale,
  LocaleState,
  MessageKey,
  MessageParams,
  NoParamMessageKey,
  PluralBaseKey,
} from "./types";

export type {
  AiOutputLanguage,
  Locale,
  LocalePreference,
  LocaleSettingsInput,
  LocaleSettingsView,
  LocaleState,
  MessageKey,
  MessageParams,
  NoParamMessageKey,
  PluralBaseKey,
  WindowKind,
} from "./types";
export {
  LOCALE_BROADCAST_CHANNEL,
  LOCALE_CHANGED_EVENT,
  LOCALE_STORAGE_KEY,
  applyInitialLocale,
  applyLocaleSettingsSnapshot,
  detectBrowserLocale,
  getAiOutputLanguage,
  getLocale,
  getLocalePreference,
  getLocaleState,
  hydrateLocaleFromBridge,
  matchLocaleTag,
  readStoredLocalePreference,
  resetLocaleForTests,
  resolveLocale,
} from "./locale";
export {
  compareStringsForLocale,
  formatDateTimeForLocale,
  formatNumberForLocale,
  formatShortDateForLocale,
  interpolate,
  selectPluralCategory,
  toLowerForLocale,
} from "./format";
export type {
  DisplayedEmbeddingModel,
  EmbeddingModelBadge,
} from "./catalogText";
export {
  displayCategory,
  displayEmbeddingModel,
  displayProviderDefaultLabel,
  displaySourceLabel,
  displayStageDescription,
  displayStageName,
  displayStageOptionDescription,
  displayStageOptionLabel,
  displayTag,
  displayWhisperProfileLabel,
  isNonChineseLocale,
  normalizeCategoryInput,
  normalizeTagInput,
  normalizeTagsInput,
  recommendedEmbeddingModelId,
  shouldSuggestAutoAsr,
  sortEmbeddingModelsForLocale,
} from "./catalogText";
export type { BridgeErrorLike, FormatErrorOptions } from "./errorText";
export {
  ERROR_CODE_KEYS,
  ERROR_REASON_SPECS,
  describeErrorText,
  errorCodeText,
  formatBridgeError,
  formatUpdaterError,
  formatUpdaterUnsupported,
} from "./errorText";

export function translateForLocale<K extends MessageKey>(
  locale: Locale,
  key: K,
  ...args: MessageParams<K>
): string {
  const template = MESSAGES[locale][key] ?? MESSAGES["zh-CN"][key];
  const params = args[0] as Record<string, string | number> | undefined;
  return interpolate(template, params);
}

/** Translate a message key using the currently active locale. */
export function t<K extends MessageKey>(
  key: K,
  ...args: MessageParams<K>
): string {
  return translateForLocale(getLocale(), key, ...args);
}

/**
 * Build a plain record whose keys lazily read `t(messageKey)` via enumerable
 * getters so exported label maps stay backwards-compatible while reflecting
 * live locale changes (consuming React components must call `useI18n()`).
 */
export function dynamicLabelMap<K extends string>(
  keys: Record<K, NoParamMessageKey>,
): Record<K, string> {
  const result = {} as Record<K, string>;
  for (const prop of Object.keys(keys) as K[]) {
    const messageKey = keys[prop];
    Object.defineProperty(result, prop, {
      enumerable: true,
      configurable: false,
      get: () => {
        const locale = getLocale();
        return MESSAGES[locale][messageKey] ?? MESSAGES["zh-CN"][messageKey];
      },
    });
  }
  return result;
}

/** Translate a pluralized message pair (`<base>.one` / `<base>.other`). */
export function tPlural(
  baseKey: PluralBaseKey,
  count: number,
  params?: Record<string, string | number>,
  locale: Locale = getLocale(),
): string {
  const category = selectPluralCategory(locale, count);
  const fullKey = `${baseKey}.${category}` as MessageKey;
  const template = MESSAGES[locale][fullKey] ?? MESSAGES["zh-CN"][fullKey];
  return interpolate(template, { ...params, count });
}

export interface I18nHookValue extends LocaleState {
  locale: Locale;
  t: typeof t;
  tPlural: typeof tPlural;
}

/** Subscribe a React component to live locale changes across all windows. */
export function useI18n(): I18nHookValue {
  const state = useSyncExternalStore(
    subscribeLocale,
    getLocaleState,
    getLocaleServerState,
  );
  const boundT = useCallback(
    <K extends MessageKey>(key: K, ...args: MessageParams<K>): string =>
      translateForLocale(state.resolved, key, ...args),
    [state.resolved],
  );
  const boundTPlural = useCallback(
    (
      baseKey: PluralBaseKey,
      count: number,
      params?: Record<string, string | number>,
    ): string => tPlural(baseKey, count, params, state.resolved),
    [state.resolved],
  );
  return {
    ...state,
    locale: state.resolved,
    t: boundT,
    tPlural: boundTPlural,
  };
}
