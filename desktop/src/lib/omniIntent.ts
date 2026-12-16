import type { OmniManualMode } from "./omniModeSettings";
import { extractTextLinks } from "./textLinks";

/** 自动判定长文（进入添加信息态）的最小字符数阈值。 */
export const AUTO_LONG_TEXT_LENGTH = 80;

export interface SecretCandidate {
  candidateDescription: string;
  candidateSecret: string;
  rawInput: string;
  reason: "labeled" | "known_prefix" | "high_complexity";
}

export type OmniResolvedIntent =
  | { kind: "idle" }
  | { kind: "search" }
  | { kind: "secret_confirm"; candidate: SecretCandidate }
  | { kind: "secret"; fromAutoConfirm: boolean }
  | { kind: "url"; normalizedUrl: string }
  | { kind: "capture_text"; reason: "manual" | "multiline" | "long_text" };

export interface ResolveOmniIntentOptions {
  /** 用户已在当前草稿中确认将候选项作为密码收入。 */
  confirmedSecret?: boolean;
  /** 用户在当前草稿中点击「不是密码」所忽略的候选凭据值。 */
  ignoredSecretToken?: string | null;
  /** 用户显式选择按搜索处理当前非空内容（覆盖自动网页/长文判断）。 */
  forceSearch?: boolean;
}

const KNOWN_SECRET_TOKEN_RE =
  /^(?:sk-(?:proj-|live-|test-|ant-)?[A-Za-z0-9_-]{12,}|gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}|(?:glpat-|npm_|hf_|AIza)[A-Za-z0-9_-]{12,}|eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})$/;

const LABELED_SECRET_RE =
  // i18n-allow: multilingual secret keyword regex
  /((?:密码|口令|密钥|通行码|pin码?|passcode|password|passwd|pwd|secret|token|api[_-]?key|apikey|access[_-]?key))\s*(?:([:：=])\s*(\S{4,})|\s+(\S{4,}))/gi;

