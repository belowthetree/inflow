import { t } from "../i18n";
import { isMacOS } from "./platform";

/**
 * 快捷键录制、规范化与校验（前端与 Rust `hotkey.rs` 保持同一套规则）。
 */

export const DEFAULT_QUICK_SEARCH_SHORTCUT = "Alt+Space";

const WINDOWS_PRESET_SHORTCUTS = [
  "Alt+Space",
  "Ctrl+Alt+Space",
  "Ctrl+Shift+Space",
  "Alt+K",
] as const;

const MACOS_PRESET_SHORTCUTS = [
  "Alt+Space",
  "Ctrl+Alt+Space",
  "Win+Shift+Space",
  "Alt+K",
] as const;

/** 返回当前平台常用的快捷搜索预设组合（内部规范格式）。 */
export function getPresetShortcuts(): readonly string[] {
  return isMacOS() ? MACOS_PRESET_SHORTCUTS : WINDOWS_PRESET_SHORTCUTS;
}

/** 将内部规范快捷键（如 `Alt+Space` / `Win+Shift+Space`）格式化为当前平台惯用展示文案。 */
export function formatShortcutForDisplay(canonical: string): string {
  const trimmed = canonical.trim();
  if (!trimmed || !isMacOS()) {
    return trimmed;
  }
  return trimmed
    .split("+")
    .map((part) => {
      const lower = part.trim().toLowerCase();
      if (lower === "alt" || lower === "option") {
        return "Option";
      }
      if (
        lower === "win" ||
        lower === "super" ||
        lower === "meta" ||
        lower === "cmd" ||
        lower === "command"
      ) {
        return "Cmd";
      }
      return part.trim();
    })
    .join("+");
}

const CODE_TO_KEY: Record<string, string> = {
  Space: "Space",
  Tab: "Tab",
  Backquote: "`",
  Minus: "-",
  Equal: "=",
  Slash: "/",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  BracketLeft: "[",
  BracketRight: "]",
};

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "AltLeft",
  "AltRight",
  "ShiftLeft",
  "ShiftRight",
  "MetaLeft",
  "MetaRight",
]);

const MODIFIER_KEYS = new Set(["Control", "Alt", "Shift", "Meta", "OS"]);

function mapCodeToMainKey(code: string, key: string): string | null {
  if (code in CODE_TO_KEY) {
    return CODE_TO_KEY[code]!;
  }
  if (/^Key[A-Z]$/.test(code)) {
    return code.slice(3);
  }
  if (/^Digit[0-9]$/.test(code)) {
    return code.slice(5);
  }
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code;
  }
  if (key === " ") {
    return "Space";
  }
  if (/^[a-zA-Z0-9]$/.test(key)) {
    return key.toUpperCase();
  }
  return null;
}

export interface ParsedShortcutResult {
  canonical: string;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  win: boolean;
  key: string;
}

const VALID_PUNCTUATION = new Set(["`", "-", "=", "/", ";", "'", ",", ".", "[", "]"]);

/** 校验并规范化快捷键字符串（与 Rust `ParsedShortcut::parse` 规则一致）。 */
export function parseQuickSearchShortcut(
  raw: string,
): { ok: true; value: ParsedShortcutResult } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: t("error.shortcut.empty") };
  }

  let ctrl = false;
  let alt = false;
  let shift = false;
  let win = false;
  let mainKey: string | null = null;

  for (const partRaw of trimmed.split("+")) {
    const part = partRaw.trim();
    if (!part) {
      return { ok: false, error: t("error.shortcut.incomplete") };
    }
    const lower = part.toLowerCase();
    if (lower === "ctrl" || lower === "control") {
      if (ctrl) return { ok: false, error: t("error.shortcut.dupCtrl") };
      ctrl = true;
    } else if (lower === "alt" || lower === "option") {
      if (alt) return { ok: false, error: t("error.shortcut.dupAlt") };
      alt = true;
    } else if (lower === "shift") {
      if (shift) return { ok: false, error: t("error.shortcut.dupShift") };
      shift = true;
    } else if (
      lower === "win" ||
      lower === "super" ||
      lower === "meta" ||
      lower === "cmd" ||
      lower === "command"
    ) {
      if (win) return { ok: false, error: t("error.shortcut.dupWin") };
      win = true;
    } else {
      if (mainKey !== null) {
        return { ok: false, error: t("error.shortcut.multipleKeys") };
      }
      const normalized = normalizeMainKeyToken(part);
      if (!normalized) {
        return {
          ok: false,
          error: t("error.shortcut.unsupportedKey", { key: part }),
        };
      }
      mainKey = normalized;
    }
  }

  if (!mainKey) {
    return { ok: false, error: t("error.shortcut.missingKey") };
  }

  if (!ctrl && !alt && !win) {
    const modHint = isMacOS()
      ? t("platform.modHint.macos")
      : t("platform.modHint.windows");
    if (shift) {
      return {
        ok: false,
        error: t("error.shortcut.shiftOnly", { modHint }),
      };
    }
    return {
      ok: false,
      error: t("error.shortcut.missingModifier", { modHint }),
    };
  }

  const parts: string[] = [];
  if (ctrl) parts.push("Ctrl");
  if (alt) parts.push("Alt");
  if (shift) parts.push("Shift");
  if (win) parts.push("Win");
  parts.push(mainKey);
  const canonical = parts.join("+");

  if (isReservedShortcut(ctrl, alt, shift, win, mainKey)) {
    return {
      ok: false,
      error: t("error.shortcut.reserved", {
        shortcut: formatShortcutForDisplay(canonical),
      }),
    };
  }

  return {
    ok: true,
    value: { canonical, ctrl, alt, shift, win, key: mainKey },
  };
}

