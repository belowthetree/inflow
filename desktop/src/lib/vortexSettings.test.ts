import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import {
  DEFAULT_VORTEX_SETTINGS,
  VORTEX_SETTINGS_STORAGE_KEY,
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
    });

    window.localStorage.setItem(VORTEX_SETTINGS_STORAGE_KEY, "{broken json");
    expect(getStoredVortexSettings()).toEqual(DEFAULT_VORTEX_SETTINGS);
  });

  it("save / update / reset 会持久化、通知订阅方并在重置时清除存储键", () => {
    const { result } = renderHook(() => useVortexSettings());
    expect(result.current).toEqual(DEFAULT_VORTEX_SETTINGS);

    act(() => {
      updateVortexSettings({ dotSize: 1.4, density: 280 });
    });
    expect(result.current).toEqual({
      dotSize: 1.4,
      density: 280,
      floatSpeed: 3,
    });
    expect(window.localStorage.getItem(VORTEX_SETTINGS_STORAGE_KEY)).toBe(
      JSON.stringify({ dotSize: 1.4, density: 280, floatSpeed: 3 }),
    );

    act(() => {
      saveVortexSettings({ dotSize: 0.75, density: 120, floatSpeed: 0 });
    });
    expect(result.current).toEqual({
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
    });
  });
});
