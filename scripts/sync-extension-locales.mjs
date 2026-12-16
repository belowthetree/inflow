#!/usr/bin/env node
/**
 * Sync `extensions/browser-clipper/_locales/zh_CN/messages.json` to `zh_TW` and
 * `zh_HK` so Chromium/Firefox fall back to Simplified Chinese for all `zh-*`
 * browser locales instead of `default_locale` (`en`).
 *
 * Usage:
 *   node scripts/sync-extension-locales.mjs          # write/update copies
 *   node scripts/sync-extension-locales.mjs --check  # verify byte equality
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const localesRoot = path.resolve(__dirname, "../extensions/browser-clipper/_locales");
const sourcePath = path.join(localesRoot, "zh_CN", "messages.json");
const targetLocales = ["zh_TW", "zh_HK"];
const checkOnly = process.argv.includes("--check");

const sourceBytes = fs.readFileSync(sourcePath);
let outOfSync = false;

for (const locale of targetLocales) {
  const targetDir = path.join(localesRoot, locale);
  const targetPath = path.join(targetDir, "messages.json");
  const existing = fs.existsSync(targetPath) ? fs.readFileSync(targetPath) : null;
  if (existing && existing.equals(sourceBytes)) {
    continue;
  }
  if (checkOnly) {
    console.error(`Out of sync: extensions/browser-clipper/_locales/${locale}/messages.json`);
    outOfSync = true;
  } else {
    fs.mkdirSync(targetDir, { recursive: true });
    fs.writeFileSync(targetPath, sourceBytes);
    console.log(`Synced: extensions/browser-clipper/_locales/${locale}/messages.json`);
  }
}

if (outOfSync) {
  console.error("Run `node scripts/sync-extension-locales.mjs` to update copies.");
  process.exit(1);
}
if (checkOnly) {
  console.log("Extension locale mirrors (zh_TW, zh_HK) are in sync with zh_CN.");
}
