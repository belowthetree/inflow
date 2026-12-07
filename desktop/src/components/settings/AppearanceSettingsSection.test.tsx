import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_VORTEX_SETTINGS,
  VORTEX_SETTINGS_STORAGE_KEY,
  getStoredVortexSettings,
  resetVortexSettings,
} from "../../lib/vortexSettings";
import { AppearanceSettingsSection } from "./AppearanceSettingsSection";

describe("AppearanceSettingsSection 外观与悬浮球设置", () => {
  afterEach(() => {
    cleanup();
    resetVortexSettings();
    window.localStorage.clear();
  });

  it("默认展示四项滑块、实时预览画布和「默认参数」徽标", () => {
    render(<AppearanceSettingsSection active onClose={vi.fn()} />);

    expect(
      screen.getByRole("heading", { name: "外观与悬浮球" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("appearance-settings-badge")).toHaveTextContent(
      "默认参数",
    );
    expect(screen.getByLabelText("图标光点大小")).toHaveValue("1");
    expect(screen.getByLabelText("图标光点密度")).toHaveValue("200");
    expect(screen.getByLabelText("浮窗转动速度")).toHaveValue("3");
    expect(screen.getByTestId("vortex-dot-size-value")).toHaveTextContent(
      "1.00×",
    );
    expect(screen.getByTestId("vortex-density-value")).toHaveTextContent(
      "200 颗",
    );
    expect(screen.getByTestId("vortex-float-speed-value")).toHaveTextContent(
      "3.00×",
    );
    expect(screen.getByLabelText("图标底色")).toHaveValue("flat");
    expect(screen.getByLabelText("底色过渡")).toHaveValue("cut");
    expect(screen.getByLabelText("渐隐起点")).toHaveValue("0.5");
    expect(screen.getByLabelText("渐隐起点")).toBeDisabled();
    expect(screen.getByLabelText("渐隐起点")).toHaveAccessibleDescription(
      "只在「底渐隐」「整体渐隐」下生效",
    );
    expect(screen.getByTestId("vortex-fade-start-value")).toHaveTextContent(
      "50%",
    );
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeDisabled();
  });

  it("拖动滑块即时生效、持久化，并可通过「恢复默认」还原", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <AppearanceSettingsSection active onClose={vi.fn()} />,
    );

    fireEvent.change(screen.getByLabelText("图标光点大小"), {
      target: { value: "1.45" },
    });
    fireEvent.change(screen.getByLabelText("图标光点密度"), {
      target: { value: "310" },
    });
    fireEvent.change(screen.getByLabelText("浮窗转动速度"), {
      target: { value: "0" },
    });

    expect(screen.getByTestId("appearance-settings-badge")).toHaveTextContent(
      "已自定义",
    );
    expect(screen.getByTestId("vortex-dot-size-value")).toHaveTextContent(
      "1.45×",
    );
    expect(screen.getByTestId("vortex-density-value")).toHaveTextContent(
      "310 颗",
    );
    expect(screen.getByTestId("vortex-float-speed-value")).toHaveTextContent(
      "静止 (0.00×)",
    );
    expect(getStoredVortexSettings()).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      dotSize: 1.45,
      density: 310,
      floatSpeed: 0,
    });

    // 动态预览跟随三项参数，静止品牌标只跟随大小与密度
    const canvases = container.querySelectorAll("canvas");
    expect(canvases).toHaveLength(2);
    expect(canvases[0]).toHaveAttribute("data-dot-size", "1.45");
    expect(canvases[0]).toHaveAttribute("data-density", "310");
    expect(canvases[0]).toHaveAttribute("data-speed", "0");
    expect(canvases[1]).toHaveAttribute("data-dot-size", "1.45");
    expect(canvases[1]).toHaveAttribute("data-density", "310");
    expect(canvases[1]).toHaveAttribute("data-speed", "3");

    const resetBtn = screen.getByRole("button", { name: "恢复默认" });
    expect(resetBtn).toBeEnabled();
    await user.click(resetBtn);

    expect(getStoredVortexSettings()).toEqual(DEFAULT_VORTEX_SETTINGS);
    expect(window.localStorage.getItem(VORTEX_SETTINGS_STORAGE_KEY)).toBeNull();
    expect(screen.getByTestId("appearance-settings-badge")).toHaveTextContent(
      "默认参数",
    );
    expect(
      screen.getByText("已恢复默认图标与悬浮球参数。"),
    ).toBeInTheDocument();
  });

  it("切换底色、过渡与渐隐起点即时生效并持久化", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <AppearanceSettingsSection active onClose={vi.fn()} />,
    );

    const baseSelect = screen.getByLabelText("图标底色");
    expect(
      within(baseSelect)
        .getAllByRole("option")
        .map((option) => option.textContent),
    ).toEqual(["纯色", "柔光", "底渐隐", "整体渐隐", "磨砂", "自适应"]);

    const transitionSelect = screen.getByLabelText("底色过渡");
    expect(
      within(transitionSelect)
        .getAllByRole("option")
        .map((option) => option.textContent),
    ).toEqual(["直接切换", "渐变", "翻面", "经透明"]);

    const fadeSlider = screen.getByLabelText("渐隐起点");
    expect(fadeSlider).toBeDisabled();

    fireEvent.change(baseSelect, { target: { value: "full" } });

    const canvases = container.querySelectorAll("canvas");
    expect(canvases[0]).toHaveAttribute("data-base", "full");
    expect(canvases[1]).toHaveAttribute("data-base", "full");
    expect(screen.getByLabelText("渐隐起点")).toBeEnabled();
    expect(screen.getByLabelText("渐隐起点")).toHaveAccessibleDescription("");

    fireEvent.change(transitionSelect, { target: { value: "dip" } });
    fireEvent.change(screen.getByLabelText("渐隐起点"), {
      target: { value: "0.65" },
    });

    expect(canvases[0]).toHaveAttribute("data-transition", "dip");
    expect(canvases[0]).toHaveAttribute("data-fade-start", "0.65");
    expect(screen.getByTestId("vortex-fade-start-value")).toHaveTextContent(
      "65%",
    );
    expect(getStoredVortexSettings()).toEqual({
      ...DEFAULT_VORTEX_SETTINGS,
      base: "full",
      transition: "dip",
      fadeStart: 0.65,
    });
    expect(screen.getByTestId("appearance-settings-badge")).toHaveTextContent(
      "已自定义",
    );

    const resetBtn = screen.getByRole("button", { name: "恢复默认" });
    expect(resetBtn).toBeEnabled();
    await user.click(resetBtn);

    expect(getStoredVortexSettings()).toEqual(DEFAULT_VORTEX_SETTINGS);
    expect(screen.getByLabelText("图标底色")).toHaveValue("flat");
    expect(screen.getByLabelText("底色过渡")).toHaveValue("cut");
    expect(screen.getByLabelText("渐隐起点")).toHaveValue("0.5");
    expect(screen.getByLabelText("渐隐起点")).toBeDisabled();
    expect(screen.getByTestId("vortex-fade-start-value")).toHaveTextContent(
      "50%",
    );
  });
});
