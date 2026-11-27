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

const model: ModelSettings = {
  provider: "opencode_go",
  model: "glm-5.1",
  enabledModels: [],
  baseUrl: "https://opencode.ai/inference/go/openai/v1",
  apiKeyEnv: "OPENCODE_API_KEY",
  apiKeyConfigured: true,
  apiKeySource: "store",
  available: true,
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
    model,
    storage: { ...TEST_STORAGE_SETTINGS },
    providerState: "ready",
    providerError: null,
    savingModel: false,
    savingStorage: false,
    onClose: vi.fn(),
    onRefresh: vi.fn(),
    onSave: vi.fn().mockResolvedValue(undefined),
    onSaveModel: vi.fn().mockResolvedValue(model),
    onListModels: vi.fn().mockResolvedValue({
      provider: "opencode_go",
      models: ["glm-5.1", "glm-4.6"],
    }),
    onTestModel: vi.fn().mockResolvedValue({
      provider: "opencode_go",
      model: "glm-5.1",
      reply: "pong",
    }),
    onSaveStorage: vi.fn().mockResolvedValue(TEST_STORAGE_SETTINGS),
    ...overrides,
  };
  render(<SettingsDialog {...props} />);
  return props;
}

describe("SettingsDialog", () => {
  it("OpenCode Go 是首个云端内置预设，URL 与模型可编辑", async () => {
    const user = userEvent.setup();
    const props = renderDialog({
      model: {
        ...model,
        provider: "none",
        model: "",
        enabledModels: [],
        baseUrl: "",
        apiKeyEnv: "",
        apiKeyConfigured: false,
        apiKeySource: "none",
        available: false,
      },
    });

    expect(screen.getByRole("dialog", { name: "设置" })).toBeInTheDocument();
    const provider = screen.getByLabelText("模型提供商");
    const options = within(provider).getAllByRole("option");
    expect(options.map((option) => option.getAttribute("value"))).toEqual([
      "opencode_go",
      "none",
      "openai_compatible",
      "ollama",
    ]);

    await user.selectOptions(provider, "opencode_go");
    expect(screen.getByLabelText("Base URL")).toHaveValue(
      "https://opencode.ai/inference/go/openai/v1",
    );
    expect(screen.getByLabelText("模型")).toHaveValue(
      "deepseek-v4.1-flash",
    );
    expect(screen.getByLabelText("API Key 环境变量")).toHaveValue(
      "OPENCODE_API_KEY",
    );

    await user.clear(screen.getByLabelText("模型"));
    await user.type(screen.getByLabelText("模型"), "custom-model");
    await user.click(screen.getByRole("button", { name: "保存设置" }));
    expect(props.onSaveModel).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: "opencode_go",
        model: "custom-model",
        baseUrl: "https://opencode.ai/inference/go/openai/v1",
      }),
    );
  });

  it("API Key 为密码只写输入，非空保存/替换且读取状态只显示 configured/source", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    const input = screen.getByLabelText("新 API Key");
    expect(input).toHaveAttribute("type", "password");
    expect(input).toHaveValue("");
    expect(screen.getByText(/已配置 · 独立密钥存储/)).toBeInTheDocument();
    expect(screen.queryByDisplayValue("secret-key")).not.toBeInTheDocument();

    await user.type(input, "secret-key");
    await user.click(screen.getByRole("button", { name: "保存设置" }));
    expect(props.onSaveModel).toHaveBeenCalledWith({
      provider: "opencode_go",
      model: "glm-5.1",
      enabledModels: [],
      baseUrl: "https://opencode.ai/inference/go/openai/v1",
      apiKeyEnv: "OPENCODE_API_KEY",
      apiKey: "secret-key",
    });
  });

  it("留空不覆盖密钥，只有显式清除才发送 clearApiKey", async () => {
    const user = userEvent.setup();
    const props = renderDialog();

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const blankPatch = vi.mocked(props.onSaveModel).mock.calls[0]?.[0];
    expect(blankPatch).not.toHaveProperty("apiKey");
    expect(blankPatch).not.toHaveProperty("clearApiKey");

    await user.click(
      screen.getByRole("checkbox", { name: /显式清除已保存的 API Key/ }),
    );
    expect(screen.getByLabelText("新 API Key")).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const clearPatch = vi.mocked(props.onSaveModel).mock.calls[1]?.[0];
    expect(clearPatch).toMatchObject({ clearApiKey: true });
    expect(clearPatch).not.toHaveProperty("apiKey");
  });

  it("Ollama 使用原生 API 根地址，离线模式禁止提交秘密", async () => {
    const user = userEvent.setup();
    const offlineModel: ModelSettings = {
      ...model,
      provider: "none",
      model: "",
      enabledModels: [],
      baseUrl: "",
      apiKeyEnv: "",
      apiKeyConfigured: false,
      apiKeySource: "none",
      available: false,
    };
    const props = renderDialog({ model: offlineModel });

    expect(screen.getByLabelText("新 API Key")).toBeDisabled();
    expect(
      screen.getByRole("checkbox", { name: /显式清除已保存的 API Key/ }),
    ).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const patch = vi.mocked(props.onSaveModel).mock.calls[0]?.[0];
    expect(patch).not.toHaveProperty("apiKey");
    expect(patch).not.toHaveProperty("clearApiKey");

    await user.selectOptions(screen.getByLabelText("模型提供商"), "ollama");
    expect(screen.getByLabelText("Base URL")).toHaveValue(
      "http://127.0.0.1:11434",
    );
    expect(screen.getByText(/Ollama 原生 \/api\/chat/)).toBeInTheDocument();
  });

  it("模型配置读取期间禁止保存，避免默认离线值覆盖核心配置", async () => {
    const user = userEvent.setup();
    const props = renderDialog({ providerState: "loading" });
    const save = screen.getByRole("button", { name: "保存设置" });
    expect(save).toBeDisabled();
    expect(screen.getByLabelText("模型提供商")).toBeDisabled();
    await user.click(save);
    expect(props.onSaveModel).not.toHaveBeenCalled();
  });

  it("获取模型后勾选启用，并把启用列表随保存提交", async () => {
    const user = userEvent.setup();
    const props = renderDialog();

    await user.click(screen.getByRole("button", { name: "获取模型" }));
    expect(props.onListModels).toHaveBeenCalledWith({
      provider: "opencode_go",
      baseUrl: "https://opencode.ai/inference/go/openai/v1",
      apiKeyEnv: "OPENCODE_API_KEY",
    });

    expect(
      await screen.findByRole("group", { name: "可用模型" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "glm-5.1" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "glm-4.6" })).not.toBeChecked();

    await user.click(screen.getByRole("checkbox", { name: "glm-4.6" }));
    expect(screen.getByRole("checkbox", { name: "glm-4.6" })).toBeChecked();
    // 启用池非空后，模型字段变为受控选择，当前模型保持在其中。
    expect(screen.getByLabelText("模型")).toHaveValue("glm-5.1");

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    expect(props.onSaveModel).toHaveBeenCalledWith(
      expect.objectContaining({
        model: "glm-5.1",
        enabledModels: ["glm-5.1", "glm-4.6"],
      }),
    );
  });

  it("取消勾选当前模型后自动切换到剩余启用模型", async () => {
    const user = userEvent.setup();
    const props = renderDialog();

    await user.click(screen.getByRole("button", { name: "获取模型" }));
    await screen.findByRole("group", { name: "可用模型" });
    await user.click(screen.getByRole("checkbox", { name: "glm-4.6" }));
    expect(screen.getByLabelText("模型")).toHaveValue("glm-5.1");

    await user.click(screen.getByRole("checkbox", { name: "glm-5.1" }));
    expect(screen.getByLabelText("模型")).toHaveValue("glm-4.6");

    await user.click(screen.getByRole("button", { name: "保存设置" }));
    const patch = vi.mocked(props.onSaveModel).mock.calls[0]?.[0];
    expect(patch?.model).toBe("glm-4.6");
    expect(patch?.enabledModels).toEqual(["glm-4.6"]);
  });

  it("获取失败时显示错误且保留已有启用选择", async () => {
    const user = userEvent.setup();
    const props = renderDialog({
      model: { ...model, enabledModels: ["glm-5.1", "glm-4.6"] },
    });
    vi.mocked(props.onListModels).mockRejectedValueOnce(
      new Error("模型端点不可达"),
    );

    expect(screen.getByText(/已启用 2 个模型/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "获取模型" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("模型端点不可达");
    expect(screen.getByText(/已启用 2 个模型/)).toBeInTheDocument();
  });

  it("获取到空列表时提示没有模型而不是报错", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    vi.mocked(props.onListModels).mockResolvedValueOnce({
      provider: "opencode_go",
      models: [],
    });

    await user.click(screen.getByRole("button", { name: "获取模型" }));

    expect(
      await screen.findByText("该提供商没有返回任何模型。"),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("测试连接发送当前草稿并显示成功回复", async () => {
    const user = userEvent.setup();
    const props = renderDialog();

    await user.click(screen.getByRole("button", { name: "测试连接" }));

    expect(props.onTestModel).toHaveBeenCalledWith({
      provider: "opencode_go",
      model: "glm-5.1",
      baseUrl: "https://opencode.ai/inference/go/openai/v1",
      apiKeyEnv: "OPENCODE_API_KEY",
    });
    expect(await screen.findByText(/连接成功：pong/)).toBeInTheDocument();
  });

  it("测试连接失败时显示提供商的真实错误", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    vi.mocked(props.onTestModel).mockRejectedValueOnce(
      new Error(
        "model endpoint returned HTTP 402: Insufficient balance. Top up",
      ),
    );

    await user.click(screen.getByRole("button", { name: "测试连接" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "HTTP 402",
    );
  });

  it("没有模型时禁用测试连接", () => {
    renderDialog({ model: { ...model, model: "" } });
    expect(screen.getByRole("button", { name: "测试连接" })).toBeDisabled();
  });

  it("OpenCode Go 使用按量付费端点时提示套餐并提供一键改用 Go 端点", async () => {
    const user = userEvent.setup();
    renderDialog({
      model: {
        ...model,
        baseUrl: "https://opencode.ai/inference/openai/v1",
      },
    });

    expect(screen.getByText(/只能用于 Go 专属端点/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "改用 Go 端点" }));

    expect(screen.getByLabelText("Base URL")).toHaveValue(
      "https://opencode.ai/inference/go/openai/v1",
    );
    expect(screen.queryByText(/只能用于 Go 专属端点/)).not.toBeInTheDocument();
  });

  it("获取模型把尚未保存的草稿 API Key 交给桥接层", async () => {
    const user = userEvent.setup();
    const props = renderDialog({
      model: {
        ...model,
        enabledModels: [],
        apiKeyConfigured: false,
        apiKeySource: "none",
      },
    });

    await user.type(screen.getByLabelText("新 API Key"), "draft-secret");
    await user.click(screen.getByRole("button", { name: "获取模型" }));

    expect(props.onListModels).toHaveBeenCalledWith(
      expect.objectContaining({ apiKey: "draft-secret" }),
    );
  });

  it("离线模式或缺少 Base URL 时无法获取模型", () => {
    renderDialog({
      model: {
        ...model,
        provider: "none",
        model: "",
        enabledModels: [],
        baseUrl: "",
        apiKeyEnv: "",
        available: false,
      },
    });
    expect(screen.getByRole("button", { name: "获取模型" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "测试连接" })).toBeDisabled();
  });

  it("已有 Base URL 但模型配置读取中时禁止获取模型", () => {
    renderDialog({ providerState: "loading" });
    expect(screen.getByRole("button", { name: "获取模型" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "测试连接" })).toBeDisabled();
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
    expect(screen.getByRole("status")).toHaveTextContent("重启 InfoWorld 后生效");
    expect(screen.getByRole("status")).toHaveTextContent("不会自动迁移或删除");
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
    expect(screen.getByText(/INFOWORLD_DATA_DIR 环境变量优先/)).toBeInTheDocument();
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
