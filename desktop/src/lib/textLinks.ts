/**
 * HTTP(S) link detection (including schemeless domains) and URL safety helpers
 * aligned with Rust `inflow_parsing::webpage::extract_text_links`.
 */

export const MAX_TEXT_EXTRACTED_LINKS = 3;

const MAX_URL_LENGTH = 2048;

const STOP_CHARS = new Set([
  "<",
  ">",
  '"',
  "'",
  "`",
  "{",
  "}",
  "|",
  "^",
  "\\",
  "\u3001", // 、
  "\u3002", // 。
  "\u300b", // 》
  "\u300d", // 」
  "\u300f", // 』
  "\u3011", // 】
  "\u2019", // ’
  "\u201d", // ”
  "\u2026", // …
  "\uff01", // ！
  "\uff09", // ）
  "\uff0c", // ，
  "\uff1a", // ：
  "\uff1b", // ；
  "\uff1f", // ？
]);

const TRAILING_PUNCTUATION = new Set([".", ",", ";", ":", "!", "?"]);

const TIER1_BARE_TLDS = new Set([
  "com",
  "org",
  "net",
  "edu",
  "gov",
  "mil",
  "int",
  "io",
  "ai",
  "co",
  "dev",
  "xyz",
  "gg",
  "tv",
  "wiki",
  "icu",
  "biz",
  "site",
  "online",
  "tech",
  "cloud",
  "blog",
  "news",
  "vip",
  "pub",
  "wang",
  "xin",
  "ltd",
  "cn",
  "hk",
  "tw",
  "mo",
  "jp",
  "kr",
  "sg",
  "th",
  "vn",
  "ph",
  "au",
  "nz",
  "uk",
  "de",
  "fr",
  "es",
  "pt",
  "nl",
  "ch",
  "se",
  "dk",
  "fi",
  "ie",
  "cz",
  "sk",
  "hu",
  "ro",
  "bg",
  "gr",
  "tr",
  "ua",
  "ru",
  "kz",
  "il",
  "ae",
  "sa",
  "za",
  "eg",
  "us",
  "ca",
  "mx",
  "br",
  "ar",
  "cl",
  "pe",
  "eu",
  "ly",
  "fm",
  "im",
  "la",
  "ws",
  "cx",
  "vc",
  "nu",
  "ac",
  "sc",
  "ee",
  "lv",
  "lt",
  "si",
  "hr",
  "cy",
  "mt",
  "li",
  "lu",
  "su",
]);

const TIER2_BARE_TLDS = new Set([
  "rs",
  "sh",
  "so",
  "md",
  "py",
  "pl",
  "cc",
  "app",
  "zip",
  "mov",
  "be",
  "me",
  "to",
  "id",
  "in",
  "is",
  "it",
  "at",
  "by",
  "no",
  "my",
  "am",
  "as",
  "do",
  "or",
  "gl",
  "name",
  "info",
  "top",
  "page",
  "link",
  "live",
  "store",
  "shop",
  "work",
  "space",
  "pro",
  "club",
  "fun",
  "run",
  "one",
  "plus",
  "life",
  "art",
  "world",
  "today",
  "zone",
  "studio",
  "design",
  "media",
  "press",
  "tools",
  "chat",
  "social",
  "email",
  "video",
  "music",
  "games",
  "guide",
  "help",
  "support",
  "tips",
  "show",
  "watch",
  "stream",
  "home",
  "house",
  "city",
  "team",
  "group",
  "company",
  "digital",
  "network",
  "systems",
  "solutions",
  "services",
  "agency",
  "center",
  "academy",
  "school",
  "bio",
  "eco",
  "mobi",
  "asia",
  "tel",
  "jobs",
  "travel",
  "coop",
  "aero",
  "museum",
  "ren",
]);

export interface ExtractedTextLinks {
  urls: string[];
  onlySingleLink: boolean;
  totalUniqueCount: number;
}

function isUrlStopChar(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return code < 0x20 || /\s/.test(ch) || STOP_CHARS.has(ch);
}

function isAscii(ch: string): boolean {
  return (ch.codePointAt(0) ?? 0) <= 0x7f;
}

function isAsciiWhitespace(ch: string): boolean {
  return isAscii(ch) && /\s/.test(ch);
}

