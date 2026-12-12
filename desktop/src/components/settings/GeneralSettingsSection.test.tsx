import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { createBridgeStub } from "../../test/bridgeStub";
import { GeneralSettingsSection } from "./GeneralSettingsSection";

describe("GeneralSettingsSection 常规设置分区", () => {
  it("读取当前开机自动启动状态（默认开启）并显示已开启徽标", async () => {
    const bridge = createBridgeStub();

    render(<GeneralSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const checkbox = await screen.findByTestId("autostart-enabled");
    expect(checkbox).toBeChecked();
    expect(checkbox).toBeEnabled();
    expect(screen.getByTestId("autostart-status-badge")).toHaveTextContent("已开启");
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeDisabled();
  });

  it("支持关闭开机自动启动并点击恢复默认重新开启", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<GeneralSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const checkbox = await screen.findByTestId("autostart-enabled");
    await user.click(checkbox);

    await waitFor(() => {
      expect(bridge.updateAutostartSettings).toHaveBeenCalledWith({ enabled: false });
    });
    expect(checkbox).not.toBeChecked();
    expect(screen.getByTestId("autostart-status-badge")).toHaveTextContent("已关闭");
    expect(screen.getByRole("status")).toHaveTextContent("已关闭开机自动启动。");

    const resetBtn = screen.getByRole("button", { name: "恢复默认" });
    expect(resetBtn).toBeEnabled();
    await user.click(resetBtn);

    await waitFor(() => {
      expect(bridge.updateAutostartSettings).toHaveBeenCalledWith({ enabled: true });
    });
    expect(checkbox).toBeChecked();
    expect(screen.getByTestId("autostart-status-badge")).toHaveTextContent("已开启");
    expect(screen.getByRole("status")).toHaveTextContent("已恢复默认常规设置。");
  });

  it("展示同步异常与外部移除后未注册状态，并允许通过恢复默认重新注册", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      getAutostartSettings: vi.fn().mockResolvedValue({
        enabled: true,
        registered: false,
        supported: true,
        errorMessage: "注册表访问受限",
      }),
    });

    render(<GeneralSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    expect(await screen.findByTestId("autostart-status-badge")).toHaveTextContent(
      "同步异常",
    );
    expect(screen.getByTestId("autostart-error")).toHaveTextContent("注册表访问受限");
    const resetBtn = screen.getByRole("button", { name: "恢复默认" });
    expect(resetBtn).toBeEnabled();

    await user.click(resetBtn);
    await waitFor(() => {
      expect(bridge.updateAutostartSettings).toHaveBeenCalledWith({ enabled: true });
    });
    expect(screen.getByTestId("autostart-status-badge")).toHaveTextContent("已开启");
  });

  it("外部删除启动项后显示未注册并允许恢复默认", async () => {
    const bridge = createBridgeStub({
      getAutostartSettings: vi.fn().mockResolvedValue({
        enabled: true,
        registered: false,
        supported: true,
        errorMessage: null,
      }),
    });

    render(<GeneralSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    expect(await screen.findByTestId("autostart-status-badge")).toHaveTextContent(
      "未注册",
    );
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeEnabled();
  });

  it("Mock 模式下显示预览模式徽标，不支持的平台禁用开关", async () => {
    const mockBridge = createBridgeStub({
      getAutostartSettings: vi.fn().mockResolvedValue({
        enabled: true,
        registered: false,
        supported: true,
        errorMessage: null,
      }),
    });
    const { rerender } = render(
      <GeneralSettingsSection active bridge={mockBridge} mock onClose={vi.fn()} />,
    );

    expect(await screen.findByTestId("autostart-status-badge")).toHaveTextContent(
      "预览模式",
    );

    const unsupportedBridge = createBridgeStub({
      getAutostartSettings: vi.fn().mockResolvedValue({
        enabled: false,
        registered: false,
        supported: false,
        errorMessage: null,
      }),
    });
    rerender(
      <GeneralSettingsSection active bridge={unsupportedBridge} onClose={vi.fn()} />,
    );

    expect(await screen.findByTestId("autostart-status-badge")).toHaveTextContent(
      "当前平台不支持",
    );
    expect(screen.getByTestId("autostart-enabled")).toBeDisabled();
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeDisabled();
  });
});
