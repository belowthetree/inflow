import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { OmniModeSwitch } from "./OmniModeSwitch";

describe("OmniModeSwitch 左侧 4 档药丸开关", () => {
  it("渲染四档模式并支持点击切换", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();

    render(<OmniModeSwitch mode="auto" onChange={onChange} />);

    const group = screen.getByRole("radiogroup", { name: "输入台模式" });
    expect(group).toHaveAttribute("data-mode", "auto");

    const autoBtn = screen.getByRole("radio", { name: "自动识别" });
    const searchBtn = screen.getByRole("radio", { name: "搜索" });
    const textBtn = screen.getByRole("radio", { name: "添加信息" });
    const secretBtn = screen.getByRole("radio", { name: "添加密码" });

    expect(autoBtn).toHaveAttribute("aria-checked", "true");
    expect(searchBtn).toHaveAttribute("aria-checked", "false");

    await user.click(textBtn);
    expect(onChange).toHaveBeenCalledWith("capture_text");

    await user.click(secretBtn);
    expect(onChange).toHaveBeenCalledWith("capture_secret");
  });

  it("支持方向键与 Home/End 无障碍切换", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();

    render(<OmniModeSwitch mode="auto" onChange={onChange} />);

    const autoBtn = screen.getByRole("radio", { name: "自动识别" });
    autoBtn.focus();

    await user.keyboard("{ArrowRight}");
    expect(onChange).toHaveBeenLastCalledWith("search");

    await user.keyboard("{End}");
    expect(onChange).toHaveBeenLastCalledWith("capture_secret");

    await user.keyboard("{Home}");
    expect(onChange).toHaveBeenLastCalledWith("auto");

    await user.keyboard("{ArrowLeft}");
    expect(onChange).toHaveBeenLastCalledWith("capture_secret");
  });

  it("支持拖拽圆球滑块吸附到最近档位并展示密码红态", () => {
    const onChange = vi.fn();
    const { rerender } = render(
      <OmniModeSwitch mode="auto" onChange={onChange} />,
    );

    const group = screen.getByRole("radiogroup", { name: "输入台模式" });
    vi.spyOn(group, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 120,
      bottom: 34,
      width: 120,
      height: 34,
      toJSON: () => ({}),
    });

    fireEvent.pointerDown(group, { button: 0, clientX: 14 });
    fireEvent.pointerMove(window, { clientX: 70 });
    fireEvent.pointerUp(window, { clientX: 70 });

    expect(onChange).toHaveBeenCalledWith("capture_text");

    rerender(<OmniModeSwitch mode="auto" secretAccent onChange={onChange} />);
    expect(group).toHaveClass("is-secret-accent");
  });
});
