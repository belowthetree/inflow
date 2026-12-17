#!/usr/bin/env node
/**
 * Static i18n guard for `desktop/src/` and desktop HTML entry points.
 *
 * Flags:
 * 1. Hardcoded CJK Han characters (`[\u4e00-\u9fff]`) in non-comment code of
 *    production TS/TSX source files (excluding message catalogs, generated DTOs,
 *    tests, and allowlisted `MockDesktopBridge.ts` demo seed data; `DesktopBridgeInfo`
 *    metadata blocks inside allowlisted files are still strictly enforced).
 * 2. Hardcoded `"zh-CN"` / `'zh-CN'` locale literals in formatting/casing/Intl
 *    calls (checked everywhere outside `desktop/src/i18n/`, including
 *    `MockDesktopBridge.ts`), or stray `"zh-CN"` literals outside the explicit
 *    locale-selector files.
 * 3. Hardcoded CJK Han characters or static `lang="zh-CN"` in the four
 *    desktop entry HTML files (`desktop/{index,floating,quick-search,capture-overlay}.html`).
 *
 * Suppress an intentional line (e.g. multilingual regex or canonical storage
 * category key) by placing `// i18n-allow: <reason>` (or `<!-- i18n-allow: <reason> -->`
 * in HTML) on the same line or the immediately preceding line.
 *
 * Usage:
 *   node scripts/check-i18n.mjs                 # scan desktop/src/ and entry HTMLs
 *   node scripts/check-i18n.mjs <path...>       # scan specific files or dirs
 */

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const REPO_ROOT = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const DESKTOP_DIR = path.join(REPO_ROOT, "desktop");
const DESKTOP_SRC = path.join(DESKTOP_DIR, "src");
const HTML_ENTRY_FILES = [
  "index.html",
  "floating.html",
  "quick-search.html",
  "capture-overlay.html",
];
const HTML_ENTRY_SET = new Set(HTML_ENTRY_FILES);

/**
 * Files allowed to contain CJK demo seed copy (see docs/i18n-design.md §3.2, §10.2).
 * `DesktopBridgeInfo` metadata blocks remain enforced via `BRIDGE_INFO_START_RE`.
 */
const CJK_FILE_ALLOWLIST = new Set(["bridge/MockDesktopBridge.ts"]);

/** Files allowed to reference the literal `"zh-CN"` locale code (e.g. `<option value="zh-CN">`). */
const LOCALE_LITERAL_ALLOWLIST = new Set([
  "components/settings/GeneralSettingsSection.tsx",
  "components/OnboardingGuide.tsx",
  "components/onboarding/OnboardingLanguageSelect.tsx",
]);

