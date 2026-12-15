import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setPlatformOverrideForTest } from "../../lib/platform";
import { createBridgeStub } from "../../test/bridgeStub";
import { QuickSearchSettingsSection } from "./QuickSearchSettingsSection";

describe("QuickSearchSettingsSection 快捷搜索设置分区", () => {
  afterEach(() => {
    setPlatformOverrideForTest(null);
  });
  it("读取当前设置并展示状态徽标与冲突提示", async () => {
    const bridge = createBridgeStub({
      getQuickSearchSettings: vi.fn().mockResolvedValue({
        enabled: true,
        shortcut: "Alt+Space",
        hideOnBlur: true,
        registered: false,
        conflictMessage: "快捷键 Alt+Space 已被其他应用占用，请在设置中更换其他组合。",
        defaultShortcut: "Alt+Space",
      }),
    });

    render(
      <QuickSearchSettingsSection active bridge={bridge} onClose={vi.fn()} />,
    );

    expect(await screen.findByTestId("quick-search-status-badge")).toHaveTextContent(
      "快捷键冲突",
    );
    expect(screen.getByTestId("quick-search-conflict")).toHaveTextContent(
      "已被其他应用占用",
    );
  });

  it("支持开关切换、预设切换、快捷键录制与 ESC 取消录制不关闭设置", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const bridge = createBridgeStub();

    render(
      <QuickSearchSettingsSection active bridge={bridge} onClose={onClose} />,
    );

    const recorder = await screen.findByTestId("quick-search-recorder");
    expect(recorder).toHaveTextContent("Alt+Space");

    // 进入录制模式后按 Escape：只取消录制，不调用 onClose
    await user.click(recorder);
    expect(recorder).toHaveTextContent("请按下组合键");
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    expect(recorder).toHaveTextContent("Alt+Space");
    expect(onClose).not.toHaveBeenCalled();

    // 重新录制 Ctrl+Alt+K
    await user.click(recorder);
    fireEvent.keyDown(window, {
      key: "k",
      code: "KeyK",
      ctrlKey: true,
      altKey: true,
    });
    await waitFor(() => {
      expect(bridge.updateQuickSearchSettings).toHaveBeenCalledWith({
        shortcut: "Ctrl+Alt+K",
        enabled: true,
      });
    });

    // 切换失焦自动隐藏
    await user.click(screen.getByTestId("quick-search-hide-on-blur"));
    await waitFor(() => {
      expect(bridge.updateQuickSearchSettings).toHaveBeenCalledWith({
        hideOnBlur: false,
      });
    });

    // 一键点击预设组合
    await user.click(screen.getByRole("button", { name: "Ctrl+Alt+Space" }));
    await waitFor(() => {
      expect(bridge.updateQuickSearchSettings).toHaveBeenCalledWith({
        shortcut: "Ctrl+Alt+Space",
        enabled: true,
      });
    });
  });

  it("在 macOS 下以 Option / Cmd 展示预设并仍以规范格式提交给 Rust", async () => {
    setPlatformOverrideForTest("macos");
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(
      <QuickSearchSettingsSection active bridge={bridge} onClose={vi.fn()} />,
    );

    const recorder = await screen.findByTestId("quick-search-recorder");
    expect(recorder).toHaveTextContent("Option+Space");
    expect(screen.getByText(/应用驻留顶部菜单栏/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Cmd+Shift+Space" }));
    await waitFor(() => {
      expect(bridge.updateQuickSearchSettings).toHaveBeenCalledWith({
        shortcut: "Win+Shift+Space",
        enabled: true,
      });
    });
  });
});
