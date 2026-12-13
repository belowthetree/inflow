import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  ONBOARDING_STORAGE_KEY,
  hasSeenOnboarding,
  markOnboardingSeen,
  resetOnboardingSeen,
} from "./onboarding";

describe("onboarding 初次打开使用说明状态", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("初始返回 false 且读取时不写入 localStorage", () => {
    expect(hasSeenOnboarding()).toBe(false);
    expect(window.localStorage.length).toBe(0);
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();
  });

  it("标记已读后返回 true，重置后恢复 false", () => {
    markOnboardingSeen();
    expect(hasSeenOnboarding()).toBe(true);
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("seen");

    resetOnboardingSeen();
    expect(hasSeenOnboarding()).toBe(false);
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();
  });

  it("非法或损坏的存储值返回 false", () => {
    window.localStorage.setItem(ONBOARDING_STORAGE_KEY, "other");
    expect(hasSeenOnboarding()).toBe(false);

    window.localStorage.setItem(ONBOARDING_STORAGE_KEY, "");
    expect(hasSeenOnboarding()).toBe(false);
  });

  it("localStorage 异常时优雅降级不抛出", () => {
    const getItemSpy = vi
      .spyOn(Storage.prototype, "getItem")
      .mockImplementation(() => {
        throw new Error("storage blocked");
      });
    const setItemSpy = vi
      .spyOn(Storage.prototype, "setItem")
      .mockImplementation(() => {
        throw new Error("storage blocked");
      });
    const removeItemSpy = vi
      .spyOn(Storage.prototype, "removeItem")
      .mockImplementation(() => {
        throw new Error("storage blocked");
      });

    try {
      expect(hasSeenOnboarding()).toBe(false);
      expect(() => markOnboardingSeen()).not.toThrow();
      expect(() => resetOnboardingSeen()).not.toThrow();
    } finally {
      getItemSpy.mockRestore();
      setItemSpy.mockRestore();
      removeItemSpy.mockRestore();
    }
  });
});
