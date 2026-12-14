import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UpdateReleaseInfo, UpdateStatus } from "../bridge/types";
import { DEFAULT_UPDATE_SETTINGS } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import { useAppUpdater } from "./useAppUpdater";

const SAMPLE_RELEASE: UpdateReleaseInfo = {
  version: "0.2.0-beta.1",
  tag: "v0.2.0-beta.1",
  channel: "prerelease",
  publishedAt: "2026-12-15T08:00:00Z",
  releaseUrl: "https://github.com/belowthetree/inflow/releases/tag/v0.2.0-beta.1",
  notes: "### 新增\n- 预发布测试说明",
  fileName: "inflow_0.2.0-beta.1_x64-setup.exe",
  sizeBytes: 120_000_000,
  canInstallInApp: true,
  unsupportedReason: null,
};

function makeStatus(overrides: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: "0.1.5",
    installKind: "nsis",
    channel: "stable",
    state: "idle",
    downloadedBytes: 0,
    totalBytes: 0,
    release: null,
    lastCheckedAt: null,
    errorMessage: null,
    ...overrides,
  };
}

describe("useAppUpdater", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("启动延迟 15 秒执行一次静默检查，并支持忽略当前版本", async () => {
    vi.useFakeTimers();
    const availableStatus = makeStatus({
      channel: "prerelease",
      state: "available",
      totalBytes: SAMPLE_RELEASE.sizeBytes,
      release: SAMPLE_RELEASE,
    });
    const bridge = createBridgeStub({
      getUpdateSettings: vi.fn().mockResolvedValue({
        ...DEFAULT_UPDATE_SETTINGS,
        channel: "prerelease",
      }),
      getUpdateStatus: vi.fn().mockResolvedValue(makeStatus({ channel: "prerelease" })),
      checkForUpdates: vi.fn().mockResolvedValue(availableStatus),
      updateUpdateSettings: vi.fn().mockResolvedValue({
        ...DEFAULT_UPDATE_SETTINGS,
        channel: "prerelease",
        skippedVersion: "0.2.0-beta.1",
      }),
    });

    const { result } = renderHook(() => useAppUpdater(bridge, false));

    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current.loading).toBe(false);
    expect(bridge.checkForUpdates).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });

    expect(bridge.checkForUpdates).toHaveBeenCalledWith(false);
    expect(result.current.hasVisibleUpdate).toBe(true);
    expect(result.current.status?.release?.version).toBe("0.2.0-beta.1");

    vi.useRealTimers();
    await act(async () => {
      await result.current.skipCurrentRelease();
    });

    expect(bridge.updateUpdateSettings).toHaveBeenCalledWith({
      skippedVersion: "0.2.0-beta.1",
    });
    expect(result.current.hasVisibleUpdate).toBe(false);
  });

  it("下载阶段按 500ms 轮询并在就绪态自动停止轮询", async () => {
    vi.useFakeTimers();
    const downloading = makeStatus({
      state: "downloading",
      downloadedBytes: 40_000_000,
      totalBytes: 120_000_000,
      release: SAMPLE_RELEASE,
    });
    const ready = makeStatus({
      state: "ready_to_install",
      downloadedBytes: 120_000_000,
      totalBytes: 120_000_000,
      release: SAMPLE_RELEASE,
    });

    const getUpdateStatus = vi
      .fn()
      .mockResolvedValueOnce(makeStatus())
      .mockResolvedValueOnce(downloading)
      .mockResolvedValueOnce(ready);
    const bridge = createBridgeStub({
      getUpdateStatus,
      downloadUpdate: vi.fn().mockResolvedValue(downloading),
    });

    const { result } = renderHook(() => useAppUpdater(bridge, true));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    await act(async () => {
      await result.current.startDownload();
    });
    expect(result.current.status?.state).toBe("downloading");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(result.current.status?.downloadedBytes).toBe(40_000_000);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(result.current.status?.state).toBe("ready_to_install");

    const callsAfterReady = getUpdateStatus.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_500);
    });
    expect(getUpdateStatus.mock.calls.length).toBe(callsAfterReady);
  });

  it("切换渠道后保存设置并立即触发强制检查", async () => {
    const preStatus = makeStatus({
      channel: "prerelease",
      state: "available",
      release: SAMPLE_RELEASE,
    });
    const bridge = createBridgeStub({
      updateUpdateSettings: vi.fn().mockResolvedValue({
        ...DEFAULT_UPDATE_SETTINGS,
        channel: "prerelease",
      }),
      checkForUpdates: vi.fn().mockResolvedValue(preStatus),
    });

    const { result } = renderHook(() => useAppUpdater(bridge, true));
    await waitFor(() => expect(result.current.loading).toBe(false));

    await act(async () => {
      await result.current.setChannel("prerelease");
    });

    expect(bridge.updateUpdateSettings).toHaveBeenCalledWith({
      channel: "prerelease",
    });
    expect(bridge.checkForUpdates).toHaveBeenCalledWith(true);
    expect(result.current.status?.release?.version).toBe("0.2.0-beta.1");
  });
});
