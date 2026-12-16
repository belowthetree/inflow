/**
 * Zero-build MV3 localization helpers shared by popup, background, protocol,
 * and rasterizer modules. Reads `browser.i18n` / `chrome.i18n` dynamically so
 * Node.js unit tests can run cleanly with or without a mocked browser runtime.
 */

const NATIVE_ERROR_CODE_KEYS = Object.freeze({
  invalid_url: "nativeErrInvalidUrl",
  input_too_large: "nativeErrInputTooLarge",
  secret_not_supported: "nativeErrSecretNotSupported",
  unsupported_operation: "nativeErrUnsupportedOperation",
  validation_error: "nativeErrValidation",
  desktop_ipc_error: "nativeErrDesktopIpc",
  desktop_starting: "nativeErrDesktopStarting",
});

function getExtensionApi() {
  return globalThis.browser ?? globalThis.chrome;
}

function normalizeSubstitutions(substitutions) {
  if (substitutions === undefined || substitutions === null) {
    return undefined;
  }
  if (Array.isArray(substitutions)) {
    return substitutions.length > 0
      ? substitutions.map((item) => String(item))
      : undefined;
  }
  return [String(substitutions)];
}

function interpolateFallback(template, substitutions) {
  if (!template || !substitutions || substitutions.length === 0) {
    return template;
  }
  return template.replace(/\$(\d+)/g, (match, indexStr) => {
    const idx = Number.parseInt(indexStr, 10) - 1;
    return idx >= 0 && idx < substitutions.length ? substitutions[idx] : match;
  });
}

/** Return the active browser UI language normalized to a BCP 47 tag. */
export function getUiLanguage() {
  try {
    const raw = getExtensionApi()?.i18n?.getUILanguage?.();
    if (typeof raw === "string" && raw.trim()) {
      return raw.trim().replace(/_/g, "-");
    }
  } catch {
    // Fall back to default_locale when browser.i18n is unavailable.
  }
  return "en";
}

/**
 * Look up a localized string from `_locales/<locale>/messages.json`.
 * Falls back to `fallback` (with `$1`, `$2`, ... substitution) when running
 * outside an extension runtime such as Node.js tests.
 */
export function msg(key, substitutions, fallback = "") {
  const subs = normalizeSubstitutions(substitutions);
  try {
    const i18n = getExtensionApi()?.i18n;
    if (typeof i18n?.getMessage === "function") {
      const value = subs ? i18n.getMessage(key, subs) : i18n.getMessage(key);
      if (typeof value === "string" && value.length > 0) {
        return value;
      }
    }
  } catch {
    // Ignore runtime lookup failures and return fallback below.
  }
  return interpolateFallback(fallback, subs);
}

/** Translate `[data-i18n]` text and `[data-i18n-attr]` attributes inside `root`. */
export function applyDocumentI18n(root = globalThis.document) {
  if (!root || typeof root.querySelectorAll !== "function") {
    return;
  }
  const doc = root.ownerDocument ?? root;
  if (doc?.documentElement) {
    doc.documentElement.lang = getUiLanguage();
  }
  for (const el of root.querySelectorAll("[data-i18n]")) {
    const key = el.getAttribute("data-i18n")?.trim();
    if (!key) continue;
    const translated = msg(key);
    if (translated) {
      el.textContent = translated;
    }
  }
  for (const el of root.querySelectorAll("[data-i18n-attr]")) {
    const spec = el.getAttribute("data-i18n-attr") || "";
    for (const entry of spec.split(",")) {
      const trimmed = entry.trim();
      if (!trimmed) continue;
      const colon = trimmed.indexOf(":");
      if (colon <= 0) continue;
      const attr = trimmed.slice(0, colon).trim();
      const key = trimmed.slice(colon + 1).trim();
      if (!attr || !key) continue;
      const translated = msg(key);
      if (translated) {
        el.setAttribute(attr, translated);
      }
    }
  }
}

/**
 * Resolve a Native Messaging (or internal background) response into a localized
 * message following the browser's own locale. Prefers `response.messageKey`
 * (+ `messageParams`), then known `errorCode` keys, then `response.message`,
 * and finally `fallbackKey` / `fallbackText`.
 */
export function formatNativeMessage(response, fallbackKey = "", fallbackText = "") {
  if (typeof response?.messageKey === "string" && response.messageKey.trim()) {
    const translated = msg(response.messageKey.trim(), response.messageParams);
    if (translated) {
      return translated;
    }
  }
  if (!response?.ok && typeof response?.errorCode === "string") {
    const codeKey = NATIVE_ERROR_CODE_KEYS[response.errorCode];
    if (codeKey) {
      const translated = msg(codeKey);
      if (translated) {
        return translated;
      }
    }
  }
  if (typeof response?.message === "string" && response.message.trim()) {
    return response.message;
  }
  return fallbackKey ? msg(fallbackKey, undefined, fallbackText) : fallbackText;
}
