import { beforeEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "./DesktopBridge";
import { TauriDesktopBridge } from "./TauriDesktopBridge";
import type { LibraryItem } from "./types";

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

// 夹具直接对齐 generated 的 LibraryItem：生成类型改形状时这里先报类型错误。
const item = {
  id: "item-1",
  title: "真实核心条目",
  primaryType: "note" as const,
  content: "来自本地核心的正文",
  tags: [],
  source: { kind: "text" as const, label: "手动输入", location: "inline:item-1" },
  securityLevel: "normal" as const,
  saveMode: "inline" as const,
  createdAt: "2026-11-26T12:00:00.000000+00:00",
  updatedAt: "2026-11-26T12:00:00.000000+00:00",
  revision: 1,
} satisfies LibraryItem;

describe("TauriDesktopBridge", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("声明内嵌 Rust 核心与持久化模式，并说明本轮能力边界", () => {
    const bridge = new TauriDesktopBridge();

    expect(bridge.info.runtime).toBe("tauri");
    expect(bridge.info.storage).toBe("local-core");
    expect(bridge.info.persistence).toBe(true);
    expect(bridge.info.description).toContain("嵌入式");
    expect(bridge.info.description).toContain("Rust");
    expect(bridge.info.description).toContain("文本收入");
    expect(bridge.info.description).toContain("unsupported_operation");
    expect(bridge.info.description).not.toContain("命名管道");
    expect(bridge.info.description).not.toContain("Python");
  });

  it("captureText 通过 Tauri 命令转发输入并返回核心 DTO", async () => {
    invokeMock.mockResolvedValueOnce({ item, jobId: null });
    const bridge = new TauriDesktopBridge();
    const input = { text: "要保存的正文", title: "标题" };

    const result = await bridge.captureText(input);

    expect(invokeMock).toHaveBeenCalledWith("capture_text", { input });
    expect(result.item.id).toBe("item-1");
    expect(result.jobId).toBeNull();
  });

  it("captureFile 通过 Tauri 命令传递用户选中的绝对路径", async () => {
    invokeMock.mockResolvedValueOnce({ item, jobId: "job-1" });
    const bridge = new TauriDesktopBridge();

    const result = await bridge.captureFile("C:\\docs\\report.pdf");

    expect(invokeMock).toHaveBeenCalledWith("capture_file", {
      path: "C:\\docs\\report.pdf",
    });
    expect(result.item.id).toBe("item-1");
    expect(result.jobId).toBe("job-1");
  });

  it("空查询走 list 形状的调用，非空查询带上查询和数量", async () => {
    invokeMock.mockResolvedValue({ items: [], total: 0, query: "" });
    const bridge = new TauriDesktopBridge();

    await bridge.searchItems();
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "",
      limit: null,
    });

    await bridge.searchItems({ query: "项目", limit: 20 });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "项目",
      limit: 20,
    });
  });

  it("getItem 与 openMainWindow 调用固定命令", async () => {
    invokeMock.mockResolvedValueOnce(item);
    invokeMock.mockResolvedValueOnce(undefined);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getItem("item-1")).resolves.toEqual(item);
    await bridge.openMainWindow();

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_item", { id: "item-1" });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "open_main_window", {});
  });

  it("Agent 与模型设置按固定 camelCase 契约转发，秘密只出现在写入补丁", async () => {
    const agentResult = {
      sessionId: "session-1",
      mode: "auto",
      status: "llm_unavailable",
      answer: null,
      steps: 0,
      citations: [],
    };
    const provider = {
      id: "opencode_go",
      label: "OpenCode Go",
      kind: "opencode_go" as const,
      model: "deepseek-v4.1-flash",
      enabledModels: ["deepseek-v4.1-flash", "kimi-k3"],
      baseUrl: "https://opencode.ai/inference/go/openai/v1",
      apiKeyEnv: "OPENCODE_API_KEY",
    };
    const modelSettings = {
      activeProvider: "opencode_go",
      available: true,
      providers: [
        {
          ...provider,
          apiKeyConfigured: true,
          apiKeySource: "store",
          available: true,
        },
      ],
    };
    invokeMock.mockResolvedValueOnce(agentResult);
    invokeMock.mockResolvedValueOnce(modelSettings);
    invokeMock.mockResolvedValueOnce(modelSettings);
    invokeMock.mockResolvedValueOnce(modelSettings);
    const bridge = new TauriDesktopBridge();

    await expect(
      bridge.agentAsk({ question: "总结周报", sessionId: "session-1" }),
    ).resolves.toEqual(agentResult);
    await expect(bridge.getModelSettings()).resolves.toEqual(modelSettings);
    await expect(
      bridge.saveModelProviders([provider], "opencode_go"),
    ).resolves.toEqual(modelSettings);
    await bridge.updateModelProviderKey("opencode_go", {
      apiKey: "write-only-secret",
    });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "agent_ask", {
      input: { question: "总结周报", sessionId: "session-1" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_model_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(3, "save_model_providers", {
      settings: { providers: [provider], activeProvider: "opencode_go" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(
      4,
      "update_model_provider_key",
      { settings: { providerId: "opencode_go", apiKey: "write-only-secret" } },
    );
    expect(modelSettings).not.toHaveProperty("apiKey");
  });

  it("listModels 通过 list_models 转发草稿配置并返回安全模型列表", async () => {
    const result = {
      provider: "openai_compatible",
      models: ["gpt-4o", "gpt-4.1-mini"],
    };
    invokeMock.mockResolvedValueOnce(result);
    const bridge = new TauriDesktopBridge();
    const input = {
      provider: "openai_compatible" as const,
      baseUrl: "https://api.example.test/v1",
      apiKeyEnv: "EXAMPLE_KEY",
      apiKey: "draft-only-secret",
    };

    await expect(bridge.listModels(input)).resolves.toEqual(result);
    expect(invokeMock).toHaveBeenCalledWith("list_models", { input });
  });

  it("testModel 通过 test_model 转发草稿配置并返回安全结果", async () => {
    const result = {
      provider: "opencode_go",
      model: "deepseek-v4.1-flash",
      reply: "pong",
    };
    invokeMock.mockResolvedValueOnce(result);
    const bridge = new TauriDesktopBridge();
    const input = {
      provider: "opencode_go" as const,
      model: "deepseek-v4.1-flash",
      baseUrl: "https://opencode.ai/inference/go/openai/v1",
      apiKeyEnv: "OPENCODE_API_KEY",
      apiKey: "probe-only-secret",
    };

    await expect(bridge.testModel(input)).resolves.toEqual(result);
    expect(invokeMock).toHaveBeenCalledWith("test_model", { input });
  });

  it("数据目录读写命令使用约定参数", async () => {
    const storage = {
      dataDir: "C:\\OldActive",
      defaultDataDir: "C:\\Users\\me\\.infoworld",
      configuredDataDir: "D:\\Pending",
      source: "settings",
      canUpdate: true,
      restartRequired: true,
    };
    invokeMock.mockResolvedValue(storage);
    const bridge = new TauriDesktopBridge();

    await bridge.getStorageSettings();
    await bridge.updateStorageSettings("D:\\Pending");

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_storage_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_storage_settings", {
      dataDir: "D:\\Pending",
    });
  });

  it("把核心 IwError 的稳定错误码原样透传，不伪装保存成功", async () => {
    invokeMock.mockRejectedValueOnce({
      code: "unauthorized",
      message: "本地核心拒绝了本次请求（令牌无效或核心已重启）。",
    });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.captureText({ text: "内容" })).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "unauthorized",
      message: "本地核心拒绝了本次请求（令牌无效或核心已重启）。",
    });
  });

  it("稳定领域码原样透传：未移植能力保持 unsupported_operation，不被折成 core_error", async () => {
    const bridge = new TauriDesktopBridge();

    invokeMock.mockRejectedValueOnce({
      code: "unsupported_operation",
      message: "  文件收入尚未移植到嵌入式核心。  ",
    });
    await expect(
      bridge.captureFile("C:\\docs\\report.pdf"),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "unsupported_operation",
      message: "文件收入尚未移植到嵌入式核心。",
    });

    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "内容不能为空。",
    });
    await expect(bridge.captureText({ text: "" })).rejects.toMatchObject({
      code: "validation_error",
      message: "内容不能为空。",
    });

    invokeMock.mockRejectedValueOnce({
      code: "secret_not_supported",
      message: "秘密内容需要独立保险库。",
    });
    await expect(
      bridge.captureText({ text: "秘密内容", securityLevel: "secret" }),
    ).rejects.toMatchObject({ code: "secret_not_supported" });

    // 未来核心新增的稳定码同样不能被改写成 core_error。
    invokeMock.mockRejectedValueOnce({
      code: "future_stable_code",
      message: "未来稳定码",
    });
    await expect(bridge.searchItems()).rejects.toMatchObject({
      code: "future_stable_code",
      message: "未来稳定码",
    });
  });

  it("空 code 回退 core_error，非结构化异常仍映射为 core_unavailable", async () => {
    const bridge = new TauriDesktopBridge();

    invokeMock.mockRejectedValueOnce({ code: "", message: " 核心未分类失败 " });
    await expect(bridge.searchItems()).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "core_error",
      message: "核心未分类失败",
    });

    invokeMock.mockRejectedValue("桌面 IPC 通道不可用");
    const failure = await bridge.searchItems().catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(DesktopBridgeError);
    expect(failure).toMatchObject({
      code: "core_unavailable",
      message: "桌面 IPC 通道不可用",
    });
  });
});
