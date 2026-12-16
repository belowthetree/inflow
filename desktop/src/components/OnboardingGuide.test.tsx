import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { EmbeddingModelsStatus } from "../bridge/types";
import { TEST_EMBEDDING_PAGE, createBridgeStub } from "../test/bridgeStub";
import { OnboardingGuide } from "./OnboardingGuide";

describe("OnboardingGuide 全屏五页使用向导", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    window.localStorage.clear();
  });

  it("以全屏五页展示且无跳过按钮，支持逐步浏览 API/依赖/收入/搜索到开始使用", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    const onClose = vi.fn();

    const { container } = render(
      <OnboardingGuide open={true} bridge={bridge} onClose={onClose} />,
    );

    const guide = screen.getByRole("dialog", { name: "信息流使用说明" });
    expect(guide).toHaveClass("onboarding-screen");
    expect(guide).toHaveAttribute("aria-modal", "true");
    expect(container.querySelector(".onboarding-backdrop")).toBeNull();
    expect(container.querySelector(".onboarding-dialog")).toBeNull();

    // 第 1 页：欢迎页，只有「下一页」
    expect(within(guide).getByText("1 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", { name: "欢迎使用信息流" }),
    ).toBeInTheDocument();
    expect(within(guide).queryAllByRole("tab")).toHaveLength(0);
    expect(
      within(guide)
        .getAllByRole("button")
        .map((btn) => btn.textContent?.trim()),
    ).toEqual(["下一页"]);

    // 第 2 页：API 设置（可选）
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("2 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "连接 AI 模型与联网抓取（可选）",
      }),
    ).toBeInTheDocument();
    expect(
      within(guide).getByRole("button", { name: "上一页" }),
    ).toBeInTheDocument();

    // 可正常回退第 1 页并前进至第 3 页
    await user.click(within(guide).getByRole("button", { name: "上一页" }));
    expect(within(guide).getByText("1 / 5")).toBeInTheDocument();
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("2 / 5")).toBeInTheDocument();

    // 第 3 页：依赖下载（可选）
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("3 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "按需下载本地离线模型（可选）",
      }),
    ).toBeInTheDocument();

    // 第 4 页：直接拖入文件就可以使用（仅上一页 / 下一页）
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("4 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", { name: "直接拖入文件就可以使用" }),
    ).toBeInTheDocument();
    expect(within(guide).getByText(/拖入文件与文件夹/)).toBeInTheDocument();
    expect(within(guide).getByText(/随时记录文章与笔记/)).toBeInTheDocument();
    expect(within(guide).getByText(/本机加密保存密码/)).toBeInTheDocument();
    expect(
      within(guide)
        .getAllByRole("button")
        .map((btn) => btn.textContent?.trim()),
    ).toEqual(["上一页", "下一页"]);

    // 第 5 页：使用快捷键或在应用里搜索（仅上一页 / 开始使用）
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("5 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "使用快捷键或在应用里搜索",
      }),
    ).toBeInTheDocument();
    expect(
      within(guide)
        .getAllByRole("button")
        .map((btn) => btn.textContent?.trim()),
    ).toEqual(["上一页", "开始使用"]);

    await user.click(within(guide).getByRole("button", { name: "开始使用" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("支持键盘 ArrowRight / ArrowLeft / PageDown / PageUp 翻页，且焦点在输入框时不误翻页", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(<OnboardingGuide open={true} bridge={bridge} onClose={vi.fn()} />);

    expect(screen.getByText("1 / 5")).toBeInTheDocument();
    await user.keyboard("{ArrowLeft}");
    expect(screen.getByText("1 / 5")).toBeInTheDocument();

    await user.keyboard("{ArrowRight}");
    expect(screen.getByText("2 / 5")).toBeInTheDocument();

    // 在第 2 页的输入框内按方向键不触发翻页
    const baseUrlInput = screen.getByLabelText("Base URL");
    baseUrlInput.focus();
    await user.keyboard("{ArrowRight}");
    expect(screen.getByText("2 / 5")).toBeInTheDocument();
    await user.keyboard("{ArrowLeft}");
    expect(screen.getByText("2 / 5")).toBeInTheDocument();

    // 焦点离开输入框后正常翻页
    screen.getByRole("dialog", { name: "信息流使用说明" }).focus();
    await user.keyboard("{PageDown}");
    expect(screen.getByText("3 / 5")).toBeInTheDocument();

    await user.keyboard("{PageDown}");
    expect(screen.getByText("4 / 5")).toBeInTheDocument();

    await user.keyboard("{PageDown}");
    expect(screen.getByText("5 / 5")).toBeInTheDocument();

    await user.keyboard("{ArrowRight}");
    expect(screen.getByText("5 / 5")).toBeInTheDocument();

    await user.keyboard("{PageUp}");
    expect(screen.getByText("4 / 5")).toBeInTheDocument();
  });

  it("第 2 页支持填写与测试模型 API、按顺序加密保存密钥且不落 localStorage，并支持联网抓取配置", async () => {
    const user = userEvent.setup();
    const callOrder: string[] = [];
    const existingOllama = {
      id: "ollama",
      label: "Ollama",
      kind: "ollama" as const,
      model: "qwen2.5:7b",
      enabledModels: ["qwen2.5:7b"],
      baseUrl: "http://127.0.0.1:11434",
      apiKeyEnv: "",
      reasoningEffort: "auto" as const,
      visionEnabled: true,
      apiKeyConfigured: false,
      apiKeySource: "none" as const,
      available: true,
    };
    const saveModelProviders = vi
      .fn<DesktopBridge["saveModelProviders"]>()
      .mockImplementation(async (input) => {
        callOrder.push("saveModelProviders");
        return {
          activeProvider: input.activeProvider,
          available: true,
          providers: input.providers.map((p) => ({
            ...p,
            reasoningEffort: p.reasoningEffort ?? "auto",
            visionEnabled: p.visionEnabled ?? true,
            apiKeyConfigured: p.id === "ollama" ? false : true,
            apiKeySource: p.id === "ollama" ? "none" : ("store" as const),
            available: true,
          })),
        };
      });
    const updateModelProviderKey = vi
      .fn<DesktopBridge["updateModelProviderKey"]>()
      .mockImplementation(async () => {
        callOrder.push("updateModelProviderKey");
        return {
          activeProvider: "openai_compatible",
          available: true,
          providers: [existingOllama],
        };
      });
    const testModel = vi
      .fn<DesktopBridge["testModel"]>()
      .mockResolvedValue({
        provider: "openai_compatible",
        model: "gpt-4o",
        reply: "pong-ok",
      });
    const testWebTools = vi
      .fn<DesktopBridge["testWebTools"]>()
      .mockResolvedValue({
        ok: true,
        endpoint: "https://api.deepseek.com/v1/tools/fetch",
        testedUrl: "https://example.com",
        fetchedTitle: "DeepSeek 文档",
        contentChars: 512,
        latencyMs: 88,
      });
    const updateWebToolsSettings = vi
      .fn<DesktopBridge["updateWebToolsSettings"]>()
      .mockResolvedValue({
        enabled: true,
        deepseekBaseUrl: "https://api.deepseek.com",
        apiKeyConfigured: true,
      });

    const bridge = createBridgeStub({
      getModelSettings: vi.fn().mockResolvedValue({
        activeProvider: "ollama",
        available: true,
        providers: [existingOllama],
      }),
      saveModelProviders,
      updateModelProviderKey,
      testModel,
      testWebTools,
      updateWebToolsSettings,
    });

    render(<OnboardingGuide open={true} bridge={bridge} onClose={vi.fn()} />);

    await user.click(screen.getByRole("button", { name: "下一页" }));
    expect(screen.getByText("2 / 5")).toBeInTheDocument();

    // 选择 OpenAI 兼容预设并填写配置
    await user.click(screen.getByRole("radio", { name: /OpenAI 兼容/ }));
    const modelInput = screen.getByLabelText("模型名称");
    await user.clear(modelInput);
    await user.type(modelInput, "gpt-4o");
    const apiKeyInput = screen.getByLabelText("API Key");
    expect(apiKeyInput).toHaveAttribute("type", "password");
    await user.type(apiKeyInput, "sk-secret-onboarding");

    // 测试连接
    await user.click(screen.getByRole("button", { name: "测试连接" }));
    expect(testModel).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: "openai_compatible",
        model: "gpt-4o",
        apiKey: "sk-secret-onboarding",
      }),
    );
    expect(await screen.findByText(/连接成功：pong-ok/)).toBeInTheDocument();

    // 保存模型配置：保留原有 ollama 提供商，先 saveModelProviders 再 updateModelProviderKey
    await user.click(screen.getByRole("button", { name: "保存模型配置" }));
    await waitFor(() =>
      expect(callOrder).toEqual(["saveModelProviders", "updateModelProviderKey"]),
    );
    expect(saveModelProviders).toHaveBeenCalledWith(
      expect.objectContaining({
        activeProvider: "openai_compatible",
        providers: expect.arrayContaining([
          expect.objectContaining({ id: "ollama" }),
          expect.objectContaining({
            id: "openai_compatible",
            model: "gpt-4o",
          }),
        ]),
      }),
    );
    expect(updateModelProviderKey).toHaveBeenCalledWith({
      providerId: "openai_compatible",
      apiKey: "sk-secret-onboarding",
    });
    expect(apiKeyInput).toHaveValue("");
    expect(window.localStorage.length).toBe(0);

    // 展开并测试/保存 DeepSeek 联网抓取（可选）
    await user.click(
      screen.getByRole("button", { name: /DeepSeek 联网网页抓取（可选）/ }),
    );
    const webKeyInput = await screen.findByLabelText("DeepSeek API 密钥");
    await user.type(webKeyInput, "sk-ds-web");
    await user.click(screen.getByRole("button", { name: "测试抓取" }));
    expect(
      await screen.findByText(/测试成功 · 标题「DeepSeek 文档」/),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "保存联网配置" }));
    await waitFor(() => expect(updateWebToolsSettings).toHaveBeenCalledTimes(1));
    expect(updateWebToolsSettings).toHaveBeenCalledWith({
      enabled: true,
      deepseekBaseUrl: "https://api.deepseek.com",
      apiKey: "sk-ds-web",
    });
    expect(webKeyInput).toHaveValue("");
  });

  it("第 3 页在桌面运行时支持一键下载 ONNX 向量模型（含取消）与语音模型，Mock 预览禁用下载", async () => {
    const user = userEvent.setup();
    let resolveDownload!: (value: EmbeddingModelsStatus) => void;
    const downloadEmbeddingModel = vi
      .fn<DesktopBridge["downloadEmbeddingModel"]>()
      .mockImplementation(
        () =>
          new Promise<EmbeddingModelsStatus>((resolve) => {
            resolveDownload = resolve;
          }),
      );
    const cancelEmbeddingModelDownload = vi
      .fn<DesktopBridge["cancelEmbeddingModelDownload"]>()
      .mockResolvedValue({ cancelled: true });
    const downloadWhisperModel = vi
      .fn<DesktopBridge["downloadWhisperModel"]>()
      .mockResolvedValue({
        engine: "whisper-cli",
        mode: "auto",
        configured: true,
        available: true,
        detail: "已配置 ggml-tiny.bin",
        model: {
          name: "ggml-tiny.bin",
          sizeBytes: 77_700_000,
          origin: "managed",
        },
        profiles: [
          {
            id: "tiny",
            fileName: "ggml-tiny.bin",
            label: "Tiny (75 MB)",
            sizeBytes: 77_700_000,
          },
        ],
      });

    const tauriBridge = createBridgeStub({
      info: {
        runtime: "tauri",
        bridgeName: "TauriDesktopBridge",
        storage: "local-core",
        persistence: true,
        description: "嵌入式核心",
      },
      getEmbeddingPage: vi
        .fn<DesktopBridge["getEmbeddingPage"]>()
        .mockResolvedValue(structuredClone(TEST_EMBEDDING_PAGE)),
      embeddingModelDownloadProgress: vi
        .fn<DesktopBridge["embeddingModelDownloadProgress"]>()
        .mockResolvedValue({
          active: true,
          modelId: "bge-m3",
          downloadedBytes: 120_000_000,
          totalBytes: 240_000_000,
          file: "onnx/model.onnx",
          filesDone: 1,
          filesTotal: 2,
        }),
      downloadEmbeddingModel,
      cancelEmbeddingModelDownload,
      getWhisperModelStatus: vi
        .fn<DesktopBridge["getWhisperModelStatus"]>()
        .mockResolvedValue({
          engine: "whisper-cli",
          mode: "auto",
          configured: false,
          available: false,
          detail: "未配置",
          model: null,
          profiles: [
            {
              id: "tiny",
              fileName: "ggml-tiny.bin",
              label: "Tiny (75 MB)",
              sizeBytes: 77_700_000,
            },
          ],
        }),
      downloadWhisperModel,
    });

    const { unmount } = render(
      <OnboardingGuide open={true} bridge={tauriBridge} onClose={vi.fn()} />,
    );

    await user.click(screen.getByRole("button", { name: "下一页" }));
    await user.click(screen.getByRole("button", { name: "下一页" }));
    expect(screen.getByText("3 / 5")).toBeInTheDocument();

    const downloadButtons = await screen.findAllByRole("button", {
      name: "下载模型",
    });
    expect(downloadButtons.length).toBeGreaterThan(0);
    await user.click(downloadButtons[0]!);
    expect(downloadEmbeddingModel).toHaveBeenCalledWith("bge-m3");

    // 下载中支持取消
    const cancelBtn = await screen.findByRole("button", { name: "取消下载" });
    await user.click(cancelBtn);
    expect(cancelEmbeddingModelDownload).toHaveBeenCalledTimes(1);
    resolveDownload(structuredClone(TEST_EMBEDDING_PAGE.models));
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "取消下载" }),
      ).not.toBeInTheDocument(),
    );

    // 语音模型下载
    await user.click(screen.getByRole("button", { name: "下载并启用" }));
    expect(downloadWhisperModel).toHaveBeenCalledWith("tiny");
    expect(await screen.findByText("已安装：ggml-tiny.bin")).toBeInTheDocument();

    unmount();

    // Mock 预览模式下禁用下载并显示说明
    const mockBridge = createBridgeStub();
    render(
      <OnboardingGuide open={true} bridge={mockBridge} onClose={vi.fn()} />,
    );
    await user.click(screen.getByRole("button", { name: "下一页" }));
    await user.click(screen.getByRole("button", { name: "下一页" }));
    const mockDownloads = await screen.findAllByRole("button", {
      name: "下载模型",
    });
    expect(mockDownloads[0]).toBeDisabled();
    expect(screen.getByRole("button", { name: "下载并启用" })).toBeDisabled();
    expect(screen.getByRole("note")).toHaveTextContent(
      "浏览器预览模式不支持下载真实模型文件",
    );
  });

  it("第 5 页动态展示全局快捷键、停用状态与冲突提示，失败时回退默认快捷键", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      getQuickSearchSettings: vi
        .fn<DesktopBridge["getQuickSearchSettings"]>()
        .mockResolvedValue({
          enabled: false,
          shortcut: "Ctrl+Shift+Space",
          hideOnBlur: true,
          registered: false,
          conflictMessage: "快捷键 Ctrl+Shift+Space 已被其他程序占用。",
          defaultShortcut: "Alt+Space",
        }),
    });

    const { rerender } = render(
      <OnboardingGuide open={true} bridge={bridge} onClose={vi.fn()} />,
    );

    for (let i = 0; i < 4; i += 1) {
      await user.click(screen.getByRole("button", { name: "下一页" }));
    }
    expect(screen.getByText("5 / 5")).toBeInTheDocument();
    expect(await screen.findByText("当前已关闭")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "快捷键 Ctrl+Shift+Space 已被其他程序占用。",
    );
    expect(screen.getByText(/按下 Ctrl\+Shift\+Space/)).toBeInTheDocument();

    const failingBridge = createBridgeStub({
      getQuickSearchSettings: vi
        .fn<DesktopBridge["getQuickSearchSettings"]>()
        .mockRejectedValue(new Error("读取失败")),
    });
    rerender(
      <OnboardingGuide open={false} bridge={failingBridge} onClose={vi.fn()} />,
    );
    rerender(
      <OnboardingGuide open={true} bridge={failingBridge} onClose={vi.fn()} />,
    );

    for (let i = 0; i < 4; i += 1) {
      await user.click(screen.getByRole("button", { name: "下一页" }));
    }
    await waitFor(() =>
      expect(screen.getByText(/按下 Alt\+Space/)).toBeInTheDocument(),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("支持 Escape（保护合成态）关闭并回焦来源元素", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    const onClose = vi.fn();

    const { rerender } = render(
      <>
        <button type="button">触发按钮</button>
        <OnboardingGuide open={false} bridge={bridge} onClose={onClose} />
      </>,
    );

    const opener = screen.getByRole("button", { name: "触发按钮" });
    opener.focus();
    expect(opener).toHaveFocus();

    rerender(
      <>
        <button type="button">触发按钮</button>
        <OnboardingGuide open={true} bridge={bridge} onClose={onClose} />
      </>,
    );
    expect(
      screen.getByRole("dialog", { name: "信息流使用说明" }),
    ).toHaveFocus();

    // 输入法合成态下的 Escape 不关闭
    fireEvent.keyDown(window, { key: "Escape", isComposing: true });
    expect(onClose).not.toHaveBeenCalled();

    await user.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(
      <>
        <button type="button">触发按钮</button>
        <OnboardingGuide open={false} bridge={bridge} onClose={onClose} />
      </>,
    );
    expect(opener).toHaveFocus();
  });

  it("仅在第一页右上角展示轻量语言切换器，切换后实时更新界面语言", async () => {
    const user = userEvent.setup();
    const updateLocaleSettings = vi.fn().mockResolvedValue({
      preference: "en" as const,
      resolved: "en" as const,
      systemLocale: "zh-CN" as const,
      aiOutputLanguage: "follow_content" as const,
    });
    const bridge = createBridgeStub({ updateLocaleSettings });

    render(<OnboardingGuide open={true} bridge={bridge} onClose={vi.fn()} />);

    const select = screen.getByLabelText("选择界面语言");
    expect(select).toHaveValue("system");
    expect(window.localStorage.getItem("inflow.locale")).toBeNull();

    await user.selectOptions(select, "en");

    expect(updateLocaleSettings).toHaveBeenCalledWith({ preference: "en" });
    await waitFor(() =>
      expect(
        screen.getByRole("heading", { name: "Welcome to inflow" }),
      ).toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: "Next" })).toBeInTheDocument();
    expect(screen.getByLabelText("Select interface language")).toHaveValue("en");
    expect(window.localStorage.getItem("inflow.locale")).toBe("en");

    await user.click(screen.getByRole("button", { name: "Next" }));
    expect(
      screen.queryByTestId("onboarding-locale-select"),
    ).not.toBeInTheDocument();
  });
});
