import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ICON_SETTINGS_STORAGE_KEY,
  getStoredIconSettings,
} from "../../lib/iconSettings";
import { IconSettingsSection } from "./IconSettingsSection";

describe("IconSettingsSection 图标与浮窗背景色", () => {
  afterEach(() => {
    window.localStorage.clear();
  });

  it("未激活时不渲染", () => {
    const { container } = render(
      <IconSettingsSection active={false} onClose={vi.fn()} />,
    );

    expect(container).toBeEmptyDOMElement();
  });

  it("两处图标各有一组背景单选，默认都是透明", () => {
    render(<IconSettingsSection active onClose={vi.fn()} />);

    expect(screen.getByRole("heading", { name: "图标与浮窗" })).toBeInTheDocument();
    expect(screen.getByTestId("icon-settings-badge")).toHaveTextContent("默认设置");

    const app = screen.getByRole("radiogroup", { name: "应用内图标背景色" });
    const floating = screen.getByRole("radiogroup", { name: "桌面浮窗背景色" });
    expect(app.querySelectorAll('input[type="radio"]')).toHaveLength(6);
    expect(floating.querySelectorAll('input[type="radio"]')).toHaveLength(6);
    expect(screen.getByTestId("icon-background-app-transparent")).toBeChecked();
    expect(screen.getByTestId("icon-background-floating-transparent")).toBeChecked();
    expect(document.querySelectorAll(".icon-swatch-chip.is-transparent")).toHaveLength(2);
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeDisabled();

    // 两处各有一个实时预览。
    const previews = document.querySelectorAll(".icon-surface-preview svg");
    expect(previews).toHaveLength(2);
    expect(previews[0]).toHaveAttribute("data-background", "transparent");
    expect(previews[1]).toHaveAttribute("data-background", "transparent");
  });

  it("改应用内图标不影响桌面浮窗，并立即写入本机偏好", async () => {
    const user = userEvent.setup();
    render(<IconSettingsSection active onClose={vi.fn()} />);

    await user.click(screen.getByTestId("icon-background-app-white"));

    expect(screen.getByTestId("icon-background-app-white")).toBeChecked();
    expect(screen.getByTestId("icon-background-floating-transparent")).toBeChecked();
    expect(screen.getByTestId("icon-settings-badge")).toHaveTextContent("已自定义");
    expect(getStoredIconSettings()).toEqual({
      app: "white",
      floating: "transparent",
    });
    expect(window.localStorage.getItem(ICON_SETTINGS_STORAGE_KEY)).toBe(
      JSON.stringify({ app: "white", floating: "transparent" }),
    );
    expect(document.querySelectorAll(".icon-surface-preview svg")[0]).toHaveAttribute(
      "data-background",
      "white",
    );

    await user.click(screen.getByTestId("icon-background-floating-green"));

    expect(screen.getByTestId("icon-background-app-white")).toBeChecked();
    expect(screen.getByTestId("icon-background-floating-green")).toBeChecked();
    expect(getStoredIconSettings()).toEqual({ app: "white", floating: "green" });
  });

  it("恢复默认把两处都改回透明", async () => {
    const user = userEvent.setup();
    render(<IconSettingsSection active onClose={vi.fn()} />);

    await user.click(screen.getByTestId("icon-background-app-red"));
    await user.click(screen.getByTestId("icon-background-floating-blue"));
    const reset = screen.getByRole("button", { name: "恢复默认" });
    expect(reset).toBeEnabled();

    await user.click(reset);

    expect(screen.getByTestId("icon-background-app-transparent")).toBeChecked();
    expect(screen.getByTestId("icon-background-floating-transparent")).toBeChecked();
    expect(screen.getByTestId("icon-settings-badge")).toHaveTextContent("默认设置");
    expect(screen.getByRole("status")).toHaveTextContent("已恢复默认背景色。");
    expect(window.localStorage.getItem(ICON_SETTINGS_STORAGE_KEY)).toBeNull();
  });

  it("完成按钮回调关闭", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    render(<IconSettingsSection active onClose={onClose} />);

    await user.click(screen.getByRole("button", { name: "完成" }));

    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
