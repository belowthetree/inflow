import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { DesktopBridgeError, describeError } from "../bridge/DesktopBridge";
import { memoryErrorMessage } from "../lib/memoryText";
import { secretErrorText } from "../lib/secretErrors";
import {
  ERROR_CODE_KEYS,
  ERROR_REASON_SPECS,
  applyLocaleSettingsSnapshot,
  describeErrorText,
  errorCodeText,
  formatBridgeError,
} from "./index";

const CJK_RE = /[\u4e00-\u9fff]/;
const PLACEHOLDER_RE = /\{[A-Za-z0-9_]+\}/;

const BRIDGE_ONLY_CODES = [
  "ipc_error",
  "core_unavailable",
  "not_found",
  "unauthorized",
  "core_error",
] as const;

function readCoreErrorCodes(): string[] {
  const errorRsPath = path.resolve(
    process.cwd(),
    "../crates/inflow-domain/src/error.rs",
  );
  const source = readFileSync(errorRsPath, "utf8");
  const blockMatch = source.match(/error_codes!\s*\{([\s\S]*?)\n\}/);
  if (!blockMatch) {
    throw new Error("Could not locate error_codes! block in error.rs");
  }
  const codes: string[] = [];
  for (const match of blockMatch[1]!.matchAll(/=>\s*"([a-z0-9_]+)"/g)) {
    codes.push(match[1]!);
  }
  return codes;
}

function setLocale(resolved: "zh-CN" | "en") {
  applyLocaleSettingsSnapshot({
    preference: resolved,
    resolved,
    systemLocale: "zh-CN",
    aiOutputLanguage: "follow_content",
  });
}

describe("errorText catalogs and resolution", () => {
  it("covers all 100 core ErrorCode variants plus 5 bridge-only transport codes", () => {
    const coreCodes = readCoreErrorCodes();
    expect(coreCodes).toHaveLength(100);

    const expected = [...new Set([...coreCodes, ...BRIDGE_ONLY_CODES])].sort();
    expect(expected).toHaveLength(105);
    expect(Object.keys(ERROR_CODE_KEYS).sort()).toEqual(expected);

    for (const code of expected) {
      const zh = errorCodeText(code, "zh-CN");
      const en = errorCodeText(code, "en");
      expect(zh && zh.trim().length > 0, `zh-CN missing: ${code}`).toBe(true);
      expect(en && en.trim().length > 0, `en missing: ${code}`).toBe(true);
      expect(CJK_RE.test(en!), `en contains CJK: ${code} -> ${en}`).toBe(false);
    }
  });

  it("renders every ERROR_REASON_SPECS entry in both locales without leftover placeholders", () => {
    const sampleParams: Record<string, string | number> = {
      shortcut: "Alt+Space",
      modifier: "Ctrl",
      key: "F13",
      min: 2,
      max: 16,
    };

    for (const [reason, spec] of Object.entries(ERROR_REASON_SPECS)) {
      const details: Record<string, unknown> = { reason };
      for (const name of spec.params ?? []) {
        details[name] = sampleParams[name];
      }
      const err = new DesktopBridgeError("raw english detail", "internal_error", details);
      const zh = formatBridgeError(err, "fallback", "zh-CN");
      const en = formatBridgeError(err, "fallback", "en");

      expect(zh.trim().length, `zh empty: ${reason}`).toBeGreaterThan(0);
      expect(en.trim().length, `en empty: ${reason}`).toBeGreaterThan(0);
      expect(PLACEHOLDER_RE.test(zh), `zh placeholder: ${reason} -> ${zh}`).toBe(false);
      expect(PLACEHOLDER_RE.test(en), `en placeholder: ${reason} -> ${en}`).toBe(false);
      expect(CJK_RE.test(en), `en CJK: ${reason} -> ${en}`).toBe(false);
    }
  });

  it("always localizes secret_store_error known reasons and preserves unknown CJK messages in zh-CN", () => {
    const noSecret = new DesktopBridgeError("no secret", "secret_store_error", {
      reason: "no_secret",
    });
    expect(secretErrorText(noSecret)).toBe("这条记录没有保存密码");

    setLocale("en");
    expect(secretErrorText(noSecret)).toBe("No password is stored for this item");

    const unknown = new DesktopBridgeError("保险箱暂时不可用。", "secret_store_error", {
      reason: "other",
    });
    expect(secretErrorText(unknown)).toBe("Unable to access the local vault.");
    expect(CJK_RE.test(secretErrorText(unknown))).toBe(false);

    setLocale("zh-CN");
    expect(secretErrorText(unknown)).toBe("保险箱暂时不可用。");
  });

  it("keeps memoryErrorMessage parity and scopes validation field overrides to memory", () => {
    const conflict = new DesktopBridgeError(
      "记忆条目版本冲突。",
      "memory_revision_conflict",
    );
    expect(memoryErrorMessage(conflict, "fallback")).toBe(
      "条目已被修改，请重新读取",
    );

    const limitErr = new DesktopBridgeError(
      "limit must be between 1 and 200",
      "validation_error",
      { field: "limit" },
    );
    expect(memoryErrorMessage(limitErr, "fallback")).toBe(
      "条目数量必须是 1–100 的整数。",
    );
    expect(describeError(limitErr, "fallback")).toBe(
      "输入校验未通过，请检查填写内容。",
    );

    setLocale("en");
    expect(memoryErrorMessage(conflict, "fallback")).toBe(
      "Entry was modified; please reload",
    );
    expect(memoryErrorMessage(limitErr, "fallback")).toBe(
      "Entry limit must be an integer from 1 to 100.",
    );
  });

  it("preserves specific CJK messages in zh-CN while translating into English under en", () => {
    const cjkValidation = new DesktopBridgeError(
      "分类不能超过 40 个字符。",
      "validation_error",
    );
    expect(describeError(cjkValidation)).toBe("分类不能超过 40 个字符。");

    const hotkeyConflict = new DesktopBridgeError(
      "快捷键 Alt+Space 与应用内其他全局快捷键冲突，请更换其他组合。",
      "validation_error",
      { reason: "hotkey_conflict", shortcut: "Alt+Space" },
    );
    setLocale("en");
    expect(describeError(cjkValidation)).toBe(
      "Validation failed. Please check the entered values.",
    );
    expect(describeError(hotkeyConflict)).toContain("Alt+Space");
    expect(CJK_RE.test(describeError(hotkeyConflict))).toBe(false);

    // Missing required parameter falls back to the generic code template.
    const incomplete = new DesktopBridgeError(
      "快捷键冲突",
      "validation_error",
      { reason: "hotkey_conflict" },
    );
    expect(describeErrorText(incomplete, "fallback", "en")).toBe(
      "Validation failed. Please check the entered values.",
    );
  });

  it("translates raw English errors in zh-CN and preserves safe HTTP status codes", () => {
    const privateErr = new DesktopBridgeError(
      "private items must stay local_only",
      "validation_error",
      { reason: "private_requires_local_only" },
    );
    expect(describeError(privateErr)).toContain("私密条目");

    const httpErr = new DesktopBridgeError(
      "API key unauthorized (HTTP 401)",
      "model_http_error",
      { status: 401 },
    );
    expect(describeError(httpErr)).toContain("HTTP 401");
    expect(CJK_RE.test(describeError(httpErr))).toBe(true);

    setLocale("en");
    expect(describeError(httpErr)).toBe(
      "Model service returned an HTTP error. (HTTP 401)",
    );
  });
});
