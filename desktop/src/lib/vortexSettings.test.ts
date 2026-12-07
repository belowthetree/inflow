import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import {
  DEFAULT_VORTEX_SETTINGS,
  VORTEX_BASE_STYLES,
  VORTEX_SETTINGS_STORAGE_KEY,
  VORTEX_TRANSITIONS,
  getStoredVortexSettings,
  isDefaultVortexSettings,
  resetVortexSettings,
  sanitizeVortexSettings,
  saveVortexSettings,
  updateVortexSettings,
  useVortexSettings,
} from "./vortexSettings";

describe("vortexSettings 漩涡图标与悬浮球偏好", () => {
  afterEach(() => {
    cleanup();
    resetVortexSettings();
    window.localStorage.clear();
  });

  it("未设置时返回默认值，且读取不向 localStorage 写入键", () => {
    expect(window.localStorage.length).toBe(0);
    expect(getStoredVortexSettings()).toEqual(DEFAULT_VORTEX_SETTINGS);
    expect(isDefaultVortexSettings(getStoredVortexSettings())).toBe(true);
    expect(window.localStorage.length).toBe(0);
  });

  it("默认底色与过渡保持现状：纯色 + 直接切换", () => {
    expect(DEFAULT_VORTEX_SETTINGS).toEqual({
      dotSize: 1,
      density: 200,
      floatSpeed: 3,
      base: "flat",
      transition: "cut",
      fadeStart: 0.5,
    });
    expect(VORTEX_BASE_STYLES.map((o) => o.value)).toEqual([
      "flat",
      "soft",
      "edge",
      "full",
      "frost",
      "auto",
    ]);
    expect(VORTEX_TRANSITIONS.map((o) => o.value)).toEqual([
      "cut",
      "fade",
      "flip",
      "dip",
    ]);
  });

  it("越界、非法或缺失字段会被限幅与回退到默认值", () => {
    expect(
      sanitizeVortexSettings({
        dotSize: 99,
        density: 5,
        floatSpeed: -4,
      }),
    ).toEqual({
      dotSize: 2,
      density: 20,
      floatSpeed: 0,
      base: "flat",
      transition: "cut",
      fadeStart: 0.5,
    });

    expect(
      sanitizeVortexSettings({
        dotSize: Number.NaN,
        density: 260.4,
        floatSpeed: 12,
      }),
    ).toEqual({
      dotSize: 1,
      density: 260,
      floatSpeed: 6,
      base: "flat",
      transition: "cut",
      fadeStart: 0.5,
    });

    window.localStorage.setItem(VORTEX_SETTINGS_STORAGE_KEY, "{broken json");
    expect(getStoredVortexSettings()).toEqual(DEFAULT_VORTEX_SETTINGS);
  });

  it("底色、过渡、渐隐起点：非法值回退，越界限幅", () => {
    expect(
      sanitizeVortexSettings({
        base: "neon" as never,
        transition: "spin" as never,
        fadeStart: 9,
      }),
    ).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      fadeStart: 0.85,
    });
    expect(
      sanitizeVortexSettings({
        base: "full",
        transition: "dip",
        fadeStart: 0.1,
      }),
    ).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      base: "full",
      transition: "dip",
      fadeStart: 0.3,
    });
    expect(sanitizeVortexSettings({ fadeStart: 0.63 }).fadeStart).toBe(0.63);
  });

  it("旧版本存储（只有三项）读出来会补上新字段的默认值", () => {
    window.localStorage.setItem(
      VORTEX_SETTINGS_STORAGE_KEY,
      JSON.stringify({ dotSize: 1.2, density: 150, floatSpeed: 2 }),
    );
    expect(getStoredVortexSettings()).toEqual({
      dotSize: 1.2,
      density: 150,
      floatSpeed: 2,
      base: "flat",
      transition: "cut",
      fadeStart: 0.5,
    });
    expect(isDefaultVortexSettings(getStoredVortexSettings())).toBe(false);
  });

  it("save / update / reset 会持久化、通知订阅方并在重置时清除存储键", () => {
    const { result } = renderHook(() => useVortexSettings());
    expect(result.current).toEqual(DEFAULT_VORTEX_SETTINGS);

    act(() => {
      updateVortexSettings({ dotSize: 1.4, density: 280 });
    });
    expect(result.current).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      dotSize: 1.4,
      density: 280,
    });
    expect(
      JSON.parse(
        window.localStorage.getItem(VORTEX_SETTINGS_STORAGE_KEY) ?? "null",
      ),
    ).toEqual(result.current);

    act(() => {
      updateVortexSettings({ base: "full", transition: "fade", fadeStart: 0.6 });
    });
    expect(result.current).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      dotSize: 1.4,
      density: 280,
      base: "full",
      transition: "fade",
      fadeStart: 0.6,
    });

    act(() => {
      saveVortexSettings({ dotSize: 0.75, density: 120, floatSpeed: 0 });
    });
    expect(result.current).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      dotSize: 0.75,
      density: 120,
      floatSpeed: 0,
    });
    expect(isDefaultVortexSettings(result.current)).toBe(false);

    act(() => {
      resetVortexSettings();
    });
    expect(result.current).toEqual(DEFAULT_VORTEX_SETTINGS);
    expect(window.localStorage.getItem(VORTEX_SETTINGS_STORAGE_KEY)).toBeNull();
  });

  it("跨窗口 storage 事件会触发实时同步", () => {
    const { result } = renderHook(() => useVortexSettings());
    expect(result.current).toEqual(DEFAULT_VORTEX_SETTINGS);

    const payload = JSON.stringify({
      dotSize: 1.5,
      density: 320,
      floatSpeed: 4.5,
      base: "edge",
      transition: "flip",
      fadeStart: 0.4,
    });
    window.localStorage.setItem(VORTEX_SETTINGS_STORAGE_KEY, payload);

    act(() => {
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: VORTEX_SETTINGS_STORAGE_KEY,
          newValue: payload,
        }),
      );
    });

    expect(result.current).toEqual({
      dotSize: 1.5,
      density: 320,
      floatSpeed: 4.5,
      base: "edge",
      transition: "flip",
      fadeStart: 0.4,
    });
  });
});
