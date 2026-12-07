import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import {
  resetVortexSettings,
  updateVortexSettings,
} from "../lib/vortexSettings";
import { VORTEX_DEFAULTS, VortexIcon } from "./VortexIcon";

describe("VortexIcon 漩涡图标", () => {
  afterEach(() => {
    cleanup();
    resetVortexSettings();
    window.localStorage.clear();
  });
  it("默认参数是用户给定的一组", () => {
    expect(VORTEX_DEFAULTS).toEqual({
      density: 200,
      size: 1,
      outer: 1,
      inner: 0.6,
      speed: 3,
      opacity: 1,
    });
  });

  it("渲染一块装饰用画布，默认浅色主题（白底）", () => {
    const { container } = render(<VortexIcon />);
    const canvas = container.querySelector("canvas");
    expect(canvas).not.toBeNull();
    expect(canvas).toHaveAttribute("aria-hidden", "true");
    expect(canvas).toHaveAttribute("data-theme", "light");
  });

  it("显式传主题时用传入的值；切换主题后跟着变", () => {
    const { container, rerender } = render(<VortexIcon theme="dark" />);
    expect(container.querySelector("canvas")).toHaveAttribute("data-theme", "dark");
    rerender(<VortexIcon theme="light" />);
    expect(container.querySelector("canvas")).toHaveAttribute("data-theme", "light");
  });

  it("跟随 <html data-theme> 的变化", async () => {
    const { container } = render(<VortexIcon />);
    expect(container.querySelector("canvas")).toHaveAttribute("data-theme", "light");
    document.documentElement.dataset.theme = "dark";
    await waitFor(() =>
      expect(container.querySelector("canvas")).toHaveAttribute("data-theme", "dark"),
    );
    delete document.documentElement.dataset.theme;
    await waitFor(() =>
      expect(container.querySelector("canvas")).toHaveAttribute("data-theme", "light"),
    );
  });

  it("没有 2D 上下文、参数变化、静止帧与卸载都不抛错", () => {
    const { container, rerender, unmount } = render(
      <VortexIcon size={34} animated={false} params={{ density: 40 }} />,
    );
    expect(container.querySelector("canvas")).not.toBeNull();
    rerender(<VortexIcon size={60} animated={false} params={{ density: 200, speed: 1 }} />);
    rerender(<VortexIcon size={60} hover press drop params={{ speed: 0 }} />);
    expect(() => unmount()).not.toThrow();
  });

  it("响应用户光点大小、密度与浮窗转速设置，且静态图标不受浮窗转速影响", () => {
    const { container: floating } = render(<VortexIcon animated />);
    const { container: brand } = render(<VortexIcon animated={false} />);

    act(() => {
      updateVortexSettings({ dotSize: 1.5, density: 260, floatSpeed: 4.5 });
    });

    const floatingCanvas = floating.querySelector("canvas");
    const brandCanvas = brand.querySelector("canvas");
    expect(floatingCanvas).toHaveAttribute("data-dot-size", "1.5");
    expect(floatingCanvas).toHaveAttribute("data-density", "260");
    expect(floatingCanvas).toHaveAttribute("data-speed", "4.5");
    expect(brandCanvas).toHaveAttribute("data-dot-size", "1.5");
    expect(brandCanvas).toHaveAttribute("data-density", "260");
    expect(brandCanvas).toHaveAttribute("data-speed", "3");
  });

  it("默认底色与过渡是纯色 + 直接切换；磨砂层默认不显示", () => {
    const { container } = render(<VortexIcon />);
    const canvas = container.querySelector("canvas");
    expect(canvas).toHaveAttribute("data-base", "flat");
    expect(canvas).toHaveAttribute("data-transition", "cut");
    expect(canvas).toHaveAttribute("data-fade-start", "0.5");
    const frost = canvas?.previousElementSibling as HTMLElement;
    expect(frost.style.display).toBe("none");
  });

  it("响应底色、过渡与渐隐起点设置；只有磨砂显示模糊层", () => {
    const { container } = render(<VortexIcon />);
    const canvas = container.querySelector("canvas");
    const frost = canvas?.previousElementSibling as HTMLElement;

    act(() => {
      updateVortexSettings({ base: "full", transition: "dip", fadeStart: 0.6 });
    });
    expect(canvas).toHaveAttribute("data-base", "full");
    expect(canvas).toHaveAttribute("data-transition", "dip");
    expect(canvas).toHaveAttribute("data-fade-start", "0.6");
    expect(frost.style.display).toBe("none");

    act(() => {
      updateVortexSettings({ base: "frost" });
    });
    expect(canvas).toHaveAttribute("data-base", "frost");
    expect(frost.style.display).toBe("block");
  });

  it("六种底色 × 四种过渡 × 两种主题都不抛错", () => {
    const bases = ["flat", "soft", "edge", "full", "frost", "auto"] as const;
    const transitions = ["cut", "fade", "flip", "dip"] as const;
    for (const base of bases) {
      for (const transition of transitions) {
        for (const theme of ["light", "dark"] as const) {
          const { unmount } = render(
            <VortexIcon theme={theme} base={base} transition={transition} animated={false} />,
          );
          expect(() => unmount()).not.toThrow();
        }
      }
    }
  });
});
