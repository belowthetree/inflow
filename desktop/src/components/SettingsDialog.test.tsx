import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { setPlatformOverrideForTest } from "../lib/platform";
import { SettingsDialog } from "./SettingsDialog";
import type { SettingsDialogProps } from "./SettingsDialog";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
  PipelineModelInput,
  PipelineModelSettings,
  PipelineSettings,
} from "../bridge/types";
import {
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_WHISPER_MODEL_STATUS,
} from "../bridge/types";
import type { WhisperModelController } from "../hooks/useWhisperModel";
import {
  TEST_EMBEDDING_PAGE,
  TEST_STORAGE_SETTINGS,
  createBridgeStub,
  testPipelineSettingsView,
} from "../test/bridgeStub";
import pipelineDefinitions from "../test/fixtures/pipeline-definitions.json";

/** 核心导出的工序选项默认值：测试不重复写第二份默认规则。 */
function fixtureDefault(stageId: string, key: string): boolean | number | string {
  const stage = pipelineDefinitions.find((candidate) => candidate.id === stageId);
  const option = stage?.options.find((candidate) => candidate.key === key);
  if (!option) {
    throw new Error(`fixture 缺少 ${stageId}.${key}`);
  }
  return option.default;
}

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
  model3d: {
    mode: "auto",
    engine: "builtin-software",
    available: true,
    detail: "内置纯 Rust 软渲染器（640px，2× SSAA）",
  },
};

function whisperController(
  overrides: Partial<WhisperModelController> = {},
): WhisperModelController {
  return {
    status: { ...DEFAULT_WHISPER_MODEL_STATUS },
    state: "ready",
    error: null,
    busy: false,
    progress: null,
    notice: null,
    refresh: vi.fn(),
    download: vi.fn<WhisperModelController["download"]>(),
    cancelDownload: vi.fn<WhisperModelController["cancelDownload"]>(),
    importModel: vi.fn<WhisperModelController["importModel"]>(),
    usePath: vi.fn<WhisperModelController["usePath"]>(),
    ...overrides,
  };
}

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
      reasoningEffort: "auto",
      visionEnabled: true,
      apiKeyConfigured: true,
      apiKeySource: "store",
      available: true,
    },
  ],
};

function pipelineModelSettings(
  overrides: Partial<PipelineModelSettings> = {},
): PipelineModelSettings {
  return {
    options: [
      {
        providerId: "opencode_go",
        providerLabel: "OpenCode Go",
        model: "deepseek-v4.1-flash",
      },
      { providerId: "ollama", providerLabel: "Ollama", model: "qwen2.5:7b" },
    ],
    selected: null,
    ...overrides,
  };
}