const TRAILING_CJK_PUNCT_RE = /[，。；！？、】）》」』]+$/;
const TRAILING_ASCII_SENTENCE_PUNCT_RE = /[,.;:!?]+$/;
const KNOWN_SECRET_LEADING_WRAP_RE = /^[\s"'`“‘(\[{<「【（《]+/;
const KNOWN_SECRET_TRAILING_WRAP_RE =
  /[\s"'`”’)\]}.,;:!?，。；！？、》」】）>]+$/;
const STRONG_SYMBOL_RE = /[!@#$%^&*+=~?/|\\;:'",<>()[\]{}`]/;

const WRAPPER_PAIRS: ReadonlyArray<readonly [string, string]> = [
  ['"', '"'],
  ["'", "'"],
  ["`", "`"],
  ["“", "”"],
  ["‘", "’"],
  ["(", ")"],
  ["[", "]"],
  ["<", ">"],
  ["「", "」"],
  ["【", "】"],
  ["（", "）"],
  ["《", "》"],
];

function isKnownUrlSpan(token: string, urlSet: Set<string>): boolean {
  if (/^https?:\/\//i.test(token)) {
    return true;
  }
  const stripped = token.replace(/^[<("'`]+|[>)"'`,，。；！？]+$/g, "");
  if (!stripped) {
    return false;
  }
  if (urlSet.has(stripped) || urlSet.has(`https://${stripped}`)) {
    return true;
  }
  return extractTextLinks(stripped).onlySingleLink;
}

function isNonSecretFormatToken(token: string, urlSet: Set<string>): boolean {
  if (!token) {
    return true;
  }
  if (isKnownUrlSpan(token, urlSet)) {
    return true;
  }
  // 本机路径（Windows / POSIX）
  if (/^[A-Za-z]:[\\/]/.test(token) || /^~?\//.test(token)) {
    return true;
  }
  // 邮箱地址
  if (/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(token)) {
    return true;
  }
  // 日期 / 时间戳
  if (
    /^\d{4}[-/.]\d{1,2}[-/.]\d{1,2}(?:[T\s]\d{1,2}:\d{2}(?::\d{2})?)?$/.test(
      token,
    )
  ) {
    return true;
  }
  // 软件版本号
  if (/^v?\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(token)) {
    return true;
  }
  // IPv4 / IPv4:port
  if (/^\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5})?$/.test(token)) {
    return true;
  }
  // UUID
  if (
    /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(
      token,
    )
  ) {
    return true;
  }
  return false;
}

function stripWrappingQuotesAndTrailingPunct(token: string): string {
  let result = token.replace(TRAILING_CJK_PUNCT_RE, "");
  let changed = true;
  while (changed && result.length >= 2) {
    changed = false;
    const withoutOuterAscii = result.replace(TRAILING_ASCII_SENTENCE_PUNCT_RE, "");
    for (const [open, close] of WRAPPER_PAIRS) {
      if (result.startsWith(open) && result.endsWith(close)) {
        result = result
          .slice(open.length, result.length - close.length)
          .replace(TRAILING_CJK_PUNCT_RE, "");
        changed = true;
        break;
      }
      if (
        withoutOuterAscii.length >= open.length + close.length &&
        withoutOuterAscii !== result &&
        withoutOuterAscii.startsWith(open) &&
        withoutOuterAscii.endsWith(close)
      ) {
        result = withoutOuterAscii
          .slice(open.length, withoutOuterAscii.length - close.length)
          .replace(TRAILING_CJK_PUNCT_RE, "");
        changed = true;
        break;
      }
    }
  }
  if (!KNOWN_SECRET_TOKEN_RE.test(result)) {
    const trimmedAscii = result.replace(TRAILING_ASCII_SENTENCE_PUNCT_RE, "");
    if (trimmedAscii && KNOWN_SECRET_TOKEN_RE.test(trimmedAscii)) {
      return trimmedAscii;
    }
  }
  return result;
}

function stripKnownSecretToken(token: string): string {
  let result = token;
  let prev: string;
  do {
    prev = result;
    result = result
      .replace(KNOWN_SECRET_LEADING_WRAP_RE, "")
      .replace(KNOWN_SECRET_TRAILING_WRAP_RE, "");
    for (const [open, close] of WRAPPER_PAIRS) {
      if (result.startsWith(open) && result.endsWith(close)) {
        result = result.slice(open.length, result.length - close.length);
      }
    }
  } while (result !== prev);
  return result;
}

function cleanupDescriptionFromSpan(
  rawInput: string,
  spanStart: number,
  spanEnd: number,
): string {
  const before = rawInput
    .slice(0, spanStart)
    .replace(/[\s:：=,\-—，；;]+$/g, "");
  const after = rawInput
    .slice(spanEnd)
    .replace(/^[\s:：=,\-—，；;]+/g, "");
  if (!before) {
    return after.trim();
  }
  if (!after) {
    return before.trim();
  }
  const hasLineBreak =
    /\r|\n/.test(rawInput.slice(spanStart, spanEnd)) ||
    /\r|\n/.test(before) ||
    /\r|\n/.test(after);
  return `${before}${hasLineBreak ? "\n" : " "}${after}`.trim();
}

function collectUrlSet(rawInput: string): Set<string> {
  const set = new Set<string>();
  const { urls } = extractTextLinks(rawInput);
  for (const url of urls) {
    set.add(url);
    set.add(url.replace(/^https?:\/\//i, ""));
  }
  for (const match of rawInput.matchAll(/https?:\/\/\S+/gi)) {
    set.add(match[0]);
  }
  return set;
}

function scanWhitespaceTokens(
  rawInput: string,
): Array<{ token: string; start: number; end: number }> {
  const tokens: Array<{ token: string; start: number; end: number }> = [];
  for (const match of rawInput.matchAll(/\S+/g)) {
    if (match.index === undefined) continue;
    tokens.push({
      token: match[0],
      start: match.index,
      end: match.index + match[0].length,
    });
  }
  return tokens;
}

function looksLikeSpaceSeparatedSecret(value: string): boolean {
  if (!/[A-Za-z0-9]/.test(value)) {
    return false;
  }
  if (/[\u4e00-\u9fff]/.test(value)) {
    return false;
  }
  if (KNOWN_SECRET_TOKEN_RE.test(value)) {
    return true;
  }
  // 防止 "password reset"、"token limit" 等纯小写英文查询词误触
  if (/^[a-z]+$/.test(value)) {
    return false;
  }
  const hasDigit = /\d/.test(value);
  const hasUpper = /[A-Z]/.test(value);
  const hasLower = /[a-z]/.test(value);
  const hasSymbol = /[^A-Za-z0-9]/.test(value);
  return hasDigit || hasSymbol || (hasUpper && hasLower);
}

function isUnlabeledHighComplexitySecret(token: string): boolean {
  if (!/^[\x21-\x7E]{8,128}$/.test(token)) {
    return false;
  }
  const hasUpper = /[A-Z]/.test(token);
  const hasLower = /[a-z]/.test(token);
  const hasDigit = /\d/.test(token);
  const hasStrongSymbol = STRONG_SYMBOL_RE.test(token);
  const classCount =
    (hasUpper ? 1 : 0) +
    (hasLower ? 1 : 0) +
    (hasDigit ? 1 : 0) +
    (hasStrongSymbol ? 1 : 0);

  if (classCount >= 3 && hasStrongSymbol && token.length >= 8) {
    return true;
  }
  // 不含强符号时，仅在同时包含大小写+数字且长度 >= 10 且非普通驼峰词+短版本号时命中
  if (hasUpper && hasLower && hasDigit && token.length >= 10) {
    if (/^[A-Z][a-z]+(?:[A-Z][a-z]+)*\d{1,3}$/.test(token)) {
      return false;
    }
    return true;
  }
  return false;
}

/**
 * 同步检测输入文本中是否包含类密码凭据，并拆出候选描述与凭据明文。
 *
 * 负规则优先排除：
 * 1. 纯网页链接（交由优先级 2 处理）；
 * 2. 仅含「密码 / 口令」等查询词而无凭据值的搜索词（如 `"密码"`、`"测试服务器密码"`）；
 * 3. 本机文件路径、日期、版本号、IP、UUID、邮箱。
 */
export function detectPasswordCandidate(
  rawInput: string,
): SecretCandidate | null {
  if (!rawInput.trim()) {
    return null;
  }
  // 负规则：纯单个链接由 URL 通道接管
  if (extractTextLinks(rawInput).onlySingleLink) {
    return null;
  }

  const urlSet = collectUrlSet(rawInput);
  const tokens = scanWhitespaceTokens(rawInput);
  const urlSpans = tokens.filter((entry) => isKnownUrlSpan(entry.token, urlSet));

  // 规则 A：显式键值 / 标签型（如 "公司 Wi-Fi 密码：Kx9#mP2q"、"办公网密码：Kx9#mP2q"、"PIN: 482910"）
  LABELED_SECRET_RE.lastIndex = 0;
  let labeledMatch: RegExpExecArray | null;
  while ((labeledMatch = LABELED_SECRET_RE.exec(rawInput)) !== null) {
    const full = labeledMatch[0];
    const keyword = labeledMatch[1] ?? "";
    const explicitSep = labeledMatch[2];
    const rawValue = labeledMatch[3] ?? labeledMatch[4] ?? "";
    const matchStart = labeledMatch.index;

    // 位于完整 URL 片段内部的查询参数（如 https://example.com/auth?token=...）不当作新密码
    if (
      urlSpans.some(
        (span) => matchStart >= span.start && matchStart < span.end,
      )
    ) {
      continue;
    }

    // 英文标签前紧挨字母/数字时不是独立键名（如 mypassword）
    if (
      /^[A-Za-z]/.test(keyword) &&
      matchStart > 0 &&
      /[A-Za-z0-9_]/.test(rawInput[matchStart - 1] ?? "")
    ) {
      continue;
    }

    const cleanedValue = stripWrappingQuotesAndTrailingPunct(rawValue);
    if (cleanedValue.length < 4) {
      continue;
    }
    if (isNonSecretFormatToken(cleanedValue, urlSet)) {
      continue;
    }
    if (explicitSep) {
      // 显式分隔符允许全数字 PIN 等，但仍排除纯中文问句短语（如 "密码：忘记了"）
      if (!/[A-Za-z0-9]/.test(cleanedValue)) {
        continue;
      }
    } else if (!looksLikeSpaceSeparatedSecret(cleanedValue)) {
      continue;
    }

    const valueOffset = labeledMatch.index + full.lastIndexOf(rawValue);
    const spanEnd = valueOffset + rawValue.length;
    const candidateDescription = cleanupDescriptionFromSpan(
      rawInput,
      matchStart,
      spanEnd,
    );
    return {
      candidateDescription,
      candidateSecret: cleanedValue,
      rawInput,
      reason: "labeled",
    };
  }

  // 规则 B：已知高置信密钥前缀（sk- / ghp_ / AKIA / JWT 等）
  for (const entry of tokens) {
    if (isNonSecretFormatToken(entry.token, urlSet)) {
      continue;
    }
    const candidate = stripKnownSecretToken(entry.token);
    if (
      !isNonSecretFormatToken(candidate, urlSet) &&
      KNOWN_SECRET_TOKEN_RE.test(candidate)
    ) {
      return {
        candidateDescription: cleanupDescriptionFromSpan(
          rawInput,
          entry.start,
          entry.end,
        ),
        candidateSecret: candidate,
        rawInput,
        reason: "known_prefix",
      };
    }

    const sepIdx = Math.max(
      entry.token.lastIndexOf("="),
      entry.token.lastIndexOf(":"),
      entry.token.lastIndexOf("："),
    );
    if (sepIdx >= 0) {
      const suffix = stripKnownSecretToken(entry.token.slice(sepIdx + 1));
      if (
        !isNonSecretFormatToken(suffix, urlSet) &&
        KNOWN_SECRET_TOKEN_RE.test(suffix)
      ) {
        return {
          candidateDescription: cleanupDescriptionFromSpan(
            rawInput,
            entry.start + sepIdx,
            entry.end,
          ),
          candidateSecret: suffix,
          rawInput,
          reason: "known_prefix",
        };
      }
    }
  }

  // 规则 C：无标签高复杂度随机密码串
  for (const entry of tokens) {
    if (isNonSecretFormatToken(entry.token, urlSet)) {
      continue;
    }
    const candidate = stripWrappingQuotesAndTrailingPunct(entry.token);
    if (
      !isNonSecretFormatToken(candidate, urlSet) &&
      isUnlabeledHighComplexitySecret(candidate)
    ) {
      return {
        candidateDescription: cleanupDescriptionFromSpan(
          rawInput,
          entry.start,
          entry.end,
        ),
        candidateSecret: candidate,
        rawInput,
        reason: "high_complexity",
      };
    }
  }

  return null;
}

/**
 * 统一输入台总判定器：结合左侧 4 档开关与输入内容，同步决定当前有效意图。
 *
 * 在 `auto` 档下严格按照：
 * 1) 类密码串检测（确认框） →
 * 2) 纯网页链接 →
 * 3) 多行或长文（>= 80 字）→
 * 4) 常规单行搜索
 * 顺序分流。
 */
export function resolveOmniIntent(
  manualMode: OmniManualMode,
  rawInput: string,
  options: ResolveOmniIntentOptions = {},
): OmniResolvedIntent {
  if (manualMode === "search") {
    return rawInput.trim() ? { kind: "search" } : { kind: "idle" };
  }
  if (manualMode === "capture_text") {
    return { kind: "capture_text", reason: "manual" };
  }
  if (manualMode === "capture_secret") {
    return { kind: "secret", fromAutoConfirm: false };
  }

  // auto 模式
  if (options.confirmedSecret) {
    return { kind: "secret", fromAutoConfirm: true };
  }
  const trimmed = rawInput.trim();
  if (!trimmed) {
    return { kind: "idle" };
  }
  if (options.forceSearch) {
    return { kind: "search" };
  }

  // 优先级 1：类密码字符串检测
  const candidate = detectPasswordCandidate(rawInput);
  if (
    candidate &&
    candidate.candidateSecret !== options.ignoredSecretToken
  ) {
    return { kind: "secret_confirm", candidate };
  }

  // 优先级 2：纯网页链接
  const links = extractTextLinks(rawInput);
  if (links.onlySingleLink && links.urls[0]) {
    return { kind: "url", normalizedUrl: links.urls[0] };
  }

  // 优先级 3：多行文本或长文
  if (/\r|\n/.test(rawInput)) {
    return { kind: "capture_text", reason: "multiline" };
  }
  if (trimmed.length >= AUTO_LONG_TEXT_LENGTH) {
    return { kind: "capture_text", reason: "long_text" };
  }

  // 优先级 4：常规单行文本走搜索
  return { kind: "search" };
}
