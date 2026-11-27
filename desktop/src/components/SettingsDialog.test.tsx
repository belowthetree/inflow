import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SettingsDialog } from "./SettingsDialog";
import type {
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
} from "../bridge/types";
import { DEFAULT_PARSING_SETTINGS } from "../bridge/types";
import { TEST_STORAGE_SETTINGS } from "../test/bridgeStub";

const status: ParsingStatus = {
  settings: { ...DEFAULT_PARSING_SETTINGS },
  ocr: {
    mode: "auto",
    engine: "windows-ocr",
    available: true,
    detail: "中文(简体，中国)",
  },
  asr: {
    mode: "auto",
    engine: "null",
    available: false,
    detail: "未检测到可用的语音转写引擎",
  },
};

const modelSettings: ModelSettings = {
  activeProvider: "opencode_go",
  available: true,
  providers: [
    {
      id: "opencode_go",
      label: "OpenCode Go",
      kind: "opencode_go",
      model: "deepseek-v4.1-flash",
      enabledModels: ["deepseek-v4.1-flash"],
      baseUrl: "https://opencode.ai/inference/go/openai/v1",
      apiKeyEnv: "OPENCODE_API_KEY",
      apiKeyConfigured: true,
      apiKeySource: "store",
      available: true,
    },
  ],
};

function renderDialog(
  overrides: Partial<Parameters<typeof SettingsDialog>[0]> = {},
) {
  const props: Parameters<typeof SettingsDialog>[0] = {
    open: true,
    settings: { ...DEFAULT_PARSING_SETTINGS },
    status,
    state: "ready",
    error: null,
    saving: false,
    modelSettings,
    storage: { ...TEST_STORAGE_SETTINGS },
    providerState: "ready",
    providerError: null,
    savingModel: false,
    savingStorage: false,
    onClose: vi.fn(),
    onRefresh: vi.fn(),
    onSave: vi.fn().mockResolvedValue(undefined),
    onSaveProviders: vi.fn().mockResolvedValue(modelSettings),
    onSaveProviderKey: vi.fn().mockResolvedValue(modelSettings),
    onListModels: vi.fn().mockResolvedValue({
      provider: "opencode_go",
      models: ["deepseek-v4.1-flash", "kimi-k3"],
    }),
    onTestModel: vi.fn().mockResolvedValue({
      provider: "opencode_go",
      model: "deepseek-v4.1-flash",
      reply: "pong",
    }),
    onSaveStorage: vi.fn().mockResolvedValue(TEST_STORAGE_SETTINGS),
    ...overrides,
  };
  render(<SettingsDialog {...props} />);
  return props;
}

describe("SettingsDialog", () => {
  it("三个分组默认显示模型提供商面板", () => {
    renderDialog();

    expect(screen.getByRole("dialog", { name: "设置" })).toBeInTheDocument();
    const tablist = screen.getByRole("tablist", { name: "设置分组" });
    expect(
      within(tablist)
        .getAllByRole("tab")
        .map((tab) => tab.textContent),
    ).toEqual([
      "模型提供商连接方式与密钥",
      "数据存储目录与启动覆盖",
      "解析引擎OCR 与 ASR",
    ]);

    expect(
      screen.getAllByText("OpenCode Go", { selector: ".model-provider-name" }),
    ).toHaveLength(1);
    expect(screen.getByText("当前可用")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "添加" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "保存设置" })).toBeInTheDocument();
  });

  it("模型设置读取失败时显示错误并允许重新读取", async () => {
    const user = userEvent.setup();
    const props = renderDialog({ providerError: "核心连接中断" });

    expect(screen.getByText("核心连接中断")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("保存数据目录并明确提示重启与不迁移", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    await user.click(screen.getByRole("tab", { name: /数据存储/ }));

    expect(screen.getByText("C:\\Users\\test\\.infoworld")).toBeInTheDocument();
    const input = screen.getByLabelText("新数据目录");
    await user.clear(input);
    await user.type(input, "  D:\\InfoWorld  ");
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    expect(props.onSaveStorage).toHaveBeenCalledWith("D:\\InfoWorld");
    expect(screen.getByRole("status")).toHaveTextContent(
      "重启 InfoWorld 后生效",
    );
    expect(screen.getByRole("status")).toHaveTextContent(
      "不会自动迁移或删除",
    );
  });

  it("等待重启时继续编辑 configuredDataDir，不回退到旧活动目录", async () => {
    const user = userEvent.setup();
    renderDialog({
      storage: {
        ...TEST_STORAGE_SETTINGS,
        dataDir: "C:\\OldActive",
        configuredDataDir: "D:\\PendingTarget",
        restartRequired: true,
      },
    });
    await user.click(screen.getByRole("tab", { name: /数据存储/ }));

    expect(screen.getByLabelText("新数据目录")).toHaveValue("D:\\PendingTarget");
    expect(screen.getByText("C:\\OldActive")).toBeInTheDocument();
    expect(screen.getByText("等待重启")).toBeInTheDocument();
  });

  it("环境变量覆盖时禁用目录修改并解释原因", async () => {
    const user = userEvent.setup();
    renderDialog({
      storage: {
        ...TEST_STORAGE_SETTINGS,
        dataDir: "C:\\EnvActive",
        configuredDataDir: "D:\\SavedButOverridden",
        source: "environment",
        canUpdate: false,
      },
    });
    await user.click(screen.getByRole("tab", { name: /数据存储/ }));

    expect(screen.getByLabelText("新数据目录")).toBeDisabled();
    expect(screen.getByLabelText("新数据目录")).toHaveValue("C:\\EnvActive");
    expect(screen.getByRole("button", { name: "保存设置" })).toBeDisabled();
    expect(
      screen.getByText(/INFOWORLD_DATA_DIR 环境变量优先/),
    ).toBeInTheDocument();
    expect(screen.getByText("环境变量覆盖")).toBeInTheDocument();
  });

  it("保留 OCR/ASR 配置、可用性检测与完整草稿保存", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    await user.click(screen.getByRole("tab", { name: /解析引擎/ }));

    expect(screen.getByLabelText("OCR 引擎")).toHaveValue("auto");
    expect(screen.getByLabelText("ASR 引擎")).toHaveValue("auto");
    expect(screen.getByLabelText("Windows OCR 语言标签")).toBeInTheDocument();
    expect(screen.getByText(/中文\(简体，中国\)/)).toBeInTheDocument();
    expect(screen.getByText(/未检测到可用的语音转写引擎/)).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("ASR 引擎"), "whisper_cpp");
    await user.type(
      screen.getByLabelText("whisper 命令或路径"),
      "C:\\tools\\whisper-cli.exe",
    );
    await user.type(
      screen.getByLabelText("语音模型文件"),
      "C:\\models\\ggml-small.bin",
    );
    await user.click(screen.getByRole("button", { name: "保存设置" }));

    const saved = vi.mocked(props.onSave).mock.calls[0]?.[0] as ParsingSettings;
    expect(saved.asrEngine).toBe("whisper_cpp");
    expect(saved.asrCommand).toBe("C:\\tools\\whisper-cli.exe");
    expect(saved.asrModel).toBe("C:\\models\\ggml-small.bin");
  });

  it("显示后端错误并允许重新检测", async () => {
    const user = userEvent.setup();
    const props = renderDialog({ state: "error", error: "核心连接中断" });
    await user.click(screen.getByRole("tab", { name: /解析引擎/ }));

    expect(screen.getByText("核心连接中断")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重新检测" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });
});
