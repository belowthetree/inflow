import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { createBridgeStub } from "../../test/bridgeStub";
import { WatchSettingsSection } from "./WatchSettingsSection";

describe("WatchSettingsSection", () => {
  it("展示实时电源档位与句柄遥测，并支持修改保存监控设置", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      getWatchStatus: vi.fn().mockResolvedValue({
        running: true,
        enabled: true,
        powerProfile: "battery",
        onAc: false,
        batteryPercent: 64,
        energySaver: false,
        osHandleCount: 3,
        activeTargets: 8,
        deferredTargets: 1,
        throttledTargets: 0,
        missingTargets: 0,
        cloudPlaceholderTargets: 0,
        truncatedTargets: 0,
      }),
    });

    render(
      <WatchSettingsSection
        active
        bridge={bridge}
        onClose={vi.fn()}
      />,
    );

    expect(
      await screen.findByTestId("watch-power-badge"),
    ).toHaveTextContent("电池节流 · 64%");
    expect(screen.getByTestId("watch-telemetry")).toHaveTextContent("3 / 64");

    await user.click(screen.getByTestId("watch-managed-files"));
    await user.selectOptions(screen.getByTestId("watch-power-mode"), "eco");
    await user.type(screen.getByTestId("watch-extra-ignore"), "*.bak, *.tmp2");
    await user.click(screen.getByTestId("watch-save-button"));

    await waitFor(() => {
      expect(bridge.updateWatchSettings).toHaveBeenCalledWith(
        expect.objectContaining({
          watchManagedFiles: true,
          powerMode: "eco",
          extraIgnorePatterns: ["*.bak", "*.tmp2"],
        }),
      );
    });
    expect(screen.getByTestId("watch-notice")).toHaveTextContent("已保存");
  });

  it("点击「立即检查全部变动」调用 reconcileWatchedNow 并展示对账统计", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      reconcileWatchedNow: vi.fn().mockResolvedValue({
        checkedTargets: 4,
        enqueuedFiles: 1,
        enqueuedFolders: 1,
        unchangedSkipped: 2,
        missingDetected: 0,
        cloudPlaceholdersSkipped: 0,
        deferredByPower: 0,
      }),
    });

    render(
      <WatchSettingsSection
        active
        bridge={bridge}
        onClose={vi.fn()}
      />,
    );

    const reconcileBtn = await screen.findByTestId("watch-reconcile-now");
    await user.click(reconcileBtn);

    await waitFor(() => {
      expect(bridge.reconcileWatchedNow).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByTestId("watch-notice")).toHaveTextContent(
      "已检查 4 个监控目标，触发 1 个文件 / 1 个文件夹重新分析，2 个无变化跳过。",
    );
  });

  it("监控设置字段值未变化时保存按钮禁用且点击无效，恢复原值后重新禁用", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(
      <WatchSettingsSection
        active
        bridge={bridge}
        onClose={vi.fn()}
      />,
    );

    const saveBtn = await screen.findByTestId("watch-save-button");
    await waitFor(() => {
      expect(bridge.getWatchSettings).toHaveBeenCalledTimes(1);
    });
    expect(saveBtn).toBeDisabled();
    await user.click(saveBtn);
    expect(bridge.updateWatchSettings).not.toHaveBeenCalled();

    const managedCheckbox = screen.getByTestId("watch-managed-files");
    await user.click(managedCheckbox);
    expect(saveBtn).toBeEnabled();

    await user.click(managedCheckbox);
    expect(saveBtn).toBeDisabled();

    const ignoreInput = screen.getByTestId("watch-extra-ignore");
    await user.type(ignoreInput, "*.bak");
    expect(saveBtn).toBeEnabled();

    await user.clear(ignoreInput);
    expect(saveBtn).toBeDisabled();
  });
});