function renderDialog(
  overrides: {
    parsing?: Partial<SettingsDialogProps["parsing"]>;
    models?: Partial<SettingsDialogProps["models"]>;
    storage?: Partial<SettingsDialogProps["storage"]>;
    pipeline?: Partial<SettingsDialogProps["pipeline"]>;
    embedding?: Partial<SettingsDialogProps["embedding"]>;
    whisper?: WhisperModelController;
    bridge?: DesktopBridge;
    onPickFiles?: () => Promise<string[]>;
    mock?: boolean;
  } = {},
) {
  const parsing: SettingsDialogProps["parsing"] = {
    settings: { ...DEFAULT_PARSING_SETTINGS },
    status,
    state: "ready",
    error: null,
    saving: false,
    onSave: vi.fn().mockResolvedValue(undefined),
    ...overrides.parsing,
  };
  const models: SettingsDialogProps["models"] = {
    settings: modelSettings,
    providerState: "ready",
    providerError: null,
    savingModel: false,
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
    ...overrides.models,
  };
  const storage: SettingsDialogProps["storage"] = {
    settings: { ...TEST_STORAGE_SETTINGS },
    saving: false,
    onSave: vi.fn().mockResolvedValue(TEST_STORAGE_SETTINGS),
    ...overrides.storage,
  };
  const pipeline: SettingsDialogProps["pipeline"] = {
    view: testPipelineSettingsView(),
    state: "ready",
    error: null,
    saving: false,
    model: pipelineModelSettings(),
    modelState: "ready",
    modelError: null,
    modelSaving: false,
    onSave: vi.fn().mockResolvedValue(undefined),
    onSavePipelineModel: vi.fn().mockResolvedValue(undefined),
    ...overrides.pipeline,
  };
  const onRefresh = vi.fn();
  const bridge = overrides.bridge ?? createBridgeStub();
  const embedding: SettingsDialogProps["embedding"] = {
    page: structuredClone(TEST_EMBEDDING_PAGE),
    state: "ready",
    error: null,
    saving: false,
    downloading: false,
    progress: null,
    rebuilding: false,
    rebuildProgress: null,
    notice: null,
    setNotice: vi.fn(),
    save: vi.fn().mockResolvedValue(undefined),
    download: vi.fn().mockResolvedValue(undefined),
    cancelDownload: vi.fn().mockResolvedValue(undefined),
    deleteModel: vi.fn().mockResolvedValue(undefined),
    verifyModel: vi.fn().mockResolvedValue(true),
    rebuild: vi.fn().mockResolvedValue(undefined),
    refresh: vi.fn(),
    ...overrides.embedding,
  };
  render(
    <SettingsDialog
      open
      parsing={parsing}
      models={models}
      storage={storage}
      pipeline={pipeline}
      embedding={embedding}
      bridge={bridge}
      whisper={overrides.whisper ?? whisperController()}
      onPickFiles={overrides.onPickFiles ?? vi.fn().mockResolvedValue([])}
      onClose={vi.fn()}
      onRefresh={onRefresh}
      mock={overrides.mock}
    />,
  );
  return {
    parsing,
    models,
    storage,
    pipeline,
    onRefresh,
    // 断言沿用旧名字，指向同一批 mock。
    onSave: parsing.onSave,
    onSavePipeline: pipeline.onSave,
    onSaveStorage: storage.onSave,
  };
}

