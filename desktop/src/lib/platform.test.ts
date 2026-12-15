import { afterEach, describe, expect, it } from "vitest";
import {
  detectPlatform,
  fileManagerLabel,
  isMacOS,
  isWindows,
  primaryModifierKeyLabel,
  secretStorageLabel,
  setPlatformOverrideForTest,
  sidebarToggleShortcutLabel,
  submitShortcutLabel,
} from "./platform";

describe("platform 运行时平台识别与文案工具", () => {
  afterEach(() => {
    setPlatformOverrideForTest(null);
  });

  it("区分 macOS WKWebView、Windows WebView2 与测试宿主机 jsdom UA", () => {
    expect(
      detectPlatform({
        userAgent:
          "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15",
        platform: "MacIntel",
      }),
    ).toBe("macos");

    expect(
      detectPlatform({
        userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        platform: "Win32",
      }),
    ).toBe("windows");

    // macOS 宿主机下 Node/jsdom 默认带 `(darwin)` UA：不能误判为 WKWebView macOS。
    expect(
      detectPlatform({
        userAgent: "Mozilla/5.0 (darwin) AppleWebKit/537.36 jsdom/28.1.0",
        platform: "",
      }),
    ).toBe("other");
  });

  it("根据平台覆盖切换文件管理器、凭据存储与快捷键文案", () => {
    setPlatformOverrideForTest("windows");
    expect(isWindows()).toBe(true);
    expect(isMacOS()).toBe(false);
    expect(fileManagerLabel()).toBe("资源管理器");
    expect(secretStorageLabel()).toBe("本机 DPAPI");
    expect(primaryModifierKeyLabel()).toBe("Ctrl");
    expect(submitShortcutLabel()).toBe("Ctrl+Enter");
    expect(sidebarToggleShortcutLabel()).toBe("Ctrl+B");

    setPlatformOverrideForTest("macos");
    expect(isMacOS()).toBe(true);
    expect(isWindows()).toBe(false);
    expect(fileManagerLabel()).toBe("访达");
    expect(secretStorageLabel()).toBe("系统钥匙串");
    expect(primaryModifierKeyLabel()).toBe("⌘");
    expect(submitShortcutLabel()).toBe("⌘Enter");
    expect(sidebarToggleShortcutLabel()).toBe("⌘B");
  });
});
