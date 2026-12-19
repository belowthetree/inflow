import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import {
  DEFAULT_ICON_SETTINGS,
  ICON_BACKGROUNDS,
  ICON_SETTINGS_STORAGE_KEY,
  ICON_SURFACES,
  getIconPalette,
  getStoredIconSettings,
  isDefaultIconSettings,
  isIconBackground,
  resetIconSettings,
  sanitizeIconSettings,
  updateIconSettings,
  useIconSettings,
} from "./iconSettings";

function readStorage(): string | null {
  return window.localStorage.getItem(ICON_SETTINGS_STORAGE_KEY);
}

describe("iconSettings 图标背景色偏好", () => {
  afterEach(() => {
    window.localStorage.clear();
  });

  it("提供六种背景与两处图标，默认都是透明", () => {
    expect(ICON_BACKGROUNDS.map((option) => option.value)).toEqual([
      "transparent",
      "ink",
      "blue",
      "green",
      "red",
      "white",
    ]);
    expect(ICON_SURFACES.map((surface) => surface.value)).toEqual([
      "app",
      "floating",
    ]);
    expect(DEFAULT_ICON_SETTINGS).toEqual({
      app: "transparent",
      floating: "transparent",
    });
    expect(isDefaultIconSettings(DEFAULT_ICON_SETTINGS)).toBe(true);
    expect(getStoredIconSettings()).toEqual(DEFAULT_ICON_SETTINGS);
  });

  it("每种背景色都有磁贴底、前片、后片三块颜色", () => {
    for (const option of ICON_BACKGROUNDS) {
      expect(getIconPalette(option.value)).toEqual({
        tile: option.tile,
        front: option.front,
        back: option.back,
        edge: option.edge,
      });
    }
    expect(getIconPalette("transparent")).toEqual({
      tile: "transparent",
      front: "#4285F4",
      back: "#FFFFFF",
      edge: null,
    });
    expect(getIconPalette("ink")).toEqual({
      tile: "#0F172A",
      front: "#4285F4",
      back: "#FFFFFF",
      edge: null,
    });
  });

  it("读取时不写 localStorage", () => {
    renderHook(() => useIconSettings());

    expect(readStorage()).toBeNull();
  });

  it("只接受已知的背景色，非法或损坏的存储回退默认值", () => {
    expect(isIconBackground("blue")).toBe(true);
    expect(isIconBackground("purple")).toBe(false);
    expect(isIconBackground(1)).toBe(false);

    expect(sanitizeIconSettings(null)).toEqual(DEFAULT_ICON_SETTINGS);
    expect(sanitizeIconSettings({ app: "purple" })).toEqual(
      DEFAULT_ICON_SETTINGS,
    );
    expect(sanitizeIconSettings({ floating: "white" })).toEqual({
      app: "transparent",
      floating: "white",
    });

    window.localStorage.setItem(ICON_SETTINGS_STORAGE_KEY, "{broken json");
    expect(getStoredIconSettings()).toEqual(DEFAULT_ICON_SETTINGS);
  });

  it("更新只改指定的那一处，并写入 localStorage", () => {
    act(() => {
      updateIconSettings({ app: "white" });
    });

    expect(getStoredIconSettings()).toEqual({
      app: "white",
      floating: "transparent",
    });
    expect(readStorage()).toBe(
      JSON.stringify({ app: "white", floating: "transparent" }),
    );
    expect(isDefaultIconSettings(getStoredIconSettings())).toBe(false);

    act(() => {
      updateIconSettings({ floating: "green" });
    });

    expect(getStoredIconSettings()).toEqual({ app: "white", floating: "green" });
  });

  it("恢复默认会清掉持久化键", () => {
    act(() => {
      updateIconSettings({ app: "red", floating: "blue" });
    });
    expect(readStorage()).not.toBeNull();

    act(() => {
      resetIconSettings();
    });

    expect(getStoredIconSettings()).toEqual(DEFAULT_ICON_SETTINGS);
    expect(readStorage()).toBeNull();
  });

  it("订阅者在本窗口更新与其它窗口的 storage 事件后都重新渲染", () => {
    const { result } = renderHook(() => useIconSettings());
    expect(result.current).toEqual(DEFAULT_ICON_SETTINGS);

    act(() => {
      updateIconSettings({ floating: "red" });
    });
    expect(result.current).toEqual({ app: "transparent", floating: "red" });

    act(() => {
      window.localStorage.setItem(
        ICON_SETTINGS_STORAGE_KEY,
        JSON.stringify({ app: "blue", floating: "blue" }),
      );
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: ICON_SETTINGS_STORAGE_KEY,
          newValue: readStorage(),
        }),
      );
    });
    expect(result.current).toEqual({ app: "blue", floating: "blue" });
  });
});
