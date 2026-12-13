import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { createBridgeStub } from "../test/bridgeStub";
import { OnboardingGuide } from "./OnboardingGuide";

describe("OnboardingGuide 全屏三页使用说明", () => {
  it("以全屏三页展示且无任何跳转/跳过按钮，仅提供上一页与下一页（末页开始使用）", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    const onClose = vi.fn();

    const { container } = render(
      <OnboardingGuide open={true} bridge={bridge} onClose={onClose} />,
    );

    const guide = screen.getByRole("dialog", { name: "信息流使用说明" });
    expect(guide).toHaveClass("onboarding-screen");
    expect(guide).toHaveAttribute("aria-modal", "true");
    expect(container.querySelector(".onboarding-backdrop")).toBeNull();
    expect(container.querySelector(".onboarding-dialog")).toBeNull();

    // 第 1 页：欢迎页，整个界面只有「下一页」这一个按钮
    expect(within(guide).getByText("1 / 3")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", { name: "欢迎使用信息流" }),
    ).toBeInTheDocument();
    expect(within(guide).queryAllByRole("tab")).toHaveLength(0);
    const page1Buttons = within(guide).getAllByRole("button");
    expect(page1Buttons.map((btn) => btn.textContent?.trim())).toEqual([
      "下一页",
    ]);

    // 第 2 页：直接拖入文件（含文件夹、文章与密码说明），只有「上一页」和「下一页」
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("2 / 3")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", { name: "直接拖入文件就可以使用" }),
    ).toBeInTheDocument();
    expect(within(guide).getByText(/拖入文件与文件夹/)).toBeInTheDocument();
    expect(within(guide).getByText(/随时记录文章与笔记/)).toBeInTheDocument();
    expect(within(guide).getByText(/本机加密保存密码/)).toBeInTheDocument();
    const page2Buttons = within(guide).getAllByRole("button");
    expect(page2Buttons.map((btn) => btn.textContent?.trim())).toEqual([
      "上一页",
      "下一页",
    ]);

    // 上一页回到第 1 页，再回到第 2 页
    await user.click(within(guide).getByRole("button", { name: "上一页" }));
    expect(within(guide).getByText("1 / 3")).toBeInTheDocument();
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("2 / 3")).toBeInTheDocument();

    // 第 3 页：使用快捷键或在应用里搜索，只有「上一页」和「开始使用」
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("3 / 3")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "使用快捷键或在应用里搜索",
      }),
    ).toBeInTheDocument();
    const page3Buttons = within(guide).getAllByRole("button");
    expect(page3Buttons.map((btn) => btn.textContent?.trim())).toEqual([
      "上一页",
      "开始使用",
    ]);

    await user.click(within(guide).getByRole("button", { name: "开始使用" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("支持键盘 ArrowRight / ArrowLeft / PageDown / PageUp 翻页且不越界", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<OnboardingGuide open={true} bridge={bridge} onClose={vi.fn()} />);

    expect(screen.getByText("1 / 3")).toBeInTheDocument();
    await user.keyboard("{ArrowLeft}");
    expect(screen.getByText("1 / 3")).toBeInTheDocument();

    await user.keyboard("{ArrowRight}");
    expect(screen.getByText("2 / 3")).toBeInTheDocument();

    await user.keyboard("{PageDown}");
    expect(screen.getByText("3 / 3")).toBeInTheDocument();

    await user.keyboard("{ArrowRight}");
    expect(screen.getByText("3 / 3")).toBeInTheDocument();

    await user.keyboard("{PageUp}");
    expect(screen.getByText("2 / 3")).toBeInTheDocument();

    await user.keyboard("{ArrowLeft}");
    expect(screen.getByText("1 / 3")).toBeInTheDocument();
  });

  it("第 3 页动态展示全局快捷键、停用状态与冲突提示，失败时回退默认快捷键", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      getQuickSearchSettings: vi
        .fn<DesktopBridge["getQuickSearchSettings"]>()
        .mockResolvedValue({
          enabled: false,
          shortcut: "Ctrl+Shift+Space",
          hideOnBlur: true,
          registered: false,
          conflictMessage: "快捷键 Ctrl+Shift+Space 已被其他程序占用。",
          defaultShortcut: "Alt+Space",
        }),
    });

    const { rerender } = render(
      <OnboardingGuide open={true} bridge={bridge} onClose={vi.fn()} />,
    );

    await user.click(screen.getByRole("button", { name: "下一页" }));
    await user.click(screen.getByRole("button", { name: "下一页" }));
    expect(await screen.findByText("当前已关闭")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "快捷键 Ctrl+Shift+Space 已被其他程序占用。",
    );
    expect(screen.getByText(/按下 Ctrl\+Shift\+Space/)).toBeInTheDocument();

    const failingBridge = createBridgeStub({
      getQuickSearchSettings: vi
        .fn<DesktopBridge["getQuickSearchSettings"]>()
        .mockRejectedValue(new Error("读取失败")),
    });
    rerender(
      <OnboardingGuide open={false} bridge={failingBridge} onClose={vi.fn()} />,
    );
    rerender(
      <OnboardingGuide open={true} bridge={failingBridge} onClose={vi.fn()} />,
    );

    await user.click(screen.getByRole("button", { name: "下一页" }));
    await user.click(screen.getByRole("button", { name: "下一页" }));
    await waitFor(() =>
      expect(screen.getByText(/按下 Alt\+Space/)).toBeInTheDocument(),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("支持 Escape（保护合成态）关闭并回焦来源元素", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    const onClose = vi.fn();

    const { rerender } = render(
      <>
        <button type="button">触发按钮</button>
        <OnboardingGuide open={false} bridge={bridge} onClose={onClose} />
      </>,
    );

    const opener = screen.getByRole("button", { name: "触发按钮" });
    opener.focus();
    expect(opener).toHaveFocus();

    rerender(
      <>
        <button type="button">触发按钮</button>
        <OnboardingGuide open={true} bridge={bridge} onClose={onClose} />
      </>,
    );
    expect(
      screen.getByRole("dialog", { name: "信息流使用说明" }),
    ).toHaveFocus();

    // 输入法合成态下的 Escape 不关闭
    fireEvent.keyDown(window, { key: "Escape", isComposing: true });
    expect(onClose).not.toHaveBeenCalled();

    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(
      <>
        <button type="button">触发按钮</button>
        <OnboardingGuide open={false} bridge={bridge} onClose={onClose} />
      </>,
    );
    expect(opener).toHaveFocus();
  });
});