function normalizeMainKeyToken(token: string): string | null {
  const lower = token.toLowerCase();
  if (lower === "space" || lower === "spacebar") return "Space";
  if (lower === "tab") return "Tab";
  if (lower === "esc" || lower === "escape") return "Escape";
  if (lower === "del" || lower === "delete") return "Delete";
  if (lower === "backquote") return "`";
  if (lower === "minus") return "-";
  if (lower === "equal") return "=";
  if (lower === "slash") return "/";
  if (lower === "semicolon") return ";";
  if (lower === "quote") return "'";
  if (lower === "comma") return ",";
  if (lower === "period") return ".";
  if (lower === "bracketleft") return "[";
  if (lower === "bracketright") return "]";
  if (VALID_PUNCTUATION.has(token)) return token;
  if (/^[a-zA-Z]$/.test(token)) return token.toUpperCase();
  if (/^[0-9]$/.test(token)) return token;
  if (/^f([1-9]|1[0-2])$/i.test(token)) return token.toUpperCase();
  return null;
}

function isReservedShortcut(
  ctrl: boolean,
  alt: boolean,
  shift: boolean,
  win: boolean,
  key: string,
): boolean {
  if (alt && !ctrl && !win && (key === "Tab" || key === "F4" || key === "Escape")) {
    return true;
  }
  if (win && !ctrl && !alt && !shift && key === "L") {
    return true;
  }
  if (ctrl && alt && !win && key === "Delete") {
    return true;
  }
  if (ctrl && shift && !alt && !win && key === "Escape") {
    return true;
  }
  if (isMacOS()) {
    // Cmd+Q, Cmd+W, Cmd+H, Cmd+M, Cmd+Tab, Cmd+Space (Spotlight)
    if (
      win &&
      !ctrl &&
      !alt &&
      !shift &&
      (key === "Q" ||
        key === "W" ||
        key === "H" ||
        key === "M" ||
        key === "Tab" ||
        key === "Space")
    ) {
      return true;
    }
    // Cmd+Option+Escape (Force Quit)
    if (win && alt && !ctrl && !shift && key === "Escape") {
      return true;
    }
  }
  return false;
}

/**
 * 将快捷键录制器捕获到的 `KeyboardEvent` 转换为规范快捷键字符串。
 * 纯修饰键按下返回 `null`（继续等待主键）。
 */
export function shortcutFromKeyboardEvent(
  event: Pick<
    KeyboardEvent,
    "ctrlKey" | "altKey" | "shiftKey" | "metaKey" | "code" | "key"
  >,
): { ok: true; shortcut: string } | { ok: false; error: string } | null {
  if (MODIFIER_CODES.has(event.code) || MODIFIER_KEYS.has(event.key)) {
    return null;
  }
  const mainKey = mapCodeToMainKey(event.code, event.key);
  if (!mainKey) {
    return {
      ok: false,
      error: t("error.shortcut.unsupportedEventKey"),
    };
  }
  const tokens: string[] = [];
  if (event.ctrlKey) tokens.push("Ctrl");
  if (event.altKey) tokens.push("Alt");
  if (event.shiftKey) tokens.push("Shift");
  if (event.metaKey) tokens.push("Win");
  tokens.push(mainKey);

  const parsed = parseQuickSearchShortcut(tokens.join("+"));
  if (!parsed.ok) {
    return { ok: false, error: parsed.error };
  }
  return { ok: true, shortcut: parsed.value.canonical };
}