function prevChar(text: string, pos: number): { ch: string; index: number } | null {
  if (pos <= 0) {
    return null;
  }
  const low = text.charCodeAt(pos - 1);
  if (low >= 0xdc00 && low <= 0xdfff && pos >= 2) {
    const high = text.charCodeAt(pos - 2);
    if (high >= 0xd800 && high <= 0xdbff) {
      return { ch: text.slice(pos - 2, pos), index: pos - 2 };
    }
  }
  return { ch: text.slice(pos - 1, pos), index: pos - 1 };
}

function nextChar(text: string, pos: number): string | null {
  if (pos >= text.length) {
    return null;
  }
  const cp = text.codePointAt(pos);
  if (cp === undefined) {
    return null;
  }
  return String.fromCodePoint(cp);
}

function scanUrlEnd(text: string, afterScheme: number): number {
  let pos = afterScheme;
  while (pos < text.length) {
    const ch = nextChar(text, pos);
    if (!ch || isUrlStopChar(ch)) {
      return pos;
    }
    pos += ch.length;
  }
  return text.length;
}

function trimTrailingPunctuation(raw: string): string {
  let candidate = raw;
  while (candidate.length > 0) {
    const last = candidate[candidate.length - 1];
    if (TRAILING_PUNCTUATION.has(last)) {
      candidate = candidate.slice(0, -1);
      continue;
    }
    if (last === ")") {
      const closes = (candidate.match(/\)/g) ?? []).length;
      const opens = (candidate.match(/\(/g) ?? []).length;
      if (closes > opens) {
        candidate = candidate.slice(0, -1);
        continue;
      }
    }
    if (last === "]") {
      const closes = (candidate.match(/\]/g) ?? []).length;
      const opens = (candidate.match(/\[/g) ?? []).length;
      if (closes > opens) {
        candidate = candidate.slice(0, -1);
        continue;
      }
    }
    break;
  }
  return candidate;
}

function normalizeSchemePrefix(raw: string): string {
  const lower8 = raw.slice(0, 8).toLowerCase();
  if (lower8 === "https://") {
    return `https://${raw.slice(8)}`;
  }
  const lower7 = raw.slice(0, 7).toLowerCase();
  if (lower7 === "http://") {
    return `http://${raw.slice(7)}`;
  }
  return raw;
}

function hasValidAuthorityPort(authority: string): boolean {
  let hostRemainder = authority;
  if (authority.startsWith("[")) {
    const close = authority.indexOf("]");
    if (close === -1) {
      return false;
    }
    hostRemainder = authority.slice(close + 1);
  }
  const colon = hostRemainder.indexOf(":");
  if (colon === -1) {
    return true;
  }
  const portText = hostRemainder.slice(colon + 1);
  if (portText === "") {
    return true;
  }
  if (!/^\d+$/.test(portText)) {
    return false;
  }
  const port = Number(portText);
  return port >= 1 && port <= 65535;
}