describe("SettingsDialog", () => {
  it("十个分组默认显示模型与联网合并面板，并可切换到外部订阅分组", async () => {
    const user = userEvent.setup();
    renderDialog();

    expect(screen.getByRole("dialog", { name: "设置" })).toBeInTheDocument();
    const tablist = screen.getByRole("tablist", { name: "设置分组" });
    expect(
      within(tablist)
        .getAllByRole("tab")
        .map((tab) => tab.textContent),
    ).toEqual([
      "模型与联网提供商、密钥与抓取",
      "数据与引擎存储、解析与向量",
      "任务流水线工序、关联与叙事",
      "监控与节能外部变动与电源策略",
      "外部订阅RSS / Atom / JSON Feed 与 OPML 自动收入",
      "记忆采集、条目与反馈",
      "常规语言、开机自启与版本更新",
      "快捷搜索全局快捷键与浮窗",
      "采集与集成划词、浏览器与系统右键",
      "图标与浮窗背景颜色",
    ]);

    expect(
      screen.getAllByText("OpenCode Go", { selector: ".model-provider-name" }),
    ).toHaveLength(1);
    expect(screen.getByText("当前可用")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "添加" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "保存设置" })).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /外部订阅/ }));
    expect(
      await screen.findByRole("heading", { name: "外部订阅中心" }),
    ).toBeInTheDocument();
  });

  it("模型与联网分组同屏展示模型提供商与联网工具，并支持子区导航", async () => {
    renderDialog();

    const nav = screen.getByRole("navigation", { name: "模型与联网分区导航" });
    expect(
      within(nav).getByRole("button", { name: "模型提供商" }),
    ).toBeInTheDocument();
    expect(
      within(nav).getByRole("button", { name: "联网工具" }),
    ).toBeInTheDocument();

    const providersGroup = screen.getByTestId("model-section-providers");
    expect(
      within(providersGroup).getByRole("heading", { name: "模型提供商" }),
    ).toBeInTheDocument();

    const webToolsGroup = screen.getByTestId("model-section-web-tools");
    expect(
      await within(webToolsGroup).findByRole("heading", { name: "联网工具" }),
    ).toBeInTheDocument();
    expect(
      within(webToolsGroup).getByTestId("web-tools-enabled"),
    ).toBeInTheDocument();
    expect(
      within(webToolsGroup).queryByRole("button", { name: "完成" }),
    ).not.toBeInTheDocument();
  });

  it("图标与浮窗分区分别设置应用内图标与桌面浮窗的背景色", async () => {
    const user = userEvent.setup();
    renderDialog();

    await user.click(screen.getByRole("tab", { name: /图标与浮窗/ }));

    expect(
      screen.getByRole("heading", { name: "图标与浮窗" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("icon-background-app-transparent")).toBeChecked();
    expect(screen.getByTestId("icon-background-floating-transparent")).toBeChecked();

    await user.click(screen.getByTestId("icon-background-app-white"));

    expect(screen.getByTestId("icon-background-app-white")).toBeChecked();
    expect(screen.getByTestId("icon-background-floating-transparent")).toBeChecked();
    expect(screen.getByTestId("icon-settings-badge")).toHaveTextContent("已自定义");

    // 恢复默认，避免影响其它用例。
    await user.click(screen.getByRole("button", { name: "恢复默认" }));
    expect(screen.getByTestId("icon-background-app-transparent")).toBeChecked();
  });

  it("记忆分区读取桥接设置并在重新打开时保持分区", async () => {
    const user = userEvent.setup();
    renderDialog();

    await user.click(screen.getByRole("tab", { name: /记忆/ }));

    expect(
      await screen.findByRole("heading", { name: "记忆" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByTestId("memory-settings-defaults-badge"),
    ).toHaveTextContent("默认设置");
    expect(screen.getByTestId("memory-demand-collection")).toBeChecked();
    expect(screen.getByTestId("memory-store-query-text")).not.toBeChecked();
    expect(screen.getByTestId("memory-session-preferences")).not.toBeChecked();
    expect(screen.getByTestId("memory-settings-save")).toBeDisabled();
    expect(screen.getByTestId("memory-settings-revision")).toHaveTextContent(
      "设置版本 1",
    );
  });

  it("向量检索分区显示推理设备偏好与运行状态", async () => {
    const user = userEvent.setup();
    const page = structuredClone(TEST_EMBEDDING_PAGE);
    page.settings.device = "cpu";
    page.runtime = {
      requestedDevice: "cpu",
      activeDevice: "cpu",
      fallbackReason: "DirectML 不可用：未找到兼容的显卡。",
    };
    renderDialog({ embedding: { page } });

    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    expect(screen.getByRole("radio", { name: /仅 CPU/ })).toBeChecked();
    expect(
      screen.getByRole("radio", { name: /自动（优先 GPU）/ }),
    ).not.toBeChecked();
    expect(
      screen.getByText(/当前设备：CPU；DirectML 不可用/),
    ).toBeInTheDocument();
  });

  it("模型设置读取失败时显示错误并允许重新读取", async () => {
    const user = userEvent.setup();
    const props = renderDialog({ models: { providerError: "核心连接中断" } });

    expect(screen.getByText("核心连接中断")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("数据与引擎页签合并展示数据存储、解析引擎与向量检索，并提供分区快速导航", async () => {
    const user = userEvent.setup();
    renderDialog();
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    expect(
      screen.getByRole("heading", { name: "数据与引擎" }),
    ).toBeInTheDocument();
    const nav = screen.getByRole("navigation", { name: "数据与引擎分区导航" });
    expect(
      within(nav)
        .getAllByRole("button")
        .map((btn) => btn.textContent),
    ).toEqual(["数据存储", "解析引擎", "向量检索"]);
    expect(screen.getByRole("heading", { name: "数据存储" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "解析引擎" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "向量检索" })).toBeInTheDocument();
  });

  it("常规页签默认开启开机自动启动并支持切换保存", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    renderDialog({ bridge });
    await user.click(screen.getByRole("tab", { name: /常规/ }));

    const checkbox = await screen.findByTestId("autostart-enabled");
    expect(checkbox).toBeChecked();
    expect(screen.getByTestId("autostart-status-badge")).toHaveTextContent(
      "已开启",
    );

    await user.click(checkbox);
    expect(bridge.updateAutostartSettings).toHaveBeenCalledWith({
      enabled: false,
    });
    expect(screen.getByTestId("autostart-status-badge")).toHaveTextContent(
      "已关闭",
    );
  });

  it("保存数据目录并明确提示重启与不迁移", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const storageSection = within(screen.getByTestId("data-engine-storage"));
    expect(storageSection.getByText("C:\\Users\\test\\.infoworld")).toBeInTheDocument();
    const input = storageSection.getByLabelText("新数据目录");
    await user.clear(input);
    await user.type(input, "  D:\\inflow  ");
    await user.click(storageSection.getByRole("button", { name: "保存目录" }));

    expect(props.onSaveStorage).toHaveBeenCalledWith("D:\\inflow");
    expect(storageSection.getByRole("status")).toHaveTextContent(
      "重启信息流后生效",
    );
    expect(storageSection.getByRole("status")).toHaveTextContent(
      "不会自动迁移或删除",
    );
  });

  it("等待重启时继续编辑 configuredDataDir，不回退到旧活动目录", async () => {
    const user = userEvent.setup();
    renderDialog({
      storage: {
        settings: {
          ...TEST_STORAGE_SETTINGS,
          dataDir: "C:\\OldActive",
          configuredDataDir: "D:\\PendingTarget",
          restartRequired: true,
        },
      },
    });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const storageSection = within(screen.getByTestId("data-engine-storage"));
    expect(storageSection.getByLabelText("新数据目录")).toHaveValue("D:\\PendingTarget");
    expect(storageSection.getByText("C:\\OldActive")).toBeInTheDocument();
    expect(storageSection.getByText("等待重启")).toBeInTheDocument();
  });

  it("环境变量覆盖时禁用目录修改并解释原因", async () => {
    const user = userEvent.setup();
    renderDialog({
      storage: {
        settings: {
          ...TEST_STORAGE_SETTINGS,
          dataDir: "C:\\EnvActive",
          configuredDataDir: "D:\\SavedButOverridden",
          source: "environment",
          canUpdate: false,
        },
      },
    });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const storageSection = within(screen.getByTestId("data-engine-storage"));
    expect(storageSection.getByLabelText("新数据目录")).toBeDisabled();
    expect(storageSection.getByLabelText("新数据目录")).toHaveValue("C:\\EnvActive");
    expect(storageSection.getByRole("button", { name: "保存目录" })).toBeDisabled();
    expect(
      storageSection.getByText(/INFOWORLD_DATA_DIR 环境变量优先/),
    ).toBeInTheDocument();
    expect(storageSection.getByText("环境变量覆盖")).toBeInTheDocument();
  });

  it("保留 OCR/ASR 配置、可用性检测与完整草稿保存", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const parsingSection = within(screen.getByTestId("data-engine-parsing"));
    expect(parsingSection.getByLabelText("OCR 引擎")).toHaveValue("auto");
    expect(parsingSection.getByLabelText("ASR 引擎")).toHaveValue("auto");
    expect(parsingSection.getByLabelText("Windows OCR 语言标签")).toBeInTheDocument();
    expect(parsingSection.getByText(/中文\(简体，中国\)/)).toBeInTheDocument();
    expect(parsingSection.getByText(/未检测到可用的语音转写引擎/)).toBeInTheDocument();
    // 旧 Python faster-whisper 文案与纯 UI 模型输入已移除，只描述 whisper-cli。
    expect(parsingSection.queryByText(/pip install faster-whisper/)).not.toBeInTheDocument();
    expect(parsingSection.queryByLabelText("faster-whisper 模型")).not.toBeInTheDocument();

    await user.selectOptions(parsingSection.getByLabelText("ASR 引擎"), "whisper_cpp");
    await user.type(
      parsingSection.getByLabelText("whisper-cli 命令或路径"),
      "C:\\tools\\whisper-cli.exe",
    );
    await user.type(
      parsingSection.getByLabelText("语音模型文件"),
      "C:\\models\\ggml-small.bin",
    );
    await user.click(parsingSection.getByRole("button", { name: "保存解析设置" }));

    const saved = vi.mocked(props.onSave).mock.calls[0]?.[0] as ParsingSettings;
    expect(saved.asrEngine).toBe("whisper_cpp");
    expect(saved.asrCommand).toBe("C:\\tools\\whisper-cli.exe");
    expect(saved.asrModel).toBe("C:\\models\\ggml-small.bin");
    // 九字段 DTO 不变：已移除的 faster-whisper 输入仍按原值随完整草稿保存。
    expect(saved.fasterWhisperModel).toBe("base");
  });

  it("显示后端错误并允许重新检测", async () => {
    const user = userEvent.setup();
    const props = renderDialog({
      parsing: { state: "error", error: "核心连接中断" },
    });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const parsingSection = within(screen.getByTestId("data-engine-parsing"));
    expect(parsingSection.getByText("核心连接中断")).toBeInTheDocument();
    await user.click(parsingSection.getByRole("button", { name: "重新检测" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("whisper 模型状态只显示名称与大小，并能发起下载", async () => {
    const user = userEvent.setup();
    const controller = whisperController();
    renderDialog({ whisper: controller });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    expect(
      screen.getByRole("heading", { name: "whisper 模型 · 语音转写" }),
    ).toBeInTheDocument();
    expect(screen.getByText("未配置")).toBeInTheDocument();
    expect(screen.getByLabelText("固定 whisper 模型")).toHaveValue("tiny");
    await user.click(screen.getByRole("button", { name: "下载并启用模型" }));
    expect(controller.download).toHaveBeenCalledWith("tiny");
  });

  it("下载中显示进度并允许取消", async () => {
    const user = userEvent.setup();
    const controller = whisperController({
      busy: true,
      progress: {
        active: true,
        profileId: "small",
        downloadedBytes: 1024,
        totalBytes: 2048,
      },
    });
    renderDialog({ whisper: controller });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    expect(screen.getByRole("button", { name: "下载并启用模型" })).toBeDisabled();
    expect(screen.getByText(/已下载 1 KiB \/ 2 KiB/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "取消模型下载" }));
    expect(controller.cancelDownload).toHaveBeenCalledTimes(1);
  });

  it("导入模型文件使用文件选择器并交给核心校验", async () => {
    const user = userEvent.setup();
    const controller = whisperController();
    const onPickFiles = vi
      .fn<() => Promise<string[]>>()
      .mockResolvedValue(["D:\\models\\ggml-small.bin"]);
    renderDialog({ whisper: controller, onPickFiles });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    await user.click(screen.getByRole("button", { name: "导入模型文件" }));
    expect(onPickFiles).toHaveBeenCalledTimes(1);
    expect(controller.importModel).toHaveBeenCalledWith(
      "D:\\models\\ggml-small.bin",
    );
    expect(screen.getByLabelText("本机模型文件路径")).toHaveValue(
      "D:\\models\\ggml-small.bin",
    );
  });

  it("使用本机模型文件路径只调用核心校验入口", async () => {
    const user = userEvent.setup();
    const controller = whisperController();
    renderDialog({ whisper: controller });
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const input = screen.getByLabelText("本机模型文件路径");
    await user.type(input, "D:\\ai\\ggml-medium.bin");
    await user.click(screen.getByRole("button", { name: "使用此模型文件" }));
    expect(controller.usePath).toHaveBeenCalledWith("D:\\ai\\ggml-medium.bin");
  });

  it("任务流水线页签按顺序显示五道工序，启停与选项编辑后保存完整草稿", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    expect(
      screen.getByRole("heading", { name: "任务流水线" }),
    ).toBeInTheDocument();
    const stages = screen.getAllByTestId("pipeline-stage");
    expect(stages.map((stage) => within(stage).getByRole("heading").textContent)).toEqual([
      "Agent 语义分类",
      "动态关联",
      "叙事更新",
      "语义实体索引",
      "文件夹语义解读",
    ]);
    expect(screen.getByRole("checkbox", { name: "启用任务流水线" })).toBeChecked();
    expect(screen.getByText(/no_work/)).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: "Agent 语义分类 · 启用工序" }),
    ).toBeChecked();

    const maxTags = screen.getByLabelText("Agent 语义分类 · 标签数量上限");
    expect(maxTags).toHaveValue(8);
    await user.clear(maxTags);
    await user.type(maxTags, "6");
    await user.click(screen.getByLabelText("Agent 语义分类 · 允许云端模型"));

    const minScore = screen.getByLabelText("动态关联 · 最低关联分数");
    expect(minScore).toHaveAttribute("min", "0");
    expect(minScore).toHaveAttribute("max", "1");
    expect(minScore).toHaveAttribute("step", "0.01");
    await user.clear(minScore);
    await user.type(minScore, "0.6");

    const maxPurposeChars = screen.getByLabelText("叙事更新 · 叙事用途字数上限");
    expect(maxPurposeChars).toHaveValue(2000);
    expect(maxPurposeChars).toHaveAttribute("min", "100");
    expect(maxPurposeChars).toHaveAttribute("max", "10000");
    expect(maxPurposeChars).toHaveAttribute("step", "1");
    await user.clear(maxPurposeChars);
    await user.type(maxPurposeChars, "3000");

    await user.click(screen.getByLabelText("叙事更新 · 启用工序"));
    expect(screen.getByText("已停用")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );

    const saved = vi.mocked(props.onSavePipeline).mock.calls[0]?.[0] as
      | PipelineSettings
      | undefined;
    expect(saved).toBeDefined();
    expect(saved?.enabled).toBe(true);
    expect(saved?.stages.map((stage) => stage.id)).toEqual([
      "semantic_classification",
      "relation_build",
      "narrative_update",
      "semantic_index",
      "folder_synthesis",
    ]);
    expect(saved?.stages[0]).toMatchObject({
      id: "semantic_classification",
      enabled: true,
      // 上面点击了一次布尔选项，保存值即 fixture 默认值的反值。
      options: {
        max_tags: 6,
        allow_cloud: !fixtureDefault("semantic_classification", "allow_cloud"),
      },
    });
    expect(saved?.stages[1]?.options.min_score).toBe(0.6);
    expect(saved?.stages[2]).toMatchObject({
      id: "narrative_update",
      enabled: false,
      options: {
        max_purpose_chars: 3000,
      },
    });
    expect(await screen.findByRole("status")).toHaveTextContent(
      "任务流水线设置已保存",
    );
  });

  it("流水线文本选项按 definitions 渲染并保存为字符串", async () => {
    const user = userEvent.setup();
    const custom = testPipelineSettingsView();
    custom.definitions[0].options.push({
      key: "prompt_locale",
      label: "提示语言",
      description: "附加给分类模型的提示语言。",
      kind: "text",
      default: "zh",
      min: null,
      max: null,
    });
    custom.settings.stages[0].options.prompt_locale = "zh";
    const props = renderDialog({ pipeline: { view: custom } });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    const input = screen.getByLabelText("Agent 语义分类 · 提示语言");
    expect(input).toHaveValue("zh");
    expect(input).toHaveAttribute("type", "text");
    await user.clear(input);
    await user.type(input, "en");
    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );

    const saved = vi.mocked(props.onSavePipeline).mock.calls[0]?.[0] as
      | PipelineSettings
      | undefined;
    expect(saved?.stages[0]?.options.prompt_locale).toBe("en");
  });

  it("流水线读取失败时显示真实错误并允许重新读取", async () => {
    const user = userEvent.setup();
    const props = renderDialog({
      pipeline: {
        view: null,
        state: "error",
        error: "核心连接中断，无法读取流水线设置。",
      },
    });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    expect(
      screen.getByText("核心连接中断，无法读取流水线设置。"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(props.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("流水线保存失败显示后端错误，保留草稿并可再次保存", async () => {
    const user = userEvent.setup();
    const onSavePipeline = vi
      .fn<(settings: PipelineSettings) => Promise<void>>()
      .mockRejectedValueOnce(new Error("核心拒绝保存：选项超出范围"))
      .mockResolvedValueOnce(undefined);
    renderDialog({ pipeline: { onSave: onSavePipeline } });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    const maxTags = screen.getByLabelText("Agent 语义分类 · 标签数量上限");
    await user.clear(maxTags);
    await user.type(maxTags, "5");
    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "核心拒绝保存：选项超出范围",
    );
    // 失败后不显示成功提示，草稿仍可继续修改。
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(maxTags).toHaveValue(5);

    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );
    expect(onSavePipeline).toHaveBeenCalledTimes(2);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "任务流水线设置已保存",
    );
  });

  it("流水线数值为空或非法时阻止保存，修正后才调用核心", async () => {
    const user = userEvent.setup();
    const props = renderDialog();
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    const maxTags = screen.getByLabelText("Agent 语义分类 · 标签数量上限");
    await user.clear(maxTags);
    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );

    expect(await screen.findByText("请输入数字。")).toBeInTheDocument();
    expect(maxTags).toHaveAttribute("aria-invalid", "true");
    expect(props.onSavePipeline).not.toHaveBeenCalled();

    await user.type(maxTags, "1.5");
    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );
    expect(await screen.findByText("请输入整数。")).toBeInTheDocument();
    expect(props.onSavePipeline).not.toHaveBeenCalled();

    await user.clear(maxTags);
    await user.type(maxTags, "7");
    expect(screen.queryByText("请输入整数。")).not.toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "保存流水线设置" }),
    );

    expect(props.onSavePipeline).toHaveBeenCalledTimes(1);
    const saved = vi.mocked(props.onSavePipeline).mock.calls[0]?.[0] as
      | PipelineSettings
      | undefined;
    expect(saved?.stages[0]?.options.max_tags).toBe(7);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "任务流水线设置已保存",
    );
  });

  it("Mock 下的流水线设置明确说明不会写入磁盘", async () => {
    const user = userEvent.setup();
    renderDialog({ mock: true });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    expect(screen.getByTestId("pipeline-mock-note")).toHaveTextContent(
      "不会写入磁盘",
    );
  });

  it("流水线页顶部显示模型下拉，选择后走独立保存命令", async () => {
    const user = userEvent.setup();
    const onSavePipelineModel = vi
      .fn<(input: PipelineModelInput) => Promise<void>>()
      .mockResolvedValue(undefined);
    const props = renderDialog({ pipeline: { onSavePipelineModel } });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    expect(
      screen.getByRole("heading", { name: "流水线模型" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("只影响分类与叙事，不改变 Agent/问答的活动模型。"),
    ).toBeInTheDocument();

    const select = screen.getByLabelText("流水线模型");
    expect(select).toHaveValue("");
    expect(select).toBeEnabled();
    expect(
      within(select).getByRole("option", { name: "跟随活动模型" }),
    ).toBeInTheDocument();
    expect(
      within(select).getByRole("option", { name: "Ollama · qwen2.5:7b" }),
    ).toBeInTheDocument();

    await user.selectOptions(select, "opencode_go::deepseek-v4.1-flash");

    expect(onSavePipelineModel).toHaveBeenCalledTimes(1);
    expect(onSavePipelineModel).toHaveBeenCalledWith({
      providerId: "opencode_go",
      model: "deepseek-v4.1-flash",
    });
    // 模型选择不混入工序草稿的保存按钮。
    expect(props.onSavePipeline).not.toHaveBeenCalled();
  });

  it("选择跟随活动模型会以空值清除流水线模型", async () => {
    const user = userEvent.setup();
    const onSavePipelineModel = vi
      .fn<(input: PipelineModelInput) => Promise<void>>()
      .mockResolvedValue(undefined);
    renderDialog({
      pipeline: {
        onSavePipelineModel,
        model: pipelineModelSettings({
          selected: {
            providerId: "opencode_go",
            providerLabel: "OpenCode Go",
            model: "deepseek-v4.1-flash",
          },
        }),
      },
    });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    const select = screen.getByLabelText("流水线模型");
    expect(select).toHaveValue("opencode_go::deepseek-v4.1-flash");

    await user.selectOptions(select, "");

    expect(onSavePipelineModel).toHaveBeenCalledWith({
      providerId: null,
      model: null,
    });
  });

  it("没有可配置模型时禁用下拉并说明原因", async () => {
    const user = userEvent.setup();
    renderDialog({ pipeline: { model: pipelineModelSettings({ options: [] }) } });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    expect(screen.getByLabelText("流水线模型")).toBeDisabled();
    expect(screen.getByText("还没有配置模型提供商")).toBeInTheDocument();
  });

  it("流水线模型保存中禁用下拉，失败时显示真实错误", async () => {
    const user = userEvent.setup();
    renderDialog({
      pipeline: {
        modelSaving: true,
        modelError: "核心拒绝保存流水线模型",
      },
    });
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));

    expect(screen.getByLabelText("流水线模型")).toBeDisabled();
    expect(screen.getByText("正在保存流水线模型…")).toBeInTheDocument();
    expect(screen.getByText("核心拒绝保存流水线模型")).toBeInTheDocument();
  });

  it("各分区字段值未变化时保存按钮禁用且点击无效，恢复原值后重新禁用", async () => {
    const user = userEvent.setup();
    const props = renderDialog();

    const modelSave = screen.getByRole("button", { name: "保存设置" });
    expect(modelSave).toBeDisabled();
    await user.click(modelSave);
    expect(props.models.onSaveProviders).not.toHaveBeenCalled();

    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

    const storageSection = within(screen.getByTestId("data-engine-storage"));
    const storageSave = storageSection.getByRole("button", { name: "保存目录" });
    expect(storageSave).toBeDisabled();
    await user.click(storageSave);
    expect(props.onSaveStorage).not.toHaveBeenCalled();

    const dirInput = storageSection.getByLabelText("新数据目录");
    await user.clear(dirInput);
    await user.type(dirInput, "D:\\inflow");
    expect(storageSave).toBeEnabled();
    await user.clear(dirInput);
    await user.type(dirInput, "C:\\InfoWorldData");
    expect(storageSave).toBeDisabled();

    const parsingSection = within(screen.getByTestId("data-engine-parsing"));
    const parsingSave = parsingSection.getByRole("button", {
      name: "保存解析设置",
    });
    expect(parsingSave).toBeDisabled();
    await user.click(parsingSave);
    expect(props.onSave).not.toHaveBeenCalled();

    const asrSelect = parsingSection.getByLabelText("ASR 引擎");
    await user.selectOptions(asrSelect, "whisper_cpp");
    expect(parsingSave).toBeEnabled();
    await user.selectOptions(asrSelect, "auto");
    expect(parsingSave).toBeDisabled();

    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));
    const pipelineSave = screen.getByRole("button", { name: "保存流水线设置" });
    expect(pipelineSave).toBeDisabled();
    await user.click(pipelineSave);
    expect(props.onSavePipeline).not.toHaveBeenCalled();

    const maxTags = screen.getByLabelText("Agent 语义分类 · 标签数量上限");
    await user.clear(maxTags);
    await user.type(maxTags, "6");
    expect(pipelineSave).toBeEnabled();
    await user.clear(maxTags);
    await user.type(maxTags, "8");
    expect(pipelineSave).toBeDisabled();
  });

  it("macOS 下数据与引擎解析区展示 Apple Vision OCR 并隐藏 Windows OCR 语言标签", async () => {
    setPlatformOverrideForTest("macos");
    try {
      const user = userEvent.setup();
      renderDialog();
      await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));

      const parsingSection = within(screen.getByTestId("data-engine-parsing"));
      expect(
        parsingSection.getByRole("option", { name: "自动（优先 Apple Vision OCR）" }),
      ).toBeInTheDocument();
      expect(
        parsingSection.getByRole("option", { name: "Apple Vision 内置 OCR" }),
      ).toBeInTheDocument();
      expect(
        parsingSection.queryByLabelText("Windows OCR 语言标签"),
      ).toBeNull();
    } finally {
      setPlatformOverrideForTest(null);
    }
  });
});
