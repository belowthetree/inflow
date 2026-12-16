import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_SELECTION_EXCLUDED_APPS } from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import { QuickCaptureSettingsSection } from "./QuickCaptureSettingsSection";

describe("QuickCaptureSettingsSection 采集与集成设置分区", () => {
  it("未激活时不发起读取；激活后加载三张卡片默认状态并显示已开启徽标", async () => {
    const bridge = createBridgeStub();
    const { rerender } = render(
      <QuickCaptureSettingsSection active={false} bridge={bridge} onClose={vi.fn()} />,
    );

    expect(bridge.getContextMenuSettings).not.toHaveBeenCalled();
    expect(bridge.getBrowserBridgeSettings).not.toHaveBeenCalled();
    expect(bridge.getSelectionCaptureSettings).not.toHaveBeenCalled();

    rerender(
      <QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />,
    );

    await waitFor(() => {
      expect(bridge.getContextMenuSettings).toHaveBeenCalledTimes(1);
      expect(bridge.getBrowserBridgeSettings).toHaveBeenCalledTimes(1);
      expect(bridge.getSelectionCaptureSettings).toHaveBeenCalledTimes(1);
    });

    const enabledCheckbox = await screen.findByTestId("context-menu-enabled");
    const bgCheckbox = screen.getByTestId("context-menu-include-background");
    expect(enabledCheckbox).toBeChecked();
    expect(bgCheckbox).toBeChecked();
    expect(bgCheckbox).toBeEnabled();
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "已开启",
    );

    const browserEnabled = await screen.findByTestId("browser-bridge-enabled");
    expect(browserEnabled).toBeChecked();
    expect(screen.getByTestId("browser-bridge-status-badge")).toHaveTextContent(
      "已开启",
    );
    expect(screen.getByText("aighemglggbcphhpfhmagdcjmmlfgdkn")).toBeInTheDocument();

    const selectionEnabled = await screen.findByTestId("selection-capture-enabled");
    expect(selectionEnabled).toBeChecked();
    expect(screen.getByTestId("selection-capture-status-badge")).toHaveTextContent(
      "已开启",
    );
    expect(screen.getByTestId("selection-capture-trigger-mode")).toHaveValue("auto");
    expect(screen.getByTestId("selection-capture-recorder")).toHaveTextContent(
      "Alt+Shift+S",
    );
    expect(screen.getByTestId("selection-capture-clipboard-fallback")).toBeChecked();
    expect(screen.getByTestId("selection-capture-ignore-fullscreen")).toBeChecked();
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeDisabled();
  });

  it("关闭启用系统右键菜单开关时会同步禁用文件夹空白处开关", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const enabledCheckbox = await screen.findByTestId("context-menu-enabled");
    const bgCheckbox = screen.getByTestId("context-menu-include-background");

    await user.click(enabledCheckbox);

    await waitFor(() => {
      expect(bridge.updateContextMenuSettings).toHaveBeenCalledWith({
        enabled: false,
      });
    });
    expect(enabledCheckbox).not.toBeChecked();
    expect(bgCheckbox).toBeDisabled();
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "已关闭",
    );
  });

  it("可独立切换包含文件夹空白处右键开关", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const bgCheckbox = await screen.findByTestId("context-menu-include-background");
    await user.click(bgCheckbox);

    await waitFor(() => {
      expect(bridge.updateContextMenuSettings).toHaveBeenCalledWith({
        includeBackground: false,
      });
    });
    expect(bgCheckbox).not.toBeChecked();
    expect(screen.getByTestId("context-menu-enabled")).toBeChecked();
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "已开启",
    );
  });

  it("支持切换浏览器扩展桥接开关、打开扩展目录与保存自定义扩展 ID", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const browserToggle = await screen.findByTestId("browser-bridge-enabled");
    await user.click(browserToggle);
    await waitFor(() => {
      expect(bridge.updateBrowserBridgeSettings).toHaveBeenCalledWith({
        enabled: false,
      });
    });
    expect(screen.getByTestId("browser-bridge-status-badge")).toHaveTextContent(
      "已关闭",
    );

    await user.click(screen.getByTestId("open-browser-extension-folder"));
    await waitFor(() => {
      expect(bridge.openBrowserExtensionFolder).toHaveBeenCalledTimes(1);
    });

    const input = screen.getByTestId("browser-bridge-custom-ids");
    await user.clear(input);
    await user.type(input, "bcdefghijklmnopabcdefghijklmnopa");
    await user.click(screen.getByTestId("save-browser-custom-ids"));

    await waitFor(() => {
      expect(bridge.updateBrowserBridgeSettings).toHaveBeenLastCalledWith({
        customExtensionIds: ["bcdefghijklmnopabcdefghijklmnopa"],
      });
    });
  });

  it("展示系统右键开发模式跳过与错误警告，并支持点击恢复默认", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      getContextMenuSettings: vi.fn().mockResolvedValue({
        enabled: true,
        includeBackground: false,
        registered: false,
        backgroundRegistered: false,
        supported: true,
        skippedInDev: true,
        errorMessage: null,
      }),
    });

    const { rerender } = render(
      <QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />,
    );

    expect(
      await screen.findByTestId("context-menu-status-badge"),
    ).toHaveTextContent("开发模式已跳过");
    expect(screen.getByTestId("context-menu-dev-hint")).toBeInTheDocument();

    const resetBtn = screen.getByRole("button", { name: "恢复默认" });
    expect(resetBtn).toBeEnabled();
    await user.click(resetBtn);

    await waitFor(() => {
      expect(bridge.updateContextMenuSettings).toHaveBeenCalledWith({
        enabled: true,
        includeBackground: true,
      });
    });
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "已开启",
    );

    // 验证 errorMessage 展示为同步异常徽标与告警文本。
    const errorBridge = createBridgeStub({
      getContextMenuSettings: vi.fn().mockResolvedValue({
        enabled: true,
        includeBackground: true,
        registered: false,
        backgroundRegistered: false,
        supported: true,
        skippedInDev: false,
        errorMessage: "HKCU 注册表写入被拒绝",
      }),
    });
    rerender(
      <QuickCaptureSettingsSection active bridge={errorBridge} onClose={vi.fn()} />,
    );

    expect(
      await screen.findByTestId("context-menu-error"),
    ).toHaveTextContent("HKCU 注册表写入被拒绝");
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "同步异常",
    );
  });

  it("展示浏览器桥接缺少宿主程序、开发模式跳过与异常告警且两卡相互独立", async () => {
    const missingCliBridge = createBridgeStub({
      getBrowserBridgeSettings: vi.fn().mockResolvedValue({
        enabled: true,
        registered: false,
        supported: true,
        cliAvailable: false,
        extensionDirAvailable: false,
        builtinExtensionId: "aighemglggbcphhpfhmagdcjmmlfgdkn",
        customExtensionIds: [],
        skippedInDev: false,
        errorMessage: null,
      }),
    });

    const { rerender } = render(
      <QuickCaptureSettingsSection
        active
        bridge={missingCliBridge}
        onClose={vi.fn()}
      />,
    );

    expect(
      await screen.findByTestId("browser-bridge-status-badge"),
    ).toHaveTextContent("缺少宿主程序");
    expect(screen.getByTestId("browser-bridge-missing-cli")).toBeInTheDocument();
    expect(screen.getByTestId("open-browser-extension-folder")).toBeDisabled();
    // 系统右键与划词卡片保持独立可用
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "已开启",
    );
    expect(screen.getByTestId("selection-capture-status-badge")).toHaveTextContent(
      "已开启",
    );

    const devAndErrBridge = createBridgeStub({
      getBrowserBridgeSettings: vi.fn().mockResolvedValue({
        enabled: true,
        registered: false,
        supported: true,
        cliAvailable: true,
        extensionDirAvailable: true,
        builtinExtensionId: "aighemglggbcphhpfhmagdcjmmlfgdkn",
        customExtensionIds: [],
        skippedInDev: true,
        errorMessage: "Firefox 清单写入失败",
      }),
    });
    rerender(
      <QuickCaptureSettingsSection
        active
        bridge={devAndErrBridge}
        onClose={vi.fn()}
      />,
    );

    expect(
      await screen.findByTestId("browser-bridge-status-badge"),
    ).toHaveTextContent("同步异常");
    expect(screen.getByTestId("browser-bridge-dev-hint")).toBeInTheDocument();
    expect(screen.getByTestId("browser-bridge-error")).toHaveTextContent(
      "Firefox 清单写入失败",
    );
  });

  it("支持全局划词开关、触发模式、快捷键录制、剪贴板/全屏开关及排除应用增删与恢复默认", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const triggerSelect = await screen.findByTestId("selection-capture-trigger-mode");
    await user.selectOptions(triggerSelect, "hotkey_only");
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenCalledWith({
        triggerMode: "hotkey_only",
      });
    });

    await user.click(screen.getByTestId("selection-capture-clipboard-fallback"));
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenLastCalledWith({
        clipboardFallback: false,
      });
    });

    await user.click(screen.getByTestId("selection-capture-ignore-fullscreen"));
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenLastCalledWith({
        ignoreFullscreen: false,
      });
    });

    const recorder = screen.getByTestId("selection-capture-recorder");
    await user.click(recorder);
    expect(recorder).toHaveTextContent("按下新的快捷键");
    fireEvent.keyDown(window, {
      key: "s",
      code: "KeyS",
      ctrlKey: true,
      altKey: true,
    });
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenLastCalledWith({
        hotkey: "Ctrl+Alt+S",
      });
    });
    expect(recorder).toHaveTextContent("Ctrl+Alt+S");

    const excludedInput = screen.getByTestId("selection-capture-excluded-input");
    await user.type(excludedInput, "C:\\Apps\\WeChat.EXE");
    await user.click(screen.getByTestId("selection-capture-excluded-add"));
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenLastCalledWith({
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS, "wechat.exe"],
      });
    });
    expect(screen.getByRole("button", { name: "移除 wechat.exe" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "移除 wechat.exe" }));
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenLastCalledWith({
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
      });
    });

    // 当前仍改动了触发模式/剪贴板/全屏/快捷键，可点击「恢复默认」。
    const resetBtn = screen.getByRole("button", { name: "恢复默认" });
    expect(resetBtn).toBeEnabled();
    await user.click(resetBtn);
    await waitFor(() => {
      expect(bridge.updateSelectionCaptureSettings).toHaveBeenLastCalledWith({
        enabled: true,
        triggerMode: "auto",
        hotkey: "Alt+Shift+S",
        clipboardFallback: true,
        ignoreFullscreen: true,
        minChars: 1,
        autoHideMs: 5000,
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
      });
    });

    // 关闭总开关后徽标变为「已关闭」。
    await user.click(screen.getByTestId("selection-capture-enabled"));
    expect(screen.getByTestId("selection-capture-status-badge")).toHaveTextContent(
      "已关闭",
    );
  });

  it("展示划词开发模式跳过、热键冲突且单卡报错不影响其余卡片", async () => {
    const conflictBridge = createBridgeStub({
      getSelectionCaptureSettings: vi.fn().mockResolvedValue({
        enabled: true,
        triggerMode: "auto",
        hotkey: "Alt+Shift+S",
        defaultHotkey: "Alt+Shift+S",
        hotkeyRegistered: false,
        hotkeyConflictMessage: "快捷键 Alt+Shift+S 已被其他应用占用",
        clipboardFallback: true,
        ignoreFullscreen: true,
        minChars: 1,
        autoHideMs: 5000,
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        defaultExcludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        supported: true,
        active: false,
        skippedInDev: false,
        accessibilityRequired: false,
        accessibilityGranted: true,
        errorMessage: null,
      }),
    });

    const { rerender } = render(
      <QuickCaptureSettingsSection active bridge={conflictBridge} onClose={vi.fn()} />,
    );

    expect(
      await screen.findByTestId("selection-capture-status-badge"),
    ).toHaveTextContent("快捷键冲突");
    expect(
      screen.getByTestId("selection-capture-hotkey-conflict"),
    ).toHaveTextContent("快捷键 Alt+Shift+S 已被其他应用占用");

    const devAndFailedBridge = createBridgeStub({
      getSelectionCaptureSettings: vi.fn().mockResolvedValue({
        enabled: true,
        triggerMode: "auto",
        hotkey: "Alt+Shift+S",
        defaultHotkey: "Alt+Shift+S",
        hotkeyRegistered: false,
        hotkeyConflictMessage: null,
        clipboardFallback: true,
        ignoreFullscreen: true,
        minChars: 1,
        autoHideMs: 5000,
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        defaultExcludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        supported: true,
        active: false,
        skippedInDev: true,
        accessibilityRequired: false,
        accessibilityGranted: true,
        errorMessage: null,
      }),
    });
    rerender(
      <QuickCaptureSettingsSection
        active
        bridge={devAndFailedBridge}
        onClose={vi.fn()}
      />,
    );
    expect(
      await screen.findByTestId("selection-capture-status-badge"),
    ).toHaveTextContent("开发模式已跳过");
    expect(screen.getByTestId("selection-capture-dev-hint")).toBeInTheDocument();

    const errorBridge = createBridgeStub({
      getSelectionCaptureSettings: vi.fn().mockRejectedValue(new Error("读取划词配置失败")),
    });
    rerender(
      <QuickCaptureSettingsSection active bridge={errorBridge} onClose={vi.fn()} />,
    );
    expect(await screen.findByText("读取划词配置失败")).toBeInTheDocument();
    expect(screen.getByTestId("context-menu-status-badge")).toHaveTextContent(
      "已开启",
    );
    expect(screen.getByTestId("browser-bridge-status-badge")).toHaveTextContent(
      "已开启",
    );
  });

  it("macOS 缺少辅助功能权限时展示引导按钮并支持打开系统设置", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      getSelectionCaptureSettings: vi.fn().mockResolvedValue({
        enabled: true,
        triggerMode: "auto",
        hotkey: "Alt+Shift+S",
        defaultHotkey: "Alt+Shift+S",
        hotkeyRegistered: true,
        hotkeyConflictMessage: null,
        clipboardFallback: true,
        ignoreFullscreen: true,
        minChars: 1,
        autoHideMs: 5000,
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        defaultExcludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        supported: true,
        active: false,
        skippedInDev: false,
        accessibilityRequired: true,
        accessibilityGranted: false,
        errorMessage: null,
      }),
    });

    render(<QuickCaptureSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    expect(
      await screen.findByTestId("selection-capture-status-badge"),
    ).toHaveTextContent("等待辅助功能权限");
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeDisabled();

    const openBtn = screen.getByTestId("open-selection-accessibility-settings");
    await user.click(openBtn);
    await waitFor(() => {
      expect(bridge.openSelectionAccessibilitySettings).toHaveBeenCalledTimes(1);
    });
  });
});
