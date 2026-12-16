import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_UPDATE_SETTINGS, type UpdateStatus } from "../../bridge/types";
import type { AppUpdaterController } from "../../hooks/useAppUpdater";
import { applyLocaleSettingsSnapshot } from "../../i18n";
import { UpdateSettingsCard } from "./UpdateSettingsCard";

function makeController(
  overrides: Partial<AppUpdaterController> = {},
  statusOverrides: Partial<UpdateStatus> = {},
): AppUpdaterController {
  return {
    settings: { ...DEFAULT_UPDATE_SETTINGS },
    status: {
      currentVersion: "0.1.5",
      installKind: "nsis",
      channel: "stable",
      state: "idle",
      downloadedBytes: 0,
      totalBytes: 0,
      release: null,
      lastCheckedAt: null,
      errorMessage: null,
      ...statusOverrides,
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
    ...overrides,
  };
}

describe("UpdateSettingsCard", () => {
  afterEach(() => {
    applyLocaleSettingsSnapshot({
      preference: "zh-CN",
      resolved: "zh-CN",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });
  });
  it("展示当前版本与安装形态，并支持切换正式/预发布渠道和镜像前缀", async () => {
    const user = userEvent.setup();
    const updater = makeController();

    render(<UpdateSettingsCard updater={updater} />);

    expect(screen.getByTestId("updater-current-version")).toHaveTextContent(
      "当前版本 v0.1.5",
    );
    expect(screen.getByTestId("updater-install-kind")).toHaveTextContent(
      "NSIS 安装版",
    );

    await user.click(screen.getByTestId("updater-channel-prerelease"));
    expect(updater.setChannel).toHaveBeenCalledWith("prerelease");

    await user.click(screen.getByText("下载网络加速（可选 GitHub HTTPS 镜像前缀）"));
    await user.type(
      screen.getByTestId("updater-mirror-input"),
      "https://ghproxy.example/",
    );
    await user.click(screen.getByTestId("updater-mirror-save"));
    expect(updater.updateSettings).toHaveBeenCalledWith({
      mirrorPrefix: "https://ghproxy.example/",
    });
  });

  it("在有 Agent 对话运行时要求二次确认才重启更新，空闲时直接重启", async () => {
    const user = userEvent.setup();
    const release = {
      version: "0.1.6",
      tag: "v0.1.6",
      channel: "stable" as const,
      publishedAt: "2026-12-15T08:00:00Z",
      releaseUrl: "https://github.com/belowthetree/inflow/releases/tag/v0.1.6",
      notes: "### 修复\n- 关键修复",
      fileName: "inflow_0.1.6_x64-setup.exe",
      sizeBytes: 120_000_000,
      canInstallInApp: true,
      unsupportedReason: null,
    };

    const busyUpdater = makeController(
      {},
      { state: "ready_to_install", downloadedBytes: 120_000_000, totalBytes: 120_000_000, release },
    );
    const { rerender } = render(
      <UpdateSettingsCard updater={busyUpdater} agentBusy />,
    );

    await user.click(screen.getByTestId("updater-install-btn"));
    expect(busyUpdater.installAndRestart).not.toHaveBeenCalled();
    expect(screen.getByTestId("updater-agent-confirm")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "确认重启并更新" }));
    expect(busyUpdater.installAndRestart).toHaveBeenCalledTimes(1);

    const idleUpdater = makeController(
      {},
      { state: "ready_to_install", downloadedBytes: 120_000_000, totalBytes: 120_000_000, release },
    );
    rerender(<UpdateSettingsCard updater={idleUpdater} agentBusy={false} />);
    await user.click(screen.getByTestId("updater-install-btn"));
    expect(idleUpdater.installAndRestart).toHaveBeenCalledTimes(1);
  });

  it("MSI 遇到预发布缺包时禁用下载按钮并展示提示与 CHANGELOG", async () => {
    const updater = makeController(
      {},
      {
        installKind: "msi",
        channel: "prerelease",
        state: "available",
        release: {
          version: "0.2.0-rc.1",
          tag: "v0.2.0-rc.1",
          channel: "prerelease",
          publishedAt: "2026-12-15T08:00:00Z",
          releaseUrl:
            "https://github.com/belowthetree/inflow/releases/tag/v0.2.0-rc.1",
          notes: "### 预发布\n- 测试项",
          fileName: null,
          sizeBytes: 0,
          canInstallInApp: false,
          unsupportedReason:
            "预发布版本暂仅提供 NSIS 安装包与便携版，当前 MSI 安装版可前往 GitHub 查看或等待正式版。",
        },
      },
    );

    render(<UpdateSettingsCard updater={updater} />);

    expect(screen.getByTestId("updater-release-notes")).toHaveTextContent("测试项");
    expect(screen.getByTestId("updater-unsupported-reason")).toHaveTextContent(
      "预发布版本暂仅提供 NSIS 安装包与便携版",
    );
    expect(screen.queryByTestId("updater-download-btn")).toBeNull();
    expect(screen.getByTestId("updater-open-github")).toBeEnabled();
  });

  it("识别并展示 macos_app 安装形态标签", () => {
    const updater = makeController({}, { installKind: "macos_app" });
    render(<UpdateSettingsCard updater={updater} />);
    expect(screen.getByTestId("updater-install-kind")).toHaveTextContent(
      "macOS 应用版",
    );
  });

  it("英文界面优先展示 notesByLocale，并本地化 unsupportedCode 与 errorCode", () => {
    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "en",
      aiOutputLanguage: "follow_content",
    });
    const updater = makeController(
      {},
      {
        state: "error",
        errorMessage: "服务器返回异常 HTTP 状态码：503",
        errorCode: "http_status",
        errorStatus: 503,
        release: {
          version: "0.2.0",
          tag: "v0.2.0",
          channel: "stable",
          publishedAt: "2026-12-15T08:00:00Z",
          releaseUrl:
            "https://github.com/belowthetree/inflow/releases/tag/v0.2.0",
          notes: "### 中文日志",
          notesByLocale: { en: "### English notes\n- Localized changelog" },
          fileName: null,
          sizeBytes: 0,
          canInstallInApp: false,
          unsupportedCode: "readonly_bundle",
          unsupportedReason: "当前应用正在从磁盘映像（DMG）运行",
        },
      },
    );

    render(<UpdateSettingsCard updater={updater} />);

    expect(screen.getByTestId("updater-release-notes")).toHaveTextContent(
      "Localized changelog",
    );
    expect(screen.getByTestId("updater-unsupported-reason")).toHaveTextContent(
      "Drag inflow.app into Applications",
    );
    expect(screen.getByTestId("updater-error")).toHaveTextContent("HTTP 503");
  });
});
