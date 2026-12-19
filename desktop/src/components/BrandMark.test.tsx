import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { ICON_SETTINGS_STORAGE_KEY } from "../lib/iconSettings";
import { BrandMark } from "./BrandMark";

describe("BrandMark 品牌标", () => {
  afterEach(() => {
    window.localStorage.clear();
  });

  it("默认按装饰性图形渲染磁贴底与前后两片面片", () => {
    const { container } = render(<BrandMark size={34} />);

    const svg = container.querySelector("svg");
    expect(svg).not.toBeNull();
    expect(svg).toHaveAttribute("width", "34");
    expect(svg).toHaveAttribute("height", "34");
    expect(svg).toHaveAttribute("aria-hidden", "true");
    expect(svg).toHaveAttribute("data-state", "merged");
    expect(svg).toHaveAttribute("data-surface", "app");
    expect(svg).toHaveAttribute("data-background", "transparent");
    expect(svg).toHaveClass("iw-mark");
    expect(svg).not.toHaveClass("is-open");

    expect(container.querySelector(".iw-tile")).toHaveAttribute(
      "fill",
      "transparent",
    );
    expect(container.querySelector(".iw-plane-back")).toHaveAttribute(
      "fill",
      "#FFFFFF",
    );
    expect(container.querySelector(".iw-plane-front")).toHaveAttribute(
      "fill",
      "#4285F4",
    );
    // 纯色平涂：没有渐变；图形是矢量而不是画布。
    expect(container.querySelector("linearGradient")).toBeNull();
    expect(container.querySelector("canvas")).toBeNull();
  });

  it("background 直接指定背景色，白底带内缘细描边", () => {
    const { container } = render(<BrandMark background="white" />);

    const svg = container.querySelector("svg");
    expect(svg).toHaveAttribute("data-background", "white");
    expect(container.querySelector(".iw-tile")).toHaveAttribute("fill", "#FFFFFF");
    expect(container.querySelector(".iw-plane-back")).toHaveAttribute(
      "fill",
      "#0F172A",
    );
    expect(container.querySelector(".iw-edge")).not.toBeNull();

    const green = render(<BrandMark background="green" />);
    expect(green.container.querySelector("svg")).toHaveAttribute(
      "data-background",
      "green",
    );
    expect(green.container.querySelector(".iw-tile")).toHaveAttribute(
      "fill",
      "#34A853",
    );
    expect(green.container.querySelector(".iw-edge")).toBeNull();
  });

  it("应用内图标与桌面浮窗各读各的设置", () => {
    window.localStorage.setItem(
      ICON_SETTINGS_STORAGE_KEY,
      JSON.stringify({ app: "red", floating: "blue" }),
    );
    const { container } = render(
      <>
        <BrandMark />
        <BrandMark surface="floating" />
      </>,
    );

    const [app, floating] = container.querySelectorAll("svg");
    expect(app).toHaveAttribute("data-background", "red");
    expect(app).toHaveAttribute("data-surface", "app");
    expect(floating).toHaveAttribute("data-background", "blue");
    expect(floating).toHaveAttribute("data-surface", "floating");
  });

  it("张开状态带状态类名", () => {
    const { container, rerender } = render(<BrandMark state="open" />);
    expect(container.querySelector("svg")).toHaveClass("is-open");
    expect(container.querySelector("svg")).toHaveAttribute("data-state", "open");

    rerender(<BrandMark state="merged" />);
    expect(container.querySelector("svg")).not.toHaveClass("is-open");
  });

  it("给出 label 时作为有名称的图像暴露", () => {
    render(<BrandMark label="信息流" />);

    expect(screen.getByRole("img", { name: "信息流" })).toBeInTheDocument();
  });
});
