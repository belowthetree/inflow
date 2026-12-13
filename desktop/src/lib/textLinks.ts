/**
 * HTTP(S) link detection and URL safety helpers aligned with Rust
 * `inflow_parsing::webpage::extract_text_links`.
 */

export const MAX_TEXT_EXTRACTED_LINKS = 12;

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

export interface ExtractedTextLinks {
  urls: string[];
  onlySingleLink: boolean;
}

function isUrlStopChar(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return code < 0x20 || /\s/.test(ch) || STOP_CHARS.has(ch);
}

function isAsciiWordOrColon(ch: string | undefined): boolean {
  if (!ch) {
    return false;
  }
  return /[A-Za-z0-9_:]/.test(ch);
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
    if (authority.includes("@")) {
      return null;
    }
    return candidate;
  } catch {
    return null;
  }
}

export function extractTextLinks(text: string): ExtractedTextLinks {
  const urls: string[] = [];
  const seen = new Set<string>();
  let firstSpan: [number, number] | null = null;
  let validMatchCount = 0;

  let cursor = 0;
  while (cursor < text.length) {
    const slice = text.slice(cursor);
    const match = /https?:\/\//i.exec(slice);
    if (!match) {
      break;
    }
    const start = cursor + match.index;
    const schemeLen = match[0].length;
    const prev = start > 0 ? text[start - 1] : undefined;
    if (isAsciiWordOrColon(prev)) {
      cursor = start + schemeLen;
      continue;
    }

    let rawEnd = start + schemeLen;
    while (rawEnd < text.length && !isUrlStopChar(text[rawEnd])) {
      rawEnd += 1;
    }

    const trimmed = trimTrailingPunctuation(text.slice(start, rawEnd));
    const trimmedEnd = start + trimmed.length;
    cursor = Math.max(rawEnd, start + schemeLen);

    const cleanUrl = validateNormalizedHttpUrl(trimmed);
    if (!cleanUrl) {
      continue;
    }

    validMatchCount += 1;
    if (!firstSpan) {
      firstSpan = [start, trimmedEnd];
    }
    if (!seen.has(cleanUrl) && urls.length < MAX_TEXT_EXTRACTED_LINKS) {
      seen.add(cleanUrl);
      urls.push(cleanUrl);
    }
  }

  let onlySingleLink = false;
  if (validMatchCount === 1 && firstSpan) {
    const prefix = text.slice(0, firstSpan[0]).trim();
    const suffix = text.slice(firstSpan[1]).trim();
    onlySingleLink =
      (prefix === "" && suffix === "") || (prefix === "<" && suffix === ">");
  }

  return { urls, onlySingleLink };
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
