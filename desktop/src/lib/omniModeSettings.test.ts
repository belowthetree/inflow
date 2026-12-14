import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import {
  DEFAULT_OMNI_MODE,
  OMNI_MODES,
  OMNI_MODE_STORAGE_KEY,
  getStoredOmniMode,
  isOmniManualMode,
  resetOmniMode,
  updateOmniMode,
  useOmniMode,
} from "./omniModeSettings";

function readStorage(): string | null {
  return window.localStorage.getItem(OMNI_MODE_STORAGE_KEY);
}

describe("omniModeSettings 统一输入台档位记忆", () => {
  afterEach(() => {
    window.localStorage.clear();
  });

  it("提供四档模式且首次默认自动识别", () => {
    expect(OMNI_MODES.map((m) => m.value)).toEqual([
      "auto",
      "search",
      "capture_text",
      "capture_secret",
    ]);
    expect(DEFAULT_OMNI_MODE).toBe("auto");
    expect(getStoredOmniMode()).toBe("auto");
  });

  it("读取时不写 localStorage", () => {
    renderHook(() => useOmniMode());

    expect(readStorage()).toBeNull();
  });

  it("非法或损坏的存储值回退默认自动识别", () => {
    expect(isOmniManualMode("search")).toBe(true);
    expect(isOmniManualMode("invalid")).toBe(false);
    expect(isOmniManualMode(42)).toBe(false);

    window.localStorage.setItem(OMNI_MODE_STORAGE_KEY, "{broken json");
    expect(getStoredOmniMode()).toBe("auto");

    window.localStorage.setItem(OMNI_MODE_STORAGE_KEY, "unknown_mode");
    expect(getStoredOmniMode()).toBe("auto");
  });

  it("记住上一次手动选择的档位并支持恢复默认", () => {
    act(() => {
      updateOmniMode("capture_text");
    });
    expect(getStoredOmniMode()).toBe("capture_text");
    expect(readStorage()).toBe("capture_text");

    act(() => {
      updateOmniMode("capture_secret");
    });
    expect(getStoredOmniMode()).toBe("capture_secret");

    act(() => {
      resetOmniMode();
    });
    expect(getStoredOmniMode()).toBe("auto");
    expect(readStorage()).toBeNull();
  });

  it("订阅者在本窗口更新与其他窗口 storage 事件后实时同步", () => {
    const { result } = renderHook(() => useOmniMode());
    expect(result.current[0]).toBe("auto");

    act(() => {
      result.current[1]("search");
    });
    expect(result.current[0]).toBe("search");

    act(() => {
      window.localStorage.setItem(OMNI_MODE_STORAGE_KEY, "capture_secret");
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: OMNI_MODE_STORAGE_KEY,
          newValue: "capture_secret",
        }),
      );
    });
    expect(result.current[0]).toBe("capture_secret");
  });
});
