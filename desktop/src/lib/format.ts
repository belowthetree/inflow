import {
  formatDateTimeForLocale,
  formatShortDateForLocale,
  getLocale,
  t,
} from "../i18n";

export function formatDateTime(iso: string): string {
  return formatDateTimeForLocale(iso, getLocale(), t("common.unknownTime"));
}

export function formatShortDate(iso: string): string {
  return formatShortDateForLocale(iso, getLocale(), t("common.unknownTime"));
}

export function makeSnippet(content: string, maxLength = 96): string {
  const compact = content.replace(/\s+/g, " ").trim();
  if (compact.length <= maxLength) {
    return compact;
  }
  return `${compact.slice(0, maxLength)}…`;
}
