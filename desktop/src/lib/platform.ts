/**
 * 运行时平台识别与跨平台文案辅助工具（Plan §6）。
 *
 * - 通过 `navigator.userAgent` / `navigator.platform` 识别 macOS (`WKWebView`) 与
 *   Windows (`WebView2`)，避免平台分支散落在各个业务组件中。
 * - 注意：jsdom 测试环境在 macOS 宿主机上的 UA 会包含 `(darwin)` 而非 `Macintosh`，
 *   本函数刻意不匹配 `darwin`，保证同一套前端测试在 Windows 与 macOS 上默认行为一致；
 *   macOS 专项单测可通过 `setPlatformOverrideForTest("macos")` 显式覆盖。
 */

import { t } from "../i18n";

export type DesktopPlatform = "macos" | "windows" | "other";

let platformOverride: DesktopPlatform | null = null;

export function setPlatformOverrideForTest(platform: DesktopPlatform | null): void {
  platformOverride = platform;
}

export function detectPlatform(nav?: {
  userAgent?: string;
  platform?: string;
}): DesktopPlatform {
  if (platformOverride !== null) {
    return platformOverride;
  }
  const resolved =
    nav ?? (typeof navigator !== "undefined" ? navigator : undefined);
  if (!resolved) {
    return "other";
  }
  const ua = resolved.userAgent ?? "";
  const plat = resolved.platform ?? "";
  if (/macintosh|mac os x/i.test(ua) || /^mac/i.test(plat)) {
    return "macos";
  }
  if (/windows/i.test(ua) || /^win/i.test(plat)) {
    return "windows";
  }
  return "other";
}

export function isMacOS(): boolean {
  return detectPlatform() === "macos";
}

export function isWindows(): boolean {
  return detectPlatform() === "windows";
}

export function fileManagerLabel(): string {
  return isMacOS()
    ? t("platform.fileManager.macos")
    : t("platform.fileManager.windows");
}

export function secretStorageLabel(): string {
  return isMacOS()
    ? t("platform.secretStorage.macos")
    : t("platform.secretStorage.windows");
}

export function primaryModifierKeyLabel(): string {
  return isMacOS() ? "⌘" : "Ctrl";
}

export function submitShortcutLabel(): string {
  return isMacOS() ? "⌘Enter" : "Ctrl+Enter";
}

export function sidebarToggleShortcutLabel(): string {
  return isMacOS() ? "⌘B" : "Ctrl+B";
}
