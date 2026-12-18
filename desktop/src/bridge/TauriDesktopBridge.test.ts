import { beforeEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "./DesktopBridge";
import { TauriDesktopBridge } from "./TauriDesktopBridge";
import type {
  BackgroundJob,
  CaptureSecretInput,
  EntitySearchInput,
  EntitySearchResult,
  HybridSearchInput,
  HybridSearchResult,
  ItemRelationSummary,
  JobDetails,
  LibraryItem,
  PipelineSettings,
  PipelineSettingsView,
  UpdateItemInput,
  UpdateSecretInput,
} from "./types";
import {
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
} from "./types";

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
  cloudPolicy: "local_only",
  hasSecret: false,
  saveMode: "inline" as const,
  createdAt: "2026-11-26T12:00:00.000000+00:00",
  updatedAt: "2026-11-26T12:00:00.000000+00:00",
  revision: 1,
} satisfies LibraryItem;

describe("TauriDesktopBridge", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("声明内嵌 Rust 核心与持久化模式，并说明全部数据命令已直连核心", () => {
    const bridge = new TauriDesktopBridge();

    expect(bridge.info.runtime).toBe("tauri");
    expect(bridge.info.storage).toBe("local-core");
    expect(bridge.info.persistence).toBe(true);
    expect(bridge.info.description).toContain("嵌入式");
    expect(bridge.info.description).toContain("Rust");
    expect(bridge.info.description).toContain("数据命令");
    expect(bridge.info.description).toContain("Worker");
    expect(bridge.info.description).not.toContain("unsupported_operation");
    expect(bridge.info.description).not.toContain("只实现");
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

  it("searchItems 只在显式类别时多传 category，省略时保持旧参数形状", async () => {
    invokeMock.mockResolvedValue({ items: [], total: 0, query: "" });
    const bridge = new TauriDesktopBridge();

    await bridge.searchItems({ query: "周报", limit: 20 });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "周报",
      limit: 20,
    });
    // 旧形状里不能多出 category 键（核心把缺失与 null 都当作“不分类”）。
    const legacyArgs = invokeMock.mock.calls[0]?.[1] as Record<string, unknown>;
    expect(legacyArgs).not.toHaveProperty("category");

    await bridge.searchItems({ query: "", limit: 50, category: "架构设计" });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "",
      limit: 50,
      category: "架构设计",
    });

    await bridge.searchItems({ query: "周报", category: "架构设计" });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "周报",
      limit: null,
      category: "架构设计",
    });
  });

  it("searchItems 只在显式传入时多传 tags，省略时保持旧参数形状", async () => {
    invokeMock.mockResolvedValue({ items: [], total: 0, query: "" });
    const bridge = new TauriDesktopBridge();

    await bridge.searchItems({ query: "周报", tags: ["预算", "季度"] });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "周报",
      limit: null,
      tags: ["预算", "季度"],
    });

    // 空数组照原样转发：由核心的过滤器决定“空即不过滤”。
    await bridge.searchItems({ query: "", tags: [] });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "",
      limit: null,
      tags: [],
    });

    // 省略 tags 时旧形状里不能多出 tags 键。
    await bridge.searchItems({ query: "", limit: 5, category: "架构设计" });
    const args = invokeMock.mock.calls.at(-1)?.[1] as Record<string, unknown>;
    expect(args).not.toHaveProperty("tags");
    expect(args).toMatchObject({
      query: "",
      limit: 5,
      category: "架构设计",
    });
  });

  it("listCategories 与 listNarratives 按同名 command 转发，分页缺省传 null 并由核心校验", async () => {
    const categories = [
      { name: "信息管理", count: 2 },
      { name: "架构设计", count: 1 },
    ];
    const narratives = [
      {
        id: "narrative-1",
        title: "季度报告与预算",
        purposeKey: "quarterly_review",
        purpose: "用于季度复盘与预算讨论。",
        summary: "叙事正文",
        status: "active",
        origin: "pipeline",
        algorithmVersion: 1,
        revision: 2,
        itemIds: ["item-1", "item-2"],
        createdAt: "2026-11-29T10:00:00Z",
        updatedAt: "2026-11-29T10:01:00Z",
      },
    ];
    invokeMock
      .mockResolvedValueOnce(categories)
      .mockResolvedValueOnce(narratives)
      .mockResolvedValueOnce(narratives);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.listCategories()).resolves.toEqual(categories);
    expect(invokeMock).toHaveBeenNthCalledWith(1, "list_categories", {});

    // 缺省分页交给核心默认值：桥接只发 null，不在前端补 50/0。
    await expect(bridge.listNarratives()).resolves.toEqual(narratives);
    expect(invokeMock).toHaveBeenNthCalledWith(2, "list_narratives", {
      limit: null,
      offset: null,
    });

    await expect(
      bridge.listNarratives({ limit: 200, offset: 7 }),
    ).resolves.toEqual(narratives);
    expect(invokeMock).toHaveBeenNthCalledWith(3, "list_narratives", {
      limit: 200,
      offset: 7,
    });

    // 越界分页是核心的 validation_error，桥接不夹取、不返回空页冒充成功。
    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "limit must be between 1 and 200",
    });
    await expect(bridge.listNarratives({ limit: 0 })).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "limit must be between 1 and 200",
    });
    expect(invokeMock).toHaveBeenLastCalledWith("list_narratives", {
      limit: 0,
      offset: null,
    });

    invokeMock.mockRejectedValueOnce({
      code: "core_error",
      message: "分类快照读取失败",
    });
    await expect(bridge.listCategories()).rejects.toMatchObject({
      code: "core_error",
      message: "分类快照读取失败",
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

  it("全局快速搜索五条窗口命令转发精确参数与设置", async () => {
    const settings = {
      enabled: true,
      shortcut: "Alt+Space",
      hideOnBlur: true,
      registered: true,
      conflictMessage: null,
      defaultShortcut: "Alt+Space",
    };
    invokeMock
      .mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce(settings)
      .mockResolvedValueOnce({ ...settings, shortcut: "Ctrl+Alt+Space" });

    const bridge = new TauriDesktopBridge();
    await bridge.hideQuickSearch();
    await bridge.resizeQuickSearch(420);
    await bridge.handoffQuickSearchToMain({ query: "设计", itemId: "item-1" });
    await expect(bridge.getQuickSearchSettings()).resolves.toEqual(settings);
    await expect(
      bridge.updateQuickSearchSettings({ shortcut: "Ctrl+Alt+Space" }),
    ).resolves.toEqual({ ...settings, shortcut: "Ctrl+Alt+Space" });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "hide_quick_search", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "resize_quick_search", {
      height: 420,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(
      3,
      "handoff_quick_search_to_main",
      { input: { query: "设计", itemId: "item-1" } },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      4,
      "get_quick_search_settings",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      5,
      "update_quick_search_settings",
      { input: { shortcut: "Ctrl+Alt+Space" } },
    );
  });

  it("deleteItem 通过 delete_item 转发 { itemId }，并原样透传核心错误", async () => {
    invokeMock.mockResolvedValueOnce({ itemId: "item-1" });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.deleteItem("item-1")).resolves.toEqual({
      itemId: "item-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(1, "delete_item", {
      itemId: "item-1",
    });

    invokeMock.mockRejectedValueOnce({
      code: "item_not_found",
      message: "条目不存在或已被删除。",
    });
    await expect(bridge.deleteItem("missing")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "item_not_found",
      message: "条目不存在或已被删除。",
    });

    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "item_id must be a UUID",
    });
    await expect(bridge.deleteItem("not-an-id")).rejects.toMatchObject({
      code: "validation_error",
      message: "item_id must be a UUID",
    });
  });

  it("混合检索、实体检索与条目纠错按同名 command 转发 { input }，稳定错误码原样透传", async () => {
    const hybridInput = {
      query: "预算",
      limit: 10,
      mode: "fts",
      category: "信息管理",
      tags: ["预算"],
    } satisfies HybridSearchInput;
    const hybridResult = {
      query: "预算",
      mode: "fts",
      count: 1,
      degraded: true,
      degradedReason: "vector channel unavailable",
      hits: [
        {
          itemId: "item-1",
          documentId: "item-1",
          chunkId: "item-1#0",
          title: "真实核心条目",
          primaryType: "note",
          category: "信息管理",
          tags: ["预算"],
          snippet: "预算正文片段",
          score: 0.5,
          updatedAt: "2026-11-26T12:00:00.000000+00:00",
          sourceLocator: null,
          cloudPolicy: "local_only",
          securityLevel: "normal",
          hasSecret: false,
        },
      ],
    } satisfies HybridSearchResult;
    const entityInput = {
      query: "预算",
      kind: "tag",
      limit: 10,
    } satisfies EntitySearchInput;
    const entityResult = {
      query: "预算",
      kind: "tag",
      providerId: "builtin_onnx",
      model: "bge-small-zh-v1.5",
      dimensions: 512,
      total: 1,
      hits: [
        {
          kind: "tag",
          key: "预算",
          score: 0.9,
          title: null,
          summary: null,
          itemCount: 1,
        },
      ],
    } satisfies EntitySearchResult;
    const updateInput = {
      itemId: "item-1",
      expectedRevision: 1,
      title: "纠正后的标题",
      tags: ["预算", "季度"],
      cloudPolicy: "cloud_allowed",
    } satisfies UpdateItemInput;
    invokeMock
      .mockResolvedValueOnce(hybridResult)
      .mockResolvedValueOnce(entityResult)
      .mockResolvedValueOnce(item);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.searchHybrid(hybridInput)).resolves.toEqual(hybridResult);
    await expect(bridge.semanticEntitySearch(entityInput)).resolves.toEqual(
      entityResult,
    );
    await expect(bridge.updateItem(updateInput)).resolves.toEqual(item);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "search_hybrid", {
      input: hybridInput,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "semantic_entity_search", {
      input: entityInput,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "update_item", {
      input: updateInput,
    });
    // 请求原样转发：桥接层不补 limit/mode 缺省、不裁剪 tags、不改名补丁字段。
    expect(invokeMock.mock.calls[0]?.[1]).toEqual({ input: hybridInput });
    expect(invokeMock.mock.calls[2]?.[1]).toEqual({ input: updateInput });

    // 核心的校验/并发/缺条目错误都保留稳定码，桥接不夹取也不重试写入。
    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "limit must be between 1 and 100",
    });
    await expect(
      bridge.searchHybrid({ query: "预算", limit: 0 }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "limit must be between 1 and 100",
    });

    invokeMock.mockRejectedValueOnce({
      code: "embedding_unavailable",
      message: "嵌入提供商不可用。",
    });
    await expect(
      bridge.semanticEntitySearch({ query: "预算", kind: "tag" }),
    ).rejects.toMatchObject({
      code: "embedding_unavailable",
      message: "嵌入提供商不可用。",
    });

    invokeMock.mockRejectedValueOnce({
      code: "revision_conflict",
      message: "条目已被其他修改更新。",
    });
    await expect(
      bridge.updateItem({ itemId: "item-1", expectedRevision: 1, title: "旧读" }),
    ).rejects.toMatchObject({
      code: "revision_conflict",
      message: "条目已被其他修改更新。",
    });

    invokeMock.mockRejectedValueOnce({
      code: "item_not_found",
      message: "条目不存在或已被删除。",
    });
    await expect(
      bridge.updateItem({ itemId: "missing", expectedRevision: 1, title: "x" }),
    ).rejects.toMatchObject({ code: "item_not_found" });
  });

  it("密码命令按同名 command 转发 { input } / { itemId }，明文只在返回值里", async () => {
    const captureInput = {
      description: "公司邮箱密码：用于登录邮件系统。",
      secret: "Zx9Qv2Lm7T0p",
      title: "邮箱密码",
    } satisfies CaptureSecretInput;
    const updateInput = {
      itemId: "item-1",
      expectedRevision: 1,
      secret: "Qw8Er7Ty6Ui5",
    } satisfies UpdateSecretInput;
    const secretItem = { ...item, hasSecret: true };
    invokeMock
      .mockResolvedValueOnce({ item: secretItem, jobId: "job-embed" })
      .mockResolvedValueOnce(secretItem)
      .mockResolvedValueOnce({ secret: "Qw8Er7Ty6Ui5" });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.captureSecret(captureInput)).resolves.toEqual({
      item: secretItem,
      jobId: "job-embed",
    });
    await expect(bridge.updateSecret(updateInput)).resolves.toEqual(secretItem);
    await expect(bridge.revealSecret("item-1")).resolves.toEqual({
      secret: "Qw8Er7Ty6Ui5",
    });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "capture_secret", {
      input: captureInput,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_secret", {
      input: updateInput,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "reveal_secret", {
      itemId: "item-1",
    });
    // 请求原样转发：桥接层不补缺省 private/local_only，也不裁剪字段。
    expect(invokeMock.mock.calls[0]?.[1]).toEqual({ input: captureInput });
    expect(invokeMock.mock.calls[1]?.[1]).toEqual({ input: updateInput });

    // 核心的校验/并发/缺条目/保险箱错误都保留稳定码，桥接不重试也不改写。
    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "provide a description or a secret to update",
    });
    await expect(
      bridge.updateSecret({ itemId: "item-1", expectedRevision: 1 }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "provide a description or a secret to update",
    });

    invokeMock.mockRejectedValueOnce({
      code: "revision_conflict",
      message: "条目已被其他修改更新。",
    });
    await expect(
      bridge.updateSecret({ itemId: "item-1", expectedRevision: 1, secret: "x" }),
    ).rejects.toMatchObject({ code: "revision_conflict" });

    invokeMock.mockRejectedValueOnce({
      code: "item_not_found",
      message: "条目不存在或已被删除。",
    });
    await expect(bridge.revealSecret("missing")).rejects.toMatchObject({
      code: "item_not_found",
    });

    // `secret_store_error` 的稳定原因随错误一起透传，界面据此给可读文案。
    invokeMock.mockRejectedValueOnce({
      code: "secret_store_error",
      message: "这个条目没有保存密码。",
      details: { reason: "no_secret" },
    });
    await expect(bridge.revealSecret("item-1")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "secret_store_error",
      details: { reason: "no_secret" },
    });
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
      reasoningEffort: "high",
      visionEnabled: true,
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
      bridge.saveModelProviders({
        providers: [provider],
        activeProvider: "opencode_go",
      }),
    ).resolves.toEqual(modelSettings);
    await bridge.updateModelProviderKey({
      providerId: "opencode_go",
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
      reasoningEffort: "high",
      apiKey: "probe-only-secret",
    };

    await expect(bridge.testModel(input)).resolves.toEqual(result);
    expect(invokeMock).toHaveBeenCalledWith("test_model", { input });
    // 思考强度档位属于草稿配置，必须原样转发给核心。
    expect(invokeMock.mock.calls[0]?.[1]).toMatchObject({
      input: { reasoningEffort: "high" },
    });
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

  it("whisper 模型命令只转发档案 id 与用户路径，状态不含本机路径", async () => {
    const status = {
      engine: "whisper-cli",
      mode: "auto",
      configured: true,
      available: false,
      detail: "ggml model file is missing",
      model: {
        name: "ggml-small.bin",
        sizeBytes: 487_601_967,
        origin: "managed" as const,
      },
      profiles: [],
    };
    invokeMock.mockResolvedValue(status);
    const bridge = new TauriDesktopBridge();

    await bridge.getWhisperModelStatus();
    await bridge.downloadWhisperModel("small");
    await bridge.cancelWhisperModelDownload();
    await bridge.whisperModelDownloadProgress();
    await bridge.importWhisperModel("D:\\models\\ggml-small.bin");
    await bridge.setWhisperModelPath("D:\\ai\\ggml-medium.bin");

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_whisper_model_status", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "download_whisper_model", {
      profileId: "small",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(
      3,
      "cancel_whisper_model_download",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      4,
      "whisper_model_download_progress",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(5, "import_whisper_model", {
      path: "D:\\models\\ggml-small.bin",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(6, "set_whisper_model_path", {
      path: "D:\\ai\\ggml-medium.bin",
    });
    expect(status).not.toHaveProperty("path");
  });

  it("向量检索命令按同名 command 与 camelCase 参数转发", async () => {
    invokeMock.mockResolvedValue({});
    const bridge = new TauriDesktopBridge();
    const input = {
      provider: "builtin_onnx",
      model: "bge-small-zh-v1.5",
      dimensions: 512,
    };

    await bridge.getEmbeddingPage();
    await bridge.saveEmbeddingSettings(input);
    await bridge.downloadEmbeddingModel("bge-m3");
    await bridge.cancelEmbeddingModelDownload();
    await bridge.embeddingModelDownloadProgress();
    await bridge.deleteEmbeddingModel("all-MiniLM-L6-v2");
    await bridge.verifyEmbeddingModel("bge-small-zh-v1.5");
    await bridge.getVectorStatus();
    await bridge.rebuildVectorIndex();
    await bridge.getVectorRebuildProgress();

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_embedding_page", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "save_embedding_settings", {
      input,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "download_embedding_model", {
      modelId: "bge-m3",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(
      4,
      "cancel_embedding_model_download",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      5,
      "embedding_model_download_progress",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(6, "delete_embedding_model", {
      modelId: "all-MiniLM-L6-v2",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(7, "verify_embedding_model", {
      modelId: "bge-small-zh-v1.5",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(8, "get_vector_status", {});
    expect(invokeMock).toHaveBeenNthCalledWith(
      9,
      "rebuild_vector_index",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      10,
      "get_vector_rebuild_progress",
      {},
    );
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

  it("Agent 流式/历史命令按同名 command 与 camelCase 参数转发", async () => {
    const started = { runId: "run-1", sessionId: "session-1" };
    const page = {
      runId: "run-1",
      cursor: 2,
      events: [{ type: "text", text: "增量文本" }],
      done: false,
      result: null,
    };
    const cancelled = { cancelled: true };
    const sessions = { sessions: [], total: 0 };
    const detail = {
      sessionId: "session-1",
      title: "会话",
      createdAt: "2026-11-29T10:00:00Z",
      updatedAt: "2026-11-29T10:01:00Z",
      messages: [],
    };
    invokeMock
      .mockResolvedValueOnce(started)
      .mockResolvedValueOnce(page)
      .mockResolvedValueOnce(cancelled)
      .mockResolvedValueOnce(sessions)
      .mockResolvedValueOnce(detail);
    const bridge = new TauriDesktopBridge();

    await expect(
      bridge.agentStart({ question: "增量问题", sessionId: "session-1" }),
    ).resolves.toEqual(started);
    await expect(bridge.agentEvents("run-1", 0)).resolves.toEqual(page);
    await expect(bridge.agentCancel("run-1")).resolves.toEqual(cancelled);
    await expect(
      bridge.listAgentSessions({ limit: 30, offset: 0 }),
    ).resolves.toEqual(sessions);
    await expect(bridge.getAgentSession("session-1")).resolves.toEqual(detail);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "agent_start", {
      input: { question: "增量问题", sessionId: "session-1" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "agent_events", {
      runId: "run-1",
      cursor: 0,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "agent_cancel", {
      runId: "run-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(4, "list_agent_sessions", {
      limit: 30,
      offset: 0,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(5, "get_agent_session", {
      sessionId: "session-1",
    });
  });

  it("任务中心与解析设置命令按同名 command 转发，设置保存只发一次完整草稿", async () => {
    const job = {
      id: "job-1",
      itemId: "item-1",
      itemTitle: "条目",
      type: "parse_document",
      status: "running" as const,
      progress: 10,
      attempts: 1,
      maxAttempts: 3,
      errorCode: null,
      errorMessage: null,
      createdAt: "2026-11-29T10:00:00Z",
      updatedAt: "2026-11-29T10:00:01Z",
      startedAt: "2026-11-29T10:00:01Z",
      finishedAt: null,
      nextAttemptAt: null,
    };
    const counts = {
      queued: 0,
      running: 1,
      retry_wait: 0,
      succeeded: 0,
      failed: 0,
      cancelled: 0,
    };
    const parsing = { ...DEFAULT_PARSING_SETTINGS, asrEngine: "off" };
    invokeMock
      .mockResolvedValueOnce([job])
      .mockResolvedValueOnce(counts)
      .mockResolvedValueOnce(job)
      .mockResolvedValueOnce(job)
      .mockResolvedValueOnce(parsing)
      .mockResolvedValueOnce(parsing)
      .mockResolvedValueOnce(DEFAULT_PARSING_STATUS);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.listJobs({ status: "running", limit: 100 })).resolves.toEqual(
      [job],
    );
    await expect(bridge.jobCounts()).resolves.toEqual(counts);
    await expect(bridge.retryJob("job-1")).resolves.toEqual(job);
    await expect(bridge.cancelJob("job-1")).resolves.toEqual(job);
    await expect(bridge.getParsingSettings()).resolves.toEqual(parsing);
    // 保存完整九字段草稿只发一次命令，不先读取旧值在桥接层合并。
    await expect(bridge.updateParsingSettings(parsing)).resolves.toEqual(parsing);
    await expect(bridge.parsingStatus()).resolves.toEqual(
      DEFAULT_PARSING_STATUS,
    );

    expect(invokeMock).toHaveBeenNthCalledWith(1, "list_jobs", {
      status: "running",
      limit: 100,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "job_counts", {});
    expect(invokeMock).toHaveBeenNthCalledWith(3, "retry_job", {
      jobId: "job-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(4, "cancel_job", {
      jobId: "job-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(5, "get_parsing_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(6, "update_parsing_settings", {
      settings: parsing,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(7, "parsing_status", {});
  });

  it("deleteJob 与 clearJobs 按同名命令转发并原样透传核心错误", async () => {
    invokeMock
      .mockResolvedValueOnce({ jobId: "job-1" })
      .mockResolvedValueOnce({ clearedCount: 3 })
      .mockRejectedValueOnce({ code: "job_not_found", message: "任务不存在" })
      .mockRejectedValueOnce({
        code: "validation_error",
        message: "无效的任务编号",
        details: { field: "job_id" },
      });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.deleteJob("job-1")).resolves.toEqual({ jobId: "job-1" });
    await expect(bridge.clearJobs()).resolves.toEqual({ clearedCount: 3 });
    await expect(bridge.deleteJob("missing")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "job_not_found",
    });
    await expect(bridge.deleteJob("bad-id")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      details: { field: "job_id" },
    });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "delete_job", {
      jobId: "job-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "clear_jobs", {});
  });

  it("流水线设置与任务详情命令按同名 command 和 camelCase 参数转发，稳定错误码原样透传", async () => {
    const settings = {
      version: 1,
      enabled: true,
      stages: [
        {
          id: "semantic_classification",
          enabled: true,
          options: { max_tags: 8, allow_cloud: false },
        },
      ],
    } satisfies PipelineSettings;
    const view = {
      settings,
      definitions: [
        {
          id: "semantic_classification",
          name: "Agent 语义分类",
          description: "阅读当前信息，产出一个分类和一组关键词标签。",
          ordinal: 10,
          options: [
            {
              key: "max_tags",
              label: "标签数量上限",
              description: "单次 Agent 分类最多保留的标签数。",
              kind: "integer" as const,
              default: 8,
              min: 0,
              max: 12,
            },
          ],
        },
      ],
    } satisfies PipelineSettingsView;
    const job = {
      id: "job-1",
      itemId: "item-1",
      itemTitle: "条目",
      type: "process_pipeline",
      status: "succeeded" as const,
      progress: 100,
      attempts: 1,
      maxAttempts: 3,
      errorCode: null,
      errorMessage: null,
      createdAt: "2026-11-29T10:00:00Z",
      updatedAt: "2026-11-29T10:00:05Z",
      startedAt: "2026-11-29T10:00:01Z",
      finishedAt: "2026-11-29T10:00:05Z",
      nextAttemptAt: null,
    } satisfies BackgroundJob;
    const details = { job, pipeline: null } satisfies JobDetails;
    invokeMock
      .mockResolvedValueOnce(view)
      .mockResolvedValueOnce(view)
      .mockResolvedValueOnce(details);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getPipelineSettings()).resolves.toEqual(view);
    await expect(bridge.updatePipelineSettings(settings)).resolves.toEqual(view);
    await expect(bridge.getJobDetails("job-1")).resolves.toEqual(details);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_pipeline_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_pipeline_settings", {
      settings,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "get_job_details", {
      jobId: "job-1",
    });
    // 完整草稿原样发送：桥接不先读旧值再合并。
    const updateArgs = invokeMock.mock.calls[1]?.[1] as
      | { settings: PipelineSettings }
      | undefined;
    expect(updateArgs?.settings).toBe(settings);

    // 核心校验失败与未知任务都保留稳定码，桥接不补默认设置、不伪造详情。
    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "pipeline settings version must be 1",
    });
    await expect(
      bridge.updatePipelineSettings({ ...settings, version: 2 }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "pipeline settings version must be 1",
    });

    invokeMock.mockRejectedValueOnce({
      code: "job_not_found",
      message: "任务不存在。",
    });
    await expect(bridge.getJobDetails("missing")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "job_not_found",
      message: "任务不存在。",
    });
  });

  it("relationsForItem 通过 relations_for_item 转发 { itemId }，稳定错误码原样透传", async () => {
    const relations = [
      {
        relationId: "relation-1",
        otherItemId: "item-2",
        otherTitle: "相关条目",
        kind: "related_to",
        score: 0.4,
        sharedCategory: "项目",
        sharedTags: ["预算"],
        semanticSimilarity: null,
      },
    ] satisfies ItemRelationSummary[];
    invokeMock.mockResolvedValueOnce(relations);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.relationsForItem("item-1")).resolves.toEqual(relations);
    expect(invokeMock).toHaveBeenNthCalledWith(1, "relations_for_item", {
      itemId: "item-1",
    });

    // malformed id 与未知条目的行为都由核心决定，桥接层不伪造。
    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "item_id must be a UUID",
    });
    await expect(bridge.relationsForItem("not-an-id")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "item_id must be a UUID",
    });

    invokeMock.mockResolvedValueOnce([]);
    await expect(bridge.relationsForItem("item-3")).resolves.toEqual([]);
  });

  it("叙事与流水线模型命令按同名 command 和 camelCase 参数转发，稳定错误码原样透传", async () => {
    const narratives = [
      {
        id: "narrative-1",
        title: "季度报告与预算",
        purposeKey: "quarterly_review",
        purpose: "用于季度复盘与预算讨论。",
        summary: "叙事正文",
        status: "active",
        origin: "pipeline",
        algorithmVersion: 1,
        revision: 2,
        itemIds: ["item-1", "item-2"],
        createdAt: "2026-11-29T10:00:00Z",
        updatedAt: "2026-11-29T10:01:00Z",
      },
    ];
    const model = {
      options: [
        {
          providerId: "opencode_go",
          providerLabel: "OpenCode Go",
          model: "deepseek-v4.1-flash",
        },
      ],
      selected: {
        providerId: "opencode_go",
        providerLabel: "OpenCode Go",
        model: "deepseek-v4.1-flash",
      },
    };
    invokeMock
      .mockResolvedValueOnce(narratives)
      .mockResolvedValueOnce(model)
      .mockResolvedValueOnce(model);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.narrativesForItem("item-1")).resolves.toEqual(
      narratives,
    );
    await expect(bridge.getPipelineModel()).resolves.toEqual(model);
    await expect(
      bridge.updatePipelineModel({
        providerId: "opencode_go",
        model: "deepseek-v4.1-flash",
      }),
    ).resolves.toEqual(model);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "narratives_for_item", {
      itemId: "item-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "get_pipeline_model", {});
    expect(invokeMock).toHaveBeenNthCalledWith(3, "update_pipeline_model", {
      input: { providerId: "opencode_go", model: "deepseek-v4.1-flash" },
    });

    // malformed item id 与非法模型选择都保留核心的 validation_error。
    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "item_id must be a UUID",
    });
    await expect(bridge.narrativesForItem("not-an-id")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "item_id must be a UUID",
    });

    invokeMock.mockRejectedValueOnce({
      code: "validation_error",
      message: "pipeline model provider is not available",
    });
    await expect(
      bridge.updatePipelineModel({ providerId: "missing", model: "m" }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      message: "pipeline model provider is not available",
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

  it("记忆命令按同名 command 与 camelCase 参数转发，令牌只在一次性返回值里", async () => {
    const settings = {
      demandCollectionEnabled: true,
      storeQueryText: false,
      sessionPreferenceCandidates: false,
      settingsRevision: 2,
      defaults: false,
    };
    const entry = {
      entryId: "entry-1",
      kind: "preference",
      status: "active",
      origin: "user",
      isDerived: false,
      pinned: false,
      userConfirmed: true,
      intent: null,
      evidenceState: "supported",
      revision: 2,
      updatedAt: "2026-01-02T03:04:05.000000+00:00",
      ref: "iwmem1.abc",
    };
    const page = { entries: [entry], count: 1, limit: 20, cursor: null };
    const detail = {
      entry,
      content: "记忆正文",
      current: true,
      nextOffset: 2_000,
    };
    const tail = { entry, content: "剩余正文", current: true, nextOffset: null };
    invokeMock.mockResolvedValueOnce(settings);
    invokeMock.mockResolvedValueOnce(settings);
    invokeMock.mockResolvedValueOnce({
      token: "one-time-token",
      operation: "memory_clear_behavior_history",
    });
    invokeMock.mockResolvedValueOnce({
      clearedEvents: 1,
      clearedDerivedDemands: 0,
      keptEntries: 2,
      occurredAt: "2026-01-02T03:04:05.000000+00:00",
    });
    invokeMock.mockResolvedValueOnce(page);
    invokeMock.mockResolvedValueOnce(detail);
    invokeMock.mockResolvedValueOnce(tail);
    invokeMock.mockResolvedValueOnce(entry);
    invokeMock.mockResolvedValueOnce(page);
    invokeMock.mockRejectedValueOnce({
      code: "memory_confirmation_required",
      message: "一次性确认令牌无效或已使用",
    });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getMemorySettings()).resolves.toEqual(settings);
    await expect(
      bridge.updateMemorySettings({ storeQueryText: true }),
    ).resolves.toEqual(settings);
    await expect(
      bridge.memoryRequestConfirmation({
        operation: "memory_clear_behavior_history",
      }),
    ).resolves.toEqual({
      token: "one-time-token",
      operation: "memory_clear_behavior_history",
    });
    await expect(
      bridge.memoryClearBehaviorHistory({
        confirmationToken: "one-time-token",
      }),
    ).resolves.toMatchObject({ clearedEvents: 1, keptEntries: 2 });
    await expect(
      bridge.memoryFind({ limit: 10, cursor: "cursor-1" }),
    ).resolves.toEqual(page);
    await expect(bridge.memoryRead("iwmem1.abc")).resolves.toEqual(detail);
    await expect(bridge.memoryRead("iwmem1.abc", 2_000)).resolves.toEqual(tail);
    await expect(
      bridge.memoryFeedback({
        entryId: "entry-1",
        action: "confirm",
        expectedRevision: 1,
      }),
    ).resolves.toEqual(entry);
    // 缺省分页用 null 让核心套用它自己的 20 / 1–100 校验。
    await bridge.memoryFind();
    await expect(
      bridge.memoryClearBehaviorHistory({ confirmationToken: "consumed" }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "memory_confirmation_required",
    });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_memory_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_memory_settings", {
      input: { storeQueryText: true },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(
      3,
      "memory_request_confirmation",
      { input: { operation: "memory_clear_behavior_history" } },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      4,
      "memory_clear_behavior_history",
      { input: { confirmationToken: "one-time-token" } },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(5, "memory_find", {
      limit: 10,
      cursor: "cursor-1",
    });
    // 缺省 offset 时不传该字段；显式 offset 原样转发翻页。
    expect(invokeMock).toHaveBeenNthCalledWith(6, "memory_read", {
      reference: "iwmem1.abc",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(7, "memory_read", {
      reference: "iwmem1.abc",
      offset: 2_000,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(8, "memory_feedback", {
      input: { entryId: "entry-1", action: "confirm", expectedRevision: 1 },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(9, "memory_find", {
      limit: null,
      cursor: null,
    });
  });

  it("agentAsk / agentStart 透传可选 confirmedTools，缺省时不新增字段", async () => {
    const agentResult = {
      sessionId: "session-1",
      mode: "auto",
      status: "answered",
      answer: "回答",
      steps: 1,
      citations: [],
    };
    const receipt = { runId: "run-1", sessionId: "session-1" };
    invokeMock.mockResolvedValueOnce(agentResult);
    invokeMock.mockResolvedValueOnce(agentResult);
    invokeMock.mockResolvedValueOnce(receipt);
    invokeMock.mockResolvedValueOnce(receipt);
    const bridge = new TauriDesktopBridge();

    await bridge.agentAsk({
      question: "总结周报",
      confirmedTools: ["info_capture", "memory_feedback"],
    });
    await bridge.agentAsk({ question: "总结周报" });
    await bridge.agentStart({
      question: "总结周报",
      confirmedTools: ["info_capture"],
    });
    await bridge.agentStart({ question: "总结周报" });

    // 确认列表原样透传；缺省时不出现 confirmedTools 键，保持旧的只读参数形状。
    expect(invokeMock).toHaveBeenNthCalledWith(1, "agent_ask", {
      input: {
        question: "总结周报",
        confirmedTools: ["info_capture", "memory_feedback"],
      },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "agent_ask", {
      input: { question: "总结周报" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "agent_start", {
      input: { question: "总结周报", confirmedTools: ["info_capture"] },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(4, "agent_start", {
      input: { question: "总结周报" },
    });
  });

  it("搜索历史命令按同名 command 与 camelCase 参数转发", async () => {
    invokeMock
      .mockResolvedValueOnce({ entries: [], total: 0 })
      .mockResolvedValueOnce({ id: "h-1" })
      .mockResolvedValueOnce({ id: "h-1", pinned: true })
      .mockResolvedValueOnce({ deletedId: "h-1" })
      .mockResolvedValueOnce({ clearedCount: 2 });
    const bridge = new TauriDesktopBridge();

    await bridge.listSearchHistory({ query: "周报", limit: 20, offset: 5 });
    await bridge.recordSearchHistory({
      query: "周报",
      searchMode: "hybrid",
      clickedItemId: "item-1",
      resultCount: 3,
    });
    await bridge.pinSearchHistory({ id: "h-1", pinned: true });
    await bridge.deleteSearchHistory("h-1");
    await bridge.clearSearchHistory({ includePinned: false });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "list_search_history", {
      query: "周报",
      limit: 20,
      offset: 5,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "record_search_history", {
      input: {
        query: "周报",
        searchMode: "hybrid",
        clickedItemId: "item-1",
        resultCount: 3,
      },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "pin_search_history", {
      input: { id: "h-1", pinned: true },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(4, "delete_search_history", {
      id: "h-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(5, "clear_search_history", {
      input: { includePinned: false },
    });
  });

  it("外部监控与节能命令按同名 command 与 camelCase 参数转发", async () => {
    const watchSettings = {
      enabled: true,
      watchFolders: true,
      watchReferenceFiles: true,
      watchManagedFiles: false,
      powerMode: "auto" as const,
      batteryPauseThresholdPercent: 20,
      deferHeavyOnBattery: true,
      debounceSeconds: 5,
      autoPipelineMode: "on_meaningful_change" as const,
      watchNetworkDrives: false,
      extraIgnorePatterns: ["*.bak"],
    };
    const watchStatus = {
      running: true,
      enabled: true,
      powerProfile: "ac" as const,
      onAc: true,
      energySaver: false,
      osHandleCount: 2,
      activeTargets: 3,
      deferredTargets: 0,
      throttledTargets: 0,
      missingTargets: 0,
      cloudPlaceholderTargets: 0,
      truncatedTargets: 0,
    };
    const updatedItem = { id: "item-1", watchStatus: { watchMode: "enabled" } };
    const reconcile = {
      checkedTargets: 3,
      enqueuedFiles: 1,
      enqueuedFolders: 0,
      unchangedSkipped: 2,
      missingDetected: 0,
      cloudPlaceholdersSkipped: 0,
      deferredByPower: 0,
    };
    invokeMock
      .mockResolvedValueOnce(watchSettings)
      .mockResolvedValueOnce(watchSettings)
      .mockResolvedValueOnce(watchStatus)
      .mockResolvedValueOnce(updatedItem)
      .mockResolvedValueOnce(reconcile);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getWatchSettings()).resolves.toEqual(watchSettings);
    await expect(bridge.updateWatchSettings(watchSettings)).resolves.toEqual(
      watchSettings,
    );
    await expect(bridge.getWatchStatus()).resolves.toEqual(watchStatus);
    await expect(
      bridge.setItemWatchMode({ itemId: "item-1", watchMode: "enabled" }),
    ).resolves.toEqual(updatedItem);
    await expect(bridge.reconcileWatchedNow()).resolves.toEqual(reconcile);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_watch_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_watch_settings", {
      settings: watchSettings,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "get_watch_status", {});
    expect(invokeMock).toHaveBeenNthCalledWith(4, "set_item_watch_mode", {
      input: { itemId: "item-1", watchMode: "enabled" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(5, "reconcile_watched_now", {});
  });

  it("外部订阅命令按同名 command 与 camelCase 参数转发", async () => {
    invokeMock
      .mockResolvedValueOnce({ enabled: true })
      .mockResolvedValueOnce({ enabled: false })
      .mockResolvedValueOnce({ running: true })
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce({ ok: true })
      .mockResolvedValueOnce({ id: "sub-1" })
      .mockResolvedValueOnce({ id: "sub-1", name: "Renamed" })
      .mockResolvedValueOnce({ id: "sub-1", deletedExclusiveItems: 1, retainedSharedItems: 0 })
      .mockResolvedValueOnce({ enqueuedJobs: 1 })
      .mockResolvedValueOnce({ results: [], totalIngested: 0, failedCount: 0 })
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce({ createdCount: 1, skippedDuplicateCount: 0, createdIds: ["sub-2"] })
      .mockResolvedValueOnce({ opmlXml: "<opml/>", exportedCount: 1 });

    const bridge = new TauriDesktopBridge();
    await bridge.getSubscriptionSettings();
    await bridge.updateSubscriptionSettings({
      enabled: false,
      defaultPollIntervalSec: 1800,
      defaultMaxItemsPerSync: 20,
      defaultAutoPipelineMode: "follow_global",
      defaultSecurityLevel: "normal",
      defaultCloudPolicy: "cloud_allowed",
      pauseOnBattery: false,
      pauseOnEnergySaver: true,
      maxConcurrentSyncs: 2,
    });
    await bridge.getSubscriptionRuntimeStatus();
    await bridge.listSubscriptions();
    await bridge.discoverFeeds({
      url: "https://example.com",
      allowPrivateNetwork: false,
    });
    await bridge.testSubscriptionConnection({
      kind: "rss_atom",
      config: {
        url: "https://example.com/feed.xml",
        contentMode: "feed_content",
        allowPrivateNetwork: false,
        filters: {
          includeKeywords: [],
          excludeKeywords: [],
          allowedSenders: [],
          blockedSenders: [],
          requireListUnsubscribe: false,
        },
        initialMaxItems: 20,
        followItemUpdates: false,
      },
    });
    await bridge.createSubscription({
      kind: "rss_atom",
      name: "Feed",
      config: {
        url: "https://example.com/feed.xml",
        contentMode: "feed_content",
        allowPrivateNetwork: false,
        filters: {
          includeKeywords: [],
          excludeKeywords: [],
          allowedSenders: [],
          blockedSenders: [],
          requireListUnsubscribe: false,
        },
        initialMaxItems: 20,
        followItemUpdates: false,
      },
      defaultTags: [],
    });
    await bridge.updateSubscription({ id: "sub-1", name: "Renamed" });
    await bridge.deleteSubscription({ id: "sub-1", deleteIngestedItems: true });
    await bridge.syncSubscriptionNow("sub-1");
    await bridge.syncAllSubscriptions();
    await bridge.listSubscriptionRuns({ subscriptionId: "sub-1", limit: 10 });
    await bridge.importOpml({
      opmlXml: "<opml/>",
      allowPrivateNetwork: false,
    });
    await bridge.exportOpml();

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_subscription_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_subscription_settings", {
      settings: expect.objectContaining({ enabled: false }),
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "get_subscription_runtime_status", {});
    expect(invokeMock).toHaveBeenNthCalledWith(4, "list_subscriptions", {});
    expect(invokeMock).toHaveBeenNthCalledWith(5, "discover_feeds", {
      input: { url: "https://example.com", allowPrivateNetwork: false },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(6, "test_subscription_connection", {
      input: expect.objectContaining({ kind: "rss_atom" }),
    });
    expect(invokeMock).toHaveBeenNthCalledWith(7, "create_subscription", {
      input: expect.objectContaining({ name: "Feed" }),
    });
    expect(invokeMock).toHaveBeenNthCalledWith(8, "update_subscription", {
      input: { id: "sub-1", name: "Renamed" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(9, "delete_subscription", {
      input: { id: "sub-1", deleteIngestedItems: true },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(10, "sync_subscription_now", {
      id: "sub-1",
    });
    expect(invokeMock).toHaveBeenNthCalledWith(11, "sync_all_subscriptions", {});
    expect(invokeMock).toHaveBeenNthCalledWith(12, "list_subscription_runs", {
      input: { subscriptionId: "sub-1", limit: 10 },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(13, "import_opml", {
      input: { opmlXml: "<opml/>", allowPrivateNetwork: false },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(14, "export_opml", {});
  });

  it("订阅简报管理命令按同名 command 与 camelCase 参数转发", async () => {
    invokeMock
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce({ id: "digest-1", name: "Morning Brief" })
      .mockResolvedValueOnce({ id: "digest-1", enabled: false })
      .mockResolvedValueOnce({ id: "digest-1", deletedDigestItems: 1 })
      .mockResolvedValueOnce({
        digest: { id: "digest-1" },
        run: { id: "run-1", status: "succeeded" },
        digestItemId: "item-digest-1",
        enqueuedJobs: 1,
      })
      .mockResolvedValueOnce([{ id: "run-1", status: "succeeded" }]);

    const bridge = new TauriDesktopBridge();
    await bridge.listSubscriptionDigests();
    await bridge.createSubscriptionDigest({
      name: "Morning Brief",
      scopeKind: "all",
      scopeSubscriptionIds: [],
      cadence: "daily",
      scheduleHour: 9,
      scheduleMinute: 0,
      tzOffsetMinutes: 480,
      outputTags: ["digest"],
    });
    await bridge.updateSubscriptionDigest({
      id: "digest-1",
      enabled: false,
    });
    await bridge.deleteSubscriptionDigest({
      id: "digest-1",
      deleteGeneratedItems: true,
    });
    await bridge.runSubscriptionDigestNow({
      digestId: "digest-1",
      lookbackHours: 24,
    });
    await bridge.listSubscriptionDigestRuns({
      digestId: "digest-1",
      limit: 10,
    });

    expect(invokeMock).toHaveBeenNthCalledWith(
      1,
      "list_subscription_digests",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      2,
      "create_subscription_digest",
      {
        input: expect.objectContaining({
          name: "Morning Brief",
          scopeKind: "all",
        }),
      },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      3,
      "update_subscription_digest",
      {
        input: { id: "digest-1", enabled: false },
      },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      4,
      "delete_subscription_digest",
      {
        input: { id: "digest-1", deleteGeneratedItems: true },
      },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      5,
      "run_subscription_digest_now",
      {
        input: { digestId: "digest-1", lookbackHours: 24 },
      },
    );
    expect(invokeMock).toHaveBeenNthCalledWith(
      6,
      "list_subscription_digest_runs",
      {
        input: { digestId: "digest-1", limit: 10 },
      },
    );
  });

  it("reanalyzeItem 通过 reanalyze_item 转发 { itemId } 并透传稳定错误码", async () => {
    const result = {
      item: { id: "item-1", title: "测试条目" },
      jobId: "job-re-1",
      jobType: "process_pipeline",
      alreadyActive: false,
    };
    invokeMock.mockResolvedValueOnce(result);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.reanalyzeItem("item-1")).resolves.toEqual(result);
    expect(invokeMock).toHaveBeenCalledWith("reanalyze_item", {
      itemId: "item-1",
    });

    invokeMock.mockRejectedValueOnce({
      code: "item_not_found",
      message: "item not found",
    });
    await expect(bridge.reanalyzeItem("missing")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "item_not_found",
      message: "item not found",
    });
  });

  it("开机自动启动命令按同名 command 与 camelCase 参数转发", async () => {
    const initial = {
      enabled: true,
      registered: true,
      supported: true,
      errorMessage: null,
    };
    const updated = {
      enabled: false,
      registered: false,
      supported: true,
      errorMessage: null,
    };
    invokeMock.mockResolvedValueOnce(initial).mockResolvedValueOnce(updated);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getAutostartSettings()).resolves.toEqual(initial);
    await expect(
      bridge.updateAutostartSettings({ enabled: false }),
    ).resolves.toEqual(updated);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_autostart_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_autostart_settings", {
      input: { enabled: false },
    });
  });

  it("把语言设置读写命令精准转发至 Tauri IPC", async () => {
    const initial = {
      preference: "system" as const,
      resolved: "zh-CN" as const,
      systemLocale: "zh-CN" as const,
      aiOutputLanguage: "follow_content" as const,
    };
    const updated = {
      preference: "en" as const,
      resolved: "en" as const,
      systemLocale: "zh-CN" as const,
      aiOutputLanguage: "follow_ui" as const,
    };
    invokeMock.mockResolvedValueOnce(initial).mockResolvedValueOnce(updated);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getLocaleSettings()).resolves.toEqual(initial);
    await expect(
      bridge.updateLocaleSettings({
        preference: "en",
        aiOutputLanguage: "follow_ui",
      }),
    ).resolves.toEqual(updated);

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_locale_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_locale_settings", {
      input: { preference: "en", aiOutputLanguage: "follow_ui" },
    });
  });

  it("把应用更新检查、配置、下载与安装命令精准转发至 Tauri IPC", async () => {
    const settings = {
      channel: "stable",
      autoCheck: true,
      checkIntervalHours: 24,
      skippedVersion: null,
      lastCheckedAt: null,
      mirrorPrefix: null,
    };
    const status = {
      currentVersion: "0.1.5",
      installKind: "nsis",
      channel: "stable",
      state: "up_to_date",
      downloadedBytes: 0,
      totalBytes: 0,
      release: null,
      lastCheckedAt: "2026-12-14T08:00:00Z",
      errorMessage: null,
    };
    invokeMock
      .mockResolvedValueOnce(settings)
      .mockResolvedValueOnce({ ...settings, channel: "prerelease" })
      .mockResolvedValueOnce(status)
      .mockResolvedValueOnce(status)
      .mockResolvedValueOnce(status)
      .mockResolvedValueOnce(status)
      .mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce(undefined);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getUpdateSettings()).resolves.toEqual(settings);
    await expect(
      bridge.updateUpdateSettings({ channel: "prerelease" }),
    ).resolves.toEqual({ ...settings, channel: "prerelease" });
    await expect(bridge.getUpdateStatus()).resolves.toEqual(status);
    await expect(bridge.checkForUpdates(false)).resolves.toEqual(status);
    await expect(bridge.downloadUpdate()).resolves.toEqual(status);
    await expect(bridge.cancelUpdateDownload()).resolves.toEqual(status);
    await expect(bridge.installUpdateAndRestart()).resolves.toBeUndefined();
    await expect(
      bridge.openUpdateReleasePage("https://github.com/belowthetree/inflow/releases"),
    ).resolves.toBeUndefined();

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_update_settings", {});
    expect(invokeMock).toHaveBeenNthCalledWith(2, "update_update_settings", {
      input: { channel: "prerelease" },
    });
    expect(invokeMock).toHaveBeenNthCalledWith(3, "get_update_status", {});
    expect(invokeMock).toHaveBeenNthCalledWith(4, "check_for_updates", {
      force: false,
    });
    expect(invokeMock).toHaveBeenNthCalledWith(5, "download_update", {});
    expect(invokeMock).toHaveBeenNthCalledWith(6, "cancel_update_download", {});
    expect(invokeMock).toHaveBeenNthCalledWith(
      7,
      "install_update_and_restart",
      {},
    );
    expect(invokeMock).toHaveBeenNthCalledWith(8, "open_update_release_page", {
      url: "https://github.com/belowthetree/inflow/releases",
    });
  });
});
