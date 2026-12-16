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

  it("传入 updater 控制器时同步在常规设置中挂载版本与更新卡片", async () => {
    const bridge = createBridgeStub();
    const updater = {
      settings: {
        channel: "stable" as const,
        autoCheck: true,
        checkIntervalHours: 24,
        skippedVersion: null,
        lastCheckedAt: null,
        mirrorPrefix: null,
      },
      status: {
        currentVersion: "0.1.5",
        installKind: "portable" as const,
        channel: "stable" as const,
        state: "up_to_date" as const,
        downloadedBytes: 0,
        totalBytes: 0,
        release: null,
        lastCheckedAt: "2026-12-14T08:00:00Z",
        errorMessage: null,
      },
      loading: false,
      checking: false,
      saving: false,
      installing: false,
      error: null,
      hasVisibleUpdate: false,
      refresh: vi.fn().mockResolvedValue(undefined),
      checkNow: vi.fn().mockResolvedValue(undefined),
      updateSettings: vi.fn().mockResolvedValue(undefined),
      setChannel: vi.fn().mockResolvedValue(undefined),
      startDownload: vi.fn().mockResolvedValue(undefined),
      cancelDownload: vi.fn().mockResolvedValue(undefined),
      skipCurrentRelease: vi.fn().mockResolvedValue(undefined),
      installAndRestart: vi.fn().mockResolvedValue(undefined),
      openReleasePage: vi.fn().mockResolvedValue(undefined),
    };

    render(
      <GeneralSettingsSection
        active
        bridge={bridge}
        updater={updater}
        onClose={vi.fn()}
      />,
    );

    expect(await screen.findByTestId("updater-settings-card")).toBeInTheDocument();
    expect(screen.getByTestId("updater-install-kind")).toHaveTextContent("便携版");
  });

  it("支持切换界面语言与 AI 生成语言并即时刷新常规分区文案，恢复默认一并复位", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<GeneralSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const localeSelect = await screen.findByTestId("locale-preference-select");
    const aiSelect = screen.getByTestId("ai-output-language-select");
    expect(localeSelect).toHaveValue("system");
    expect(aiSelect).toHaveValue("follow_content");

    await user.selectOptions(localeSelect, "en");
    await waitFor(() => {
      expect(bridge.updateLocaleSettings).toHaveBeenCalledWith({
        preference: "en",
      });
    });
    expect(screen.getByRole("heading", { level: 3 })).toHaveTextContent("General");
    expect(screen.getByRole("status")).toHaveTextContent(
      "Language settings updated.",
    );
    expect(localStorage.getItem("inflow.locale")).toBe("en");

    await user.selectOptions(aiSelect, "follow_ui");
    await waitFor(() => {
      expect(bridge.updateLocaleSettings).toHaveBeenCalledWith({
        aiOutputLanguage: "follow_ui",
      });
    });

    const resetBtn = screen.getByRole("button", { name: "Reset to defaults" });
    expect(resetBtn).toBeEnabled();
    await user.click(resetBtn);

    await waitFor(() => {
      expect(bridge.updateLocaleSettings).toHaveBeenCalledWith({
        preference: "system",
        aiOutputLanguage: "follow_content",
      });
    });
    expect(bridge.updateAutostartSettings).not.toHaveBeenCalled();
    expect(screen.getByRole("heading", { level: 3 })).toHaveTextContent("常规");
    expect(screen.getByRole("status")).toHaveTextContent("已恢复默认常规设置。");
    expect(localStorage.getItem("inflow.locale")).toBeNull();
  });

  it("保存语言设置失败时展示真实错误并保持原语言", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      updateLocaleSettings: vi
        .fn()
        .mockRejectedValue(new Error("无法写入语言配置。")),
    });

    render(<GeneralSettingsSection active bridge={bridge} onClose={vi.fn()} />);

    const localeSelect = await screen.findByTestId("locale-preference-select");
    await user.selectOptions(localeSelect, "en");

    expect(await screen.findByTestId("locale-error")).toHaveTextContent(
      "无法写入语言配置。",
    );
    expect(screen.getByRole("heading", { level: 3 })).toHaveTextContent("常规");
    expect(localStorage.getItem("inflow.locale")).toBeNull();
  });
});