const CJK_RE = /[\u4e00-\u9fff]/;
const ZH_CN_LITERAL_RE = /["']zh-CN["']/;
const ZH_CN_HTML_LANG_RE = /\blang\s*=\s*["']zh-CN["']/i;
const ZH_CN_INTL_CALL_RE =
  /(?:toLocale(?:String|DateString|TimeString|LowerCase|UpperCase)|localeCompare|Intl\.[A-Za-z0-9_]+)\s*\([^)\n]*["']zh-CN["']/;
const ALLOW_DIRECTIVE_RE = /i18n-allow\s*:/;
const BRIDGE_INFO_START_RE = /\bDesktopBridgeInfo\s*=/;

function countBraces(line) {
  let delta = 0;
  let quote = null;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (quote !== null) {
      if (ch === "\\") {
        i += 1;
        continue;
      }
      if (ch === quote) {
        quote = null;
      }
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
    } else if (ch === "{") {
      delta += 1;
    } else if (ch === "}") {
      delta -= 1;
    }
  }
  return delta;
}

function toPosix(filePath) {
  return filePath.split(path.sep).join("/");
}

function isSkippedRelative(rel) {
  if (!rel.endsWith(".ts") && !rel.endsWith(".tsx")) {
    return true;
  }
  if (rel.includes(".test.") || rel.includes(".spec.")) {
    return true;
  }
  if (
    rel.startsWith("i18n/messages/") ||
    rel.startsWith("bridge/generated/") ||
    rel.startsWith("test/")
  ) {
    return true;
  }
  return false;
}

function collectFiles(targets) {
  const results = [];
  const seen = new Set();

  function addResult(entry) {
    if (seen.has(entry.absPath)) {
      return;
    }
    seen.add(entry.absPath);
    results.push(entry);
  }

  function walk(absPath) {
    if (!fs.existsSync(absPath)) {
      console.error(`check-i18n: path not found: ${absPath}`);
      process.exitCode = 2;
      return;
    }
    const stat = fs.statSync(absPath);
    if (stat.isDirectory()) {
      for (const entry of fs.readdirSync(absPath, { withFileTypes: true })) {
        if (
          entry.name === "node_modules" ||
          entry.name === "dist" ||
          entry.name === "target" ||
          entry.name === "src-tauri" ||
          entry.name === "e2e"
        ) {
          continue;
        }
        walk(path.join(absPath, entry.name));
      }
      return;
    }
    const relFromDesktop = toPosix(path.relative(DESKTOP_DIR, absPath));
    if (HTML_ENTRY_SET.has(relFromDesktop)) {
      addResult({
        kind: "html",
        absPath,
        rel: `desktop/${relFromDesktop}`,
      });
      return;
    }
    const relFromSrc = toPosix(path.relative(DESKTOP_SRC, absPath));
    if (relFromSrc.startsWith("..") || path.isAbsolute(relFromSrc)) {
      return;
    }
    if (!isSkippedRelative(relFromSrc)) {
      addResult({
        kind: "ts",
        absPath,
        rel: relFromSrc,
        displayPath: `desktop/src/${relFromSrc}`,
      });
    }
  }

  if (targets.length === 0) {
    walk(DESKTOP_SRC);
    for (const htmlFile of HTML_ENTRY_FILES) {
      walk(path.join(DESKTOP_DIR, htmlFile));
    }
  } else {
    for (const target of targets) {
      walk(path.resolve(process.cwd(), target));
    }
  }
  results.sort((a, b) =>
    (a.displayPath ?? a.rel).localeCompare(b.displayPath ?? b.rel),
  );
  return results;
}

/**
 * Strip HTML comments (`<!-- ... -->`) while preserving line count.
 */
function stripHtmlComments(source) {
  return source.replace(/<!--[\s\S]*?-->/g, (comment) =>
    comment.replace(/[^\n]/g, ""),
  );
}

/**
 * Strip JS/TS/JSX block and line comments while preserving line count and
 * avoiding false positives on URLs (`https://`) or English apostrophes in JSX.
 */
function stripComments(source) {
  let out = "";
  const len = source.length;
  let i = 0;
  /** @type {'"' | "'" | "`" | null} */
  let quote = null;

  while (i < len) {
    const ch = source[i];
    const next = i + 1 < len ? source[i + 1] : "";
    const prev = i > 0 ? source[i - 1] : "";

    if (quote !== null) {
      out += ch;
      if (ch === "\\" && i + 1 < len) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === quote || (ch === "\n" && quote !== "`")) {
        quote = null;
      }
      i += 1;
      continue;
    }

    if (ch === "/" && next === "*") {
      i += 2;
      while (i + 1 < len && !(source[i] === "*" && source[i + 1] === "/")) {
        if (source[i] === "\n") {
          out += "\n";
        }
        i += 1;
      }
      i = Math.min(len, i + 2);
      continue;
    }

    if (ch === "/" && next === "/" && prev !== ":") {
      while (i < len && source[i] !== "\n") {
        i += 1;
      }
      continue;
    }

    if (ch === '"' || ch === "`") {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }

    if (ch === "'" && !/[A-Za-z0-9_]/.test(prev)) {
      quote = "'";
      out += ch;
      i += 1;
      continue;
    }

    out += ch;
    i += 1;
  }

  return out;
}

function scanHtmlFile({ absPath, rel }) {
  const raw = fs.readFileSync(absPath, "utf8");
  const rawLines = raw.split(/\r?\n/);
  const codeLines = stripHtmlComments(raw).split(/\r?\n/);
  const violations = [];

  for (let idx = 0; idx < codeLines.length; idx += 1) {
    const code = codeLines[idx] ?? "";
    if (!code.trim()) {
      continue;
    }
    const rawLine = rawLines[idx] ?? "";
    const prevRaw = idx > 0 ? (rawLines[idx - 1] ?? "") : "";
    if (ALLOW_DIRECTIVE_RE.test(rawLine) || ALLOW_DIRECTIVE_RE.test(prevRaw)) {
      continue;
    }

    const lineNo = idx + 1;
    if (CJK_RE.test(code)) {
      violations.push({
        file: rel,
        line: lineNo,
        rule: "no-hardcoded-cjk-html",
        snippet: rawLine.trim().slice(0, 120),
      });
      continue;
    }
    if (ZH_CN_HTML_LANG_RE.test(code)) {
      violations.push({
        file: rel,
        line: lineNo,
        rule: "no-hardcoded-zh-cn-html-lang",
        snippet: rawLine.trim().slice(0, 120),
      });
    }
  }

  return violations;
}

function scanFile(entry) {
  if (entry.kind === "html") {
    return scanHtmlFile(entry);
  }
  const { absPath, rel } = entry;
  const raw = fs.readFileSync(absPath, "utf8");
  const rawLines = raw.split(/\r?\n/);
  const codeLines = stripComments(raw).split(/\r?\n/);
  const violations = [];
  const skipCjk = CJK_FILE_ALLOWLIST.has(rel);
  const inI18nCore = rel.startsWith("i18n/");
  const allowLocaleLiteral =
    inI18nCore ||
    skipCjk ||
    LOCALE_LITERAL_ALLOWLIST.has(rel);

  let bridgeInfoDepth = 0;
  let awaitingBridgeInfoBrace = false;

  for (let idx = 0; idx < codeLines.length; idx += 1) {
    const code = codeLines[idx] ?? "";
    if (!code.trim()) {
      continue;
    }
    const rawLine = rawLines[idx] ?? "";
    const prevRaw = idx > 0 ? (rawLines[idx - 1] ?? "") : "";
    const startsBridgeInfo =
      bridgeInfoDepth === 0 &&
      !awaitingBridgeInfoBrace &&
      BRIDGE_INFO_START_RE.test(code);
    const insideBridgeInfo =
      bridgeInfoDepth > 0 || awaitingBridgeInfoBrace || startsBridgeInfo;
    if (insideBridgeInfo) {
      const delta = countBraces(code);
      if (bridgeInfoDepth === 0 && (startsBridgeInfo || awaitingBridgeInfoBrace)) {
        if (delta > 0) {
          bridgeInfoDepth = delta;
          awaitingBridgeInfoBrace = false;
        } else if (!code.includes("{")) {
          awaitingBridgeInfoBrace = !code.includes(";");
        } else {
          awaitingBridgeInfoBrace = false;
        }
      } else {
        bridgeInfoDepth = Math.max(0, bridgeInfoDepth + delta);
      }
    }
    if (ALLOW_DIRECTIVE_RE.test(rawLine) || ALLOW_DIRECTIVE_RE.test(prevRaw)) {
      continue;
    }

    const lineNo = idx + 1;
    if (skipCjk && insideBridgeInfo && CJK_RE.test(code)) {
      violations.push({
        file: `desktop/src/${rel}`,
        line: lineNo,
        rule: "no-hardcoded-cjk-bridge-info",
        snippet: rawLine.trim().slice(0, 120),
      });
      continue;
    }
    if (!skipCjk && CJK_RE.test(code)) {
      violations.push({
        file: `desktop/src/${rel}`,
        line: lineNo,
        rule: "no-hardcoded-cjk",
        snippet: rawLine.trim().slice(0, 120),
      });
      continue;
    }

    if (!inI18nCore && ZH_CN_INTL_CALL_RE.test(code)) {
      violations.push({
        file: `desktop/src/${rel}`,
        line: lineNo,
        rule: "no-hardcoded-zh-cn-intl",
        snippet: rawLine.trim().slice(0, 120),
      });
      continue;
    }

    if (!allowLocaleLiteral && ZH_CN_LITERAL_RE.test(code)) {
      violations.push({
        file: `desktop/src/${rel}`,
        line: lineNo,
        rule: "no-hardcoded-zh-cn-literal",
        snippet: rawLine.trim().slice(0, 120),
      });
    }
  }

  return violations;
}

const files = collectFiles(process.argv.slice(2));
if (process.exitCode && process.exitCode !== 0) {
  process.exit(process.exitCode);
}

const allViolations = [];
for (const file of files) {
  allViolations.push(...scanFile(file));
}

if (allViolations.length > 0) {
  for (const v of allViolations) {
    console.error(`${v.file}:${v.line}: [${v.rule}] ${v.snippet}`);
  }
  console.error(
    `\ncheck-i18n: found ${allViolations.length} violation(s) across ${files.length} file(s).`,
  );
  process.exit(1);
}

console.log(`check-i18n: OK (${files.length} file(s) scanned, 0 violations).`);
