import type { Locale } from "./types";

const PLACEHOLDER_RE = /\{([A-Za-z0-9_]+)\}/g;

/** Substitute `{name}` placeholders with plain string values (never HTML). */
export function interpolate(
  template: string,
  params?: Record<string, string | number>,
): string {
  if (!params) {
    return template;
  }
  return template.replace(PLACEHOLDER_RE, (match, name: string) => {
    if (Object.prototype.hasOwnProperty.call(params, name)) {
      return String(params[name]);
    }
    return match;
  });
}

const pluralRulesCache = new Map<Locale, Intl.PluralRules>();
const dateTimeCache = new Map<Locale, Intl.DateTimeFormat>();
const shortDateCache = new Map<Locale, Intl.DateTimeFormat>();
const numberCache = new Map<Locale, Intl.NumberFormat>();

export function selectPluralCategory(
  locale: Locale,
  count: number,
): "one" | "other" {
  let rules = pluralRulesCache.get(locale);
  if (!rules) {
    rules = new Intl.PluralRules(locale);
    pluralRulesCache.set(locale, rules);
  }
  return rules.select(count) === "one" ? "one" : "other";
}

export function formatDateTimeForLocale(
  iso: string,
  locale: Locale,
  unknownLabel: string,
): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return unknownLabel;
  }
  let formatter = dateTimeCache.get(locale);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale, {
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
    dateTimeCache.set(locale, formatter);
  }
  return formatter.format(date);
}

export function formatShortDateForLocale(
  iso: string,
  locale: Locale,
  unknownLabel: string,
): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return unknownLabel;
  }
  let formatter = shortDateCache.get(locale);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
    shortDateCache.set(locale, formatter);
  }
  return formatter.format(date);
}

export function formatNumberForLocale(value: number, locale: Locale): string {
  let formatter = numberCache.get(locale);
  if (!formatter) {
    formatter = new Intl.NumberFormat(locale);
    numberCache.set(locale, formatter);
  }
  return formatter.format(value);
}

export function compareStringsForLocale(
  a: string,
  b: string,
  locale: Locale,
): number {
  return a.localeCompare(b, locale);
}

export function toLowerForLocale(value: string, locale: Locale): string {
  return value.toLocaleLowerCase(locale);
}
