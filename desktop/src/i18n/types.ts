import type {
  AiOutputLanguage,
  Locale,
  LocalePreference,
  LocaleSettingsInput,
  LocaleSettingsView,
} from "../bridge/types";
import type { zhCN } from "./messages/zh-CN";

export type {
  AiOutputLanguage,
  Locale,
  LocalePreference,
  LocaleSettingsInput,
  LocaleSettingsView,
};

export type WindowKind =
  | "main"
  | "floating"
  | "quick-search"
  | "capture-overlay";

export type Messages = typeof zhCN;
export type MessageKey = keyof Messages;

type ExtractParamNames<S extends string> =
  S extends `${string}{${infer Param}}${infer Rest}`
    ? Param | ExtractParamNames<Rest>
    : never;

export type MessageParams<K extends MessageKey> = [
  ExtractParamNames<Messages[K]>,
] extends [never]
  ? []
  : [params: Record<ExtractParamNames<Messages[K]>, string | number>];

/** Message keys that accept no interpolation parameters. */
export type NoParamMessageKey = {
  [K in MessageKey]: [ExtractParamNames<Messages[K]>] extends [never]
    ? K
    : never;
}[MessageKey];

/** Base key of a pluralized message pair (`<base>.one` / `<base>.other`). */
export type PluralBaseKey = {
  [K in MessageKey]: K extends `${infer Base}.other`
    ? `${Base}.one` extends MessageKey
      ? Base
      : never
    : never;
}[MessageKey];

export interface LocaleState {
  preference: LocalePreference;
  resolved: Locale;
  systemLocale: Locale;
  aiOutputLanguage: AiOutputLanguage;
  hydrated: boolean;
}