function validateNormalizedHttpUrl(raw: string): string | null {
  const candidate = normalizeSchemePrefix(raw.trim());
  if (!candidate || candidate.length > MAX_URL_LENGTH) {
    return null;
  }
  if (/[\u0000-\u001f\s]/.test(candidate)) {
    return null;
  }
  try {
    const parsed = new URL(candidate);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    if (!parsed.hostname || parsed.username || parsed.password) {
      return null;
    }
    // Reject bare userinfo `@` without password (e.g. https://user@example.com)
    const afterScheme = candidate.replace(/^https?:\/\//i, "");
    const authority = afterScheme.split(/[/?#]/, 1)[0] ?? "";
    if (authority.includes("@") || !hasValidAuthorityPort(authority)) {
      return null;
    }
    return candidate;
  } catch {
    return null;
  }
}

function explicitSchemeAt(text: string, pos: number): number {
  const head8 = text.slice(pos, pos + 8).toLowerCase();
  if (head8 === "https://") {
    return 8;
  }
  const head7 = text.slice(pos, pos + 7).toLowerCase();
  if (head7 === "http://") {
    return 7;
  }
  return 0;
}

function isInvalidExplicitSchemePrev(text: string, start: number): boolean {
  const prev = prevChar(text, start);
  if (!prev) {
    return false;
  }
  if (/^[A-Za-z0-9_]$/.test(prev.ch)) {
    return true;
  }
  if (prev.ch === ":") {
    const beforeColon = prevChar(text, prev.index);
    return Boolean(beforeColon && /^[A-Za-z0-9+.\-_:]$/.test(beforeColon.ch));
  }
  return false;
}

function isInvalidBareDomainPrev(text: string, start: number): boolean {
  const prev = prevChar(text, start);
  if (!prev) {
    return false;
  }
  if (/^[A-Za-z0-9_\-./\\@#$%&+=~]$/.test(prev.ch)) {
    return true;
  }
  if (prev.ch === ":") {
    const beforeColon = prevChar(text, prev.index);
    return Boolean(
      beforeColon && isAscii(beforeColon.ch) && !isAsciiWhitespace(beforeColon.ch),
    );
  }
  return false;
}

interface BareDomainCandidate {
  rawEnd: number;
  hasExplicitPort: boolean;
  hasExplicitSuffix: boolean;
}

function isValidBareDomainRightBoundary(text: string, pos: number): boolean {
  const ch = nextChar(text, pos);
  if (!ch) {
    return true;
  }
  if (!isAscii(ch) || /\s/.test(ch) || isUrlStopChar(ch)) {
    return true;
  }
  if (",;!?)]".includes(ch)) {
    return true;
  }
  if (ch === ":" || ch === ".") {
    const after = nextChar(text, pos + ch.length);
    return !after || !isAscii(after) || /\s/.test(after);
  }
  return false;
}

function scanBareDomainCandidate(
  text: string,
  start: number,
): BareDomainCandidate | null {
  let authorityHostEnd = start;
  let sawDot = false;
  while (authorityHostEnd < text.length) {
    const ch = text[authorityHostEnd];
    if (/^[A-Za-z0-9.\-]$/.test(ch)) {
      if (ch === ".") {
        sawDot = true;
      }
      authorityHostEnd += 1;
    } else {
      break;
    }
  }
  if (!sawDot) {
    return null;
  }

  let hasExplicitPort = false;
  let authorityEnd = authorityHostEnd;
  if (
    text[authorityHostEnd] === ":" &&
    authorityHostEnd + 1 < text.length &&
    /^\d$/.test(text[authorityHostEnd + 1])
  ) {
    let portEnd = authorityHostEnd + 1;
    while (portEnd < text.length && /^\d$/.test(text[portEnd])) {
      portEnd += 1;
    }
    hasExplicitPort = true;
    authorityEnd = portEnd;
  }

  const nextCh = text[authorityEnd];
  if (nextCh === "/" || nextCh === "?" || nextCh === "#") {
    const rawEnd = scanUrlEnd(text, authorityEnd);
    return {
      rawEnd,
      hasExplicitPort,
      hasExplicitSuffix: true,
    };
  }

  if (!isValidBareDomainRightBoundary(text, authorityEnd)) {
    return null;
  }

  return {
    rawEnd: authorityEnd,
    hasExplicitPort,
    hasExplicitSuffix: false,
  };
}

function isTier1BareTld(tld: string): boolean {
  if (TIER1_BARE_TLDS.has(tld)) {
    return true;
  }
  return (
    tld.startsWith("xn--") &&
    tld.length >= 6 &&
    /^[a-z0-9-]+$/.test(tld) &&
    !tld.endsWith("-")
  );
}

function validateBareDomainCandidate(
  raw: string,
  hasExplicitPort: boolean,
  hasExplicitSuffix: boolean,
): string | null {
  if (!raw) {
    return null;
  }
  const authority = raw.split(/[/?#]/, 1)[0] ?? raw;
  const host = authority.split(":", 1)[0] ?? authority;
  if (!host || host.length > 253) {
    return null;
  }

  const segments = host.split(".");
  if (segments.length < 2) {
    return null;
  }
  for (const segment of segments) {
    if (
      segment.length === 0 ||
      segment.length > 63 ||
      segment.startsWith("-") ||
      segment.endsWith("-") ||
      !/^[A-Za-z0-9-]+$/.test(segment)
    ) {
      return null;
    }
  }

  const tld = (segments[segments.length - 1] ?? "").toLowerCase();
  const hostLower = host.toLowerCase();
  const allowed =
    isTier1BareTld(tld) ||
    (TIER2_BARE_TLDS.has(tld) &&
      (hostLower.startsWith("www.") || hasExplicitPort || hasExplicitSuffix));
  if (!allowed) {
    return null;
  }

  return validateNormalizedHttpUrl(`https://${raw}`);
}

export function extractTextLinks(text: string): ExtractedTextLinks {
  const urls: string[] = [];
  const seen = new Set<string>();
  let firstSpan: [number, number] | null = null;
  let validMatchCount = 0;

  let cursor = 0;
  while (cursor < text.length) {
    const schemeLen = explicitSchemeAt(text, cursor);
    if (schemeLen > 0) {
      if (isInvalidExplicitSchemePrev(text, cursor)) {
        cursor += schemeLen;
        continue;
      }
      const rawEnd = scanUrlEnd(text, cursor + schemeLen);
      const trimmed = trimTrailingPunctuation(text.slice(cursor, rawEnd));
      const trimmedEnd = cursor + trimmed.length;
      const start = cursor;
      cursor = Math.max(rawEnd, cursor + schemeLen);

      const cleanUrl = validateNormalizedHttpUrl(trimmed);
      if (!cleanUrl) {
        continue;
      }

      validMatchCount += 1;
      if (!firstSpan) {
        firstSpan = [start, trimmedEnd];
      }
      if (!seen.has(cleanUrl) && urls.length < MAX_TEXT_EXTRACTED_LINKS) {
        urls.push(cleanUrl);
      }
      seen.add(cleanUrl);
      continue;
    }

    const ch = nextChar(text, cursor);
    if (!ch) {
      break;
    }
    if (/^[A-Za-z0-9]$/.test(ch) && !isInvalidBareDomainPrev(text, cursor)) {
      const candidate = scanBareDomainCandidate(text, cursor);
      if (candidate) {
        const rawEnd = candidate.rawEnd;
        const trimmed = trimTrailingPunctuation(text.slice(cursor, rawEnd));
        const trimmedEnd = cursor + trimmed.length;
        const cleanUrl = validateBareDomainCandidate(
          trimmed,
          candidate.hasExplicitPort,
          candidate.hasExplicitSuffix,
        );
        if (cleanUrl) {
          validMatchCount += 1;
          if (!firstSpan) {
            firstSpan = [cursor, trimmedEnd];
          }
          if (!seen.has(cleanUrl) && urls.length < MAX_TEXT_EXTRACTED_LINKS) {
            urls.push(cleanUrl);
          }
          seen.add(cleanUrl);
        }
        cursor = Math.max(rawEnd, cursor + ch.length);
        continue;
      }
    }

    cursor += ch.length;
  }

  let onlySingleLink = false;
  if (validMatchCount === 1 && firstSpan) {
    const prefix = text.slice(0, firstSpan[0]).trim();
    const suffix = text.slice(firstSpan[1]).trim();
    onlySingleLink =
      (prefix === "" && suffix === "") || (prefix === "<" && suffix === ">");
  }

  return {
    urls,
    onlySingleLink,
    totalUniqueCount: seen.size,
  };
}

/**
 * Normalize an explicit or schemeless HTTP(S) URL for desktop submission
 * (`captureUrl` / `testWebTools`), defaulting bare domains to `https://`.
 */
export function normalizeLooseHttpUrl(raw?: string | null): string | null {
  if (!raw) {
    return null;
  }
  const trimmed = raw.trim();
  if (!trimmed || /[\u0000-\u001f\s]/.test(trimmed)) {
    return null;
  }
  if (explicitSchemeAt(trimmed, 0) > 0) {
    return validateNormalizedHttpUrl(trimmed);
  }
  if (trimmed.startsWith("<") || trimmed.endsWith(">")) {
    return null;
  }
  const extracted = extractTextLinks(trimmed);
  if (extracted.onlySingleLink && extracted.urls.length === 1) {
    return extracted.urls[0] ?? null;
  }
  return null;
}

export function safeHttpUrl(raw?: string | null): string | null {
  if (!raw) {
    return null;
  }
  const clean = validateNormalizedHttpUrl(raw);
  if (!clean) {
    return null;
  }
  return clean;
}

export function safeHostname(url: string): string {
  const clean = safeHttpUrl(url);
  if (!clean) {
    return url;
  }
  try {
    return new URL(clean).hostname.toLowerCase() || url;
  } catch {
    return url;
  }
}
