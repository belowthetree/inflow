import { describe, expect, it, vi } from "vitest";
import { applyLocaleSettingsSnapshot } from "../i18n";
import { DesktopBridgeError } from "./DesktopBridge";
import { MockDesktopBridge } from "./MockDesktopBridge";
import { createDesktopBridge } from "./createDesktopBridge";
import type { ModelProviderInput, PipelineSettings } from "./types";
import pipelineDefinitions from "../test/fixtures/pipeline-definitions.json";

const fixedNow = () => new Date("2026-01-02T03:04:05.000Z");

/**
 * 核心导出的工序选项默认值。
 *
 * Mock 的定义来自同一份 fixture，这里不再把默认值抄第二遍：核心改默认值后
 * 只需重新导出 fixture，断言自动跟随。
 */
function fixtureDefault(stageId: string, key: string): boolean | number | string {
  const stage = pipelineDefinitions.find((candidate) => candidate.id === stageId);
  const option = stage?.options.find((candidate) => candidate.key === key);
  if (!option) {
    throw new Error(`fixture 缺少 ${stageId}.${key}`);
  }
  return option.default;
}

describe("MockDesktopBridge", () => {
  it("从空库收入文本，标题取首行并保留正文", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    const before = await bridge.searchItems();
    expect(before.items).toEqual([]);
    expect(before.total).toBe(0);

    const result = await bridge.captureText({
      text: "  第一条笔记标题\n\n这是正文内容。  ",
      tags: ["草稿", "#草稿"],
    });

    expect(result.jobId).toBeNull();
    expect(result.item.title).toBe("第一条笔记标题");
    expect(result.item.content).toBe("第一条笔记标题\n\n这是正文内容。");
    expect(result.item.tags).toEqual(["草稿"]);
    expect(result.item.format).toBe("text");
    expect(result.item.source).toEqual({
      kind: "text",
      label: "手动输入",
      labelKind: "manual",
    });
    expect(result.item.createdAt).toBe("2026-01-02T03:04:05.000Z");
    expect(result.item.revision).toBe(1);

    const after = await bridge.searchItems();
    expect(after.total).toBe(1);
    expect(after.items[0]?.id).toBe(result.item.id);
  });

  it("支持标题、正文、标签关键词搜索并限制结果数量", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const first = await bridge.captureText({
      text: "项目周报：悬浮球交互草案",
      tags: ["产品"],
    });
    await bridge.captureText({ text: "Tauri window drag notes", tags: ["tauri"] });

    expect((await bridge.searchItems({ query: "周报" })).items).toHaveLength(1);
    expect((await bridge.searchItems({ query: "悬浮球" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "产品" })).items[0]?.id).toBe(
      first.item.id,
    );
    expect((await bridge.searchItems({ query: "tauri" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "周报 悬浮球" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "周报 不存在" })).total).toBe(0);
    expect((await bridge.searchItems({ query: "  " })).total).toBe(2);
    expect((await bridge.searchItems({ query: "", limit: 1 })).items).toHaveLength(
      1,
    );
  });

  it("getItem 返回副本，未知 ID 返回 null", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const created = await bridge.captureText({
      text: "只读检查",
      tags: ["原始标签"],
    });

    const loaded = await bridge.getItem(created.item.id);
    expect(loaded?.title).toBe("只读检查");
    loaded?.tags.push("外部修改");
    if (loaded) {
      loaded.content = "外部修改";
    }

    const reloaded = await bridge.getItem(created.item.id);
    expect(reloaded?.tags).toEqual(["原始标签"]);
    expect(reloaded?.content).toBe("只读检查");
    expect(await bridge.getItem("missing-id")).toBeNull();
  });

  it("删除条目后从内存列表与搜索结果中移除，重复删除明确报 not_found", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const removed = await bridge.captureText({
      text: "待删除条目",
      tags: ["临时"],
    });
    const kept = await bridge.captureText({ text: "保留条目" });

    expect(await bridge.deleteItem(removed.item.id)).toEqual({
      itemId: removed.item.id,
    });
    expect(await bridge.getItem(removed.item.id)).toBeNull();

    const listed = await bridge.searchItems();
    expect(listed.total).toBe(1);
    expect(listed.items.map((item) => item.id)).toEqual([kept.item.id]);
    expect((await bridge.searchItems({ query: "保留" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "临时" })).total).toBe(0);

    await expect(bridge.deleteItem(removed.item.id)).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "not_found",
      message: "条目不存在或已被删除。",
    });
    await expect(bridge.deleteItem("missing-item")).rejects.toMatchObject({
      code: "not_found",
    });
    // 失败不改变其余条目。
    expect((await bridge.searchItems()).total).toBe(1);
  });

  it("拒绝空内容，且不同实例的数据互不共享", async () => {
    const first = new MockDesktopBridge({ seed: false, now: fixedNow });
    const second = new MockDesktopBridge({ seed: false, now: fixedNow });

    await expect(first.captureText({ text: "   " })).rejects.toBeInstanceOf(
      DesktopBridgeError,
    );
    await expect(first.captureText({ text: "" })).rejects.toMatchObject({
      code: "invalid_input",
    });
    await expect(
      first.captureText({ text: "秘密内容", securityLevel: "secret" }),
    ).rejects.toMatchObject({ code: "invalid_input" });

    await first.captureText({ text: "仅存在于第一个实例" });
    expect((await first.searchItems()).total).toBe(1);
    expect((await second.searchItems()).total).toBe(0);
  });

  it("演示数据只在内存中，并明确声明 persistence=false", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });
    const seeded = await bridge.searchItems();
    expect(seeded.total).toBeGreaterThan(0);
    expect(bridge.info.persistence).toBe(false);
    expect(bridge.info.storage).toBe("memory");
    expect(bridge.info.description).toContain("不会写入磁盘");

    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });
    expect(bridge.info.description).toContain("in-memory mock");
    expect(bridge.info.description).not.toMatch(/[\u4e00-\u9fff]/);
  });

  it("openMainWindow 交给宿主回调", async () => {
    const onOpenMainWindow = vi.fn();
    const bridge = new MockDesktopBridge({ seed: false, onOpenMainWindow });

    await bridge.openMainWindow();
    expect(onOpenMainWindow).toHaveBeenCalledTimes(1);
  });

  it("captureFile 在浏览器预览中明确拒绝本机文件", async () => {
    const bridge = new MockDesktopBridge({ seed: false });

    await expect(bridge.captureFile("C:\\docs\\report.pdf")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "invalid_input",
    });
  });

  it("Agent 基于当前实例的内存条目生成演示回答与可定位引用", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const created = await bridge.captureText({
      text: "悬浮球支持拖放文件与快速收入。",
      title: "悬浮球设计",
    });

    const answer = await bridge.agentAsk({
      question: "悬浮球",
      sessionId: "mock-session",
    });
    expect(answer.sessionId).toBe("mock-session");
    expect(answer.mode).toBe("mock");
    expect(answer.status).toBe("answered");
    expect(answer.answer).toContain("演示回答");
    expect(answer.citations[0]).toMatchObject({
      itemId: created.item.id,
      title: "悬浮球设计",
    });

    const second = new MockDesktopBridge({ seed: false });
    expect((await second.agentAsk({ question: "悬浮球" })).citations).toEqual([]);
  });

  it("流式运行按游标返回工具与文本事件，并可取消", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    await bridge.captureText({
      text: "悬浮球支持拖放文件与快速收入。",
      title: "悬浮球设计",
    });

    const started = await bridge.agentStart({
      question: "悬浮球",
      sessionId: "stream-session",
    });
    expect(started.sessionId).toBe("stream-session");

    let cursor = 0;
    let text = "";
    const events: { type: string; phase?: string | null }[] = [];
    for (let poll = 0; poll < 20; poll += 1) {
      const page = await bridge.agentEvents(started.runId, cursor);
      cursor = page.cursor;
      events.push(...page.events);
      for (const event of page.events) {
        if (event.type === "text") {
          text += event.text ?? "";
        }
      }
      if (page.done) {
        expect(page.result?.status).toBe("answered");
        expect(page.result?.citations).toHaveLength(1);
        break;
      }
    }
    expect(text).toContain("演示回答");
    expect(
      events.some(
        (event) => event.type === "tool" && event.phase === "start",
      ),
    ).toBe(true);

    const cancellable = await bridge.agentStart({ question: "悬浮球" });
    const firstPage = await bridge.agentEvents(cancellable.runId, 0);
    expect(firstPage.done).toBe(false);
    expect(await bridge.agentCancel(cancellable.runId)).toEqual({
      cancelled: true,
    });
    const cancelledPage = await bridge.agentEvents(
      cancellable.runId,
      firstPage.cursor,
    );
    expect(cancelledPage.done).toBe(true);
    expect(cancelledPage.result?.status).toBe("cancelled");

    await expect(bridge.agentEvents("missing-run", 0)).rejects.toMatchObject({
      code: "not_found",
    });
  });

  it("流式运行保存历史会话，支持列表与详情，取消也落库", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    await bridge.captureText({
      text: "历史会话引用条目正文。",
      title: "历史条目",
    });

    const started = await bridge.agentStart({
      question: "历史条目",
      sessionId: "history-session",
    });
    let cursor = 0;
    for (let poll = 0; poll < 20; poll += 1) {
      const page = await bridge.agentEvents(started.runId, cursor);
      cursor = page.cursor;
      if (page.done) {
        break;
      }
    }

    const list = await bridge.listAgentSessions();
    expect(list.total).toBe(1);
    expect(list.sessions[0]).toMatchObject({
      sessionId: "history-session",
      title: "历史条目",
      messageCount: 2,
    });

    const detail = await bridge.getAgentSession("history-session");
    expect(detail.messages).toHaveLength(2);
    expect(detail.messages[0]).toMatchObject({
      role: "user",
      content: "历史条目",
    });
    expect(detail.messages[1]).toMatchObject({ role: "agent", status: "answered" });
    expect(detail.messages[1].citations).toHaveLength(1);

    const cancelledRun = await bridge.agentStart({
      question: "取消的问题",
      sessionId: "cancel-session",
    });
    await bridge.agentEvents(cancelledRun.runId, 0);
    await bridge.agentCancel(cancelledRun.runId);
    const cancelled = await bridge.getAgentSession("cancel-session");
    expect(cancelled.messages.at(-1)).toMatchObject({
      role: "agent",
      status: "cancelled",
    });

    await expect(bridge.getAgentSession("missing")).rejects.toMatchObject({
      code: "not_found",
    });
  });

  const opencodeProvider: ModelProviderInput = {
    id: "opencode_go",
    label: "OpenCode Go",
    kind: "opencode_go",
    model: "deepseek-v4.1-flash",
    enabledModels: ["deepseek-v4.1-flash", "kimi-k3"],
    baseUrl: "https://opencode.ai/inference/go/openai/v1",
    apiKeyEnv: "OPENCODE_API_KEY",
  };

  const ollamaProvider: ModelProviderInput = {
    id: "ollama",
    label: "Ollama",
    kind: "ollama",
    model: "qwen2.5:7b",
    enabledModels: ["qwen2.5:7b"],
    baseUrl: "http://127.0.0.1:11434",
    apiKeyEnv: "",
  };

  it("多提供商可保存、切换活动提供商并维护独立密钥", async () => {
    const bridge = new MockDesktopBridge({ seed: false, seedProviders: false });
    expect(await bridge.getModelSettings()).toMatchObject({
      activeProvider: "",
      providers: [],
      available: false,
    });

    const saved = await bridge.saveModelProviders({
      providers: [opencodeProvider, ollamaProvider],
      activeProvider: "opencode_go",
    });
    expect(saved.providers).toHaveLength(2);
    expect(saved.activeProvider).toBe("opencode_go");
    expect(
      saved.providers.find((provider) => provider.id === "opencode_go"),
    ).toMatchObject({ available: false, apiKeyConfigured: false });
    expect(
      saved.providers.find((provider) => provider.id === "ollama"),
    ).toMatchObject({ available: true });

    const withKey = await bridge.updateModelProviderKey({
      providerId: "opencode_go",
      apiKey: "memory-only-secret",
    });
    expect(
      withKey.providers.find((provider) => provider.id === "opencode_go"),
    ).toMatchObject({
      apiKeyConfigured: true,
      apiKeySource: "store",
      available: true,
    });
    expect(JSON.stringify(withKey)).not.toContain("memory-only-secret");

    const switched = await bridge.saveModelProviders({
      providers: [opencodeProvider, ollamaProvider],
      activeProvider: "ollama",
    });
    expect(switched.activeProvider).toBe("ollama");

    // 删除提供商会清掉它的独立密钥；重新添加后不再显示已配置。
    const removed = await bridge.saveModelProviders({
      providers: [ollamaProvider],
      activeProvider: "ollama",
    });
    expect(removed.providers).toHaveLength(1);
    const readded = await bridge.saveModelProviders({
      providers: [ollamaProvider, opencodeProvider],
      activeProvider: "ollama",
    });
    expect(
      readded.providers.find((provider) => provider.id === "opencode_go")
        ?.apiKeyConfigured,
    ).toBe(false);
  });

  it("保存提供商校验模型池、Base URL 与活动提供商", async () => {
    const bridge = new MockDesktopBridge({ seed: false, seedProviders: false });
    await expect(
      bridge.saveModelProviders({
        providers: [opencodeProvider],
        activeProvider: "missing",
      }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.saveModelProviders({
        providers: [{ ...opencodeProvider, enabledModels: ["kimi-k3"] }],
        activeProvider: "opencode_go",
      }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.saveModelProviders({
        providers: [{ ...opencodeProvider, baseUrl: "" }],
        activeProvider: "opencode_go",
      }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.saveModelProviders({
        providers: [{ ...opencodeProvider, model: "" }],
        activeProvider: "opencode_go",
      }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.saveModelProviders({
        providers: [opencodeProvider, { ...opencodeProvider }],
        activeProvider: "opencode_go",
      }),
    ).rejects.toMatchObject({ code: "invalid_input" });
  });

  it("获取模型与测试连接使用草稿或已保存提供商", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const listed = await bridge.listModels({ providerId: "opencode_go" });
    expect(listed.provider).toBe("opencode_go");
    expect(listed.models).toContain("deepseek-v4.1-flash");

    await expect(
      bridge.listModels({ provider: "openai_compatible" }),
    ).rejects.toMatchObject({ code: "invalid_input" });

    const result = await bridge.testModel({
      providerId: "opencode_go",
      model: "deepseek-v4.1-flash",
    });
    expect(result.provider).toBe("opencode_go");
    expect(result.model).toBe("deepseek-v4.1-flash");
    expect(result.reply).toContain("Mock");

    await expect(
      bridge.testModel({ providerId: "missing" }),
    ).rejects.toMatchObject({ code: "invalid_input" });
  });

  it("目录更新仅改变内存中的待重启目标，不伪装迁移活动目录", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const before = await bridge.getStorageSettings();
    const updated = await bridge.updateStorageSettings("D:\\MemoryOnly");

    expect(updated.dataDir).toBe(before.dataDir);
    expect(updated.configuredDataDir).toBe("D:\\MemoryOnly");
    expect(updated.restartRequired).toBe(true);
    expect(bridge.info.description).toContain("不会写入磁盘");
    await expect(bridge.updateStorageSettings("  ")).rejects.toMatchObject({
      code: "invalid_input",
    });
  });

  it("Mock 不伪造模型下载或导入，路径选择只改当前实例内存", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const initial = await bridge.getWhisperModelStatus();
    expect(initial.configured).toBe(false);
    expect(initial.available).toBe(false);
    expect(initial.profiles).toHaveLength(7);
    expect(initial.model).toBeNull();

    await expect(
      bridge.downloadWhisperModel("small"),
    ).rejects.toMatchObject({ code: "unsupported_operation" });
    await expect(
      bridge.importWhisperModel("D:\\models\\ggml-small.bin"),
    ).rejects.toMatchObject({ code: "invalid_input" });
    expect(await bridge.cancelWhisperModelDownload()).toEqual({
      cancelled: false,
    });
    expect((await bridge.whisperModelDownloadProgress()).active).toBe(false);

    const selected = await bridge.setWhisperModelPath(
      "D:\\ai\\ggml-medium.bin",
    );
    expect(selected.configured).toBe(true);
    expect(selected.model?.name).toBe("ggml-medium.bin");
    expect(selected.model?.origin).toBe("custom");
    expect(selected.available).toBe(false);
    expect((await bridge.getParsingSettings()).asrModel).toBe(
      "D:\\ai\\ggml-medium.bin",
    );
    await expect(bridge.setWhisperModelPath("   ")).rejects.toMatchObject({
      code: "validation_error",
    });
  });

  it("向量检索页在内存中保存/删除/重建，但下载明确拒绝", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const page = await bridge.getEmbeddingPage();
    expect(page.models.models).toHaveLength(3);
    expect(page.settings.provider).toBe("builtin_onnx");
    expect(
      page.models.models.find((model) => model.id === "bge-small-zh-v1.5")
        ?.installed,
    ).toBe(true);

    await expect(
      bridge.downloadEmbeddingModel("bge-m3"),
    ).rejects.toMatchObject({ code: "unsupported_operation" });
    expect(await bridge.cancelEmbeddingModelDownload()).toEqual({
      cancelled: false,
    });
    expect((await bridge.embeddingModelDownloadProgress()).active).toBe(false);

    await expect(
      bridge.saveEmbeddingSettings({
        provider: "builtin_onnx",
        model: "bge-m3",
        dimensions: 1024,
      }),
    ).rejects.toMatchObject({ code: "validation_error" });

    const saved = await bridge.saveEmbeddingSettings({
      provider: "ollama",
      model: "bge-m3",
      dimensions: 1024,
    });
    expect(saved.settings.provider).toBe("ollama");
    expect(saved.settings.model).toBe("bge-m3");
    expect(saved.vector.usable).toBe(false);
    expect(saved.models.activeModel).toBeNull();

    const rebuilt = await bridge.rebuildVectorIndex();
    expect(rebuilt.usable).toBe(true);
    expect(rebuilt.pendingChunks).toBe(0);
    expect(await bridge.getVectorRebuildProgress()).toEqual({
      active: false,
      completedChunks: 0,
      totalChunks: 0,
    });

    expect(await bridge.verifyEmbeddingModel("bge-small-zh-v1.5")).toBe(true);
    const afterDelete = await bridge.deleteEmbeddingModel(
      "bge-small-zh-v1.5",
    );
    expect(
      afterDelete.models.find((model) => model.id === "bge-small-zh-v1.5")
        ?.installed,
    ).toBe(false);
    await expect(
      bridge.deleteEmbeddingModel("bge-small-zh-v1.5"),
    ).rejects.toMatchObject({ code: "validation_error" });
  });

  it("保存内置推理设备偏好，拒绝未知设备", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const initial = await bridge.getEmbeddingPage();
    expect(initial.settings.device).toBe("auto");
    expect(initial.runtime).toEqual({
      requestedDevice: "auto",
      activeDevice: null,
      fallbackReason: null,
    });

    const saved = await bridge.saveEmbeddingSettings({
      provider: "builtin_onnx",
      model: "bge-small-zh-v1.5",
      dimensions: 512,
      device: "cpu",
    });
    expect(saved.settings.device).toBe("cpu");
    expect(saved.runtime.requestedDevice).toBe("cpu");
    // 切换设备同样算设置变更：向量需要重建。
    expect(saved.vector.usable).toBe(false);
    expect(saved.vector.lastError).toBe("设置已更改，需要重建向量");

    // 省略 device 时保留当前偏好。
    const kept = await bridge.saveEmbeddingSettings({
      provider: "builtin_onnx",
      model: "bge-small-zh-v1.5",
      dimensions: 512,
    });
    expect(kept.settings.device).toBe("cpu");

    await expect(
      bridge.saveEmbeddingSettings({
        provider: "builtin_onnx",
        model: "bge-small-zh-v1.5",
        dimensions: 512,
        device: "cuda",
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      message: "未知的推理设备。",
    });
  });

  it("非 Tauri 环境由 createDesktopBridge 选择 Mock", () => {
    const bridge = createDesktopBridge({ seedMockData: false });
    expect(bridge.info.runtime).toBe("mock");
    expect(bridge.info.bridgeName).toBe("MockDesktopBridge");
    expect(bridge.info.persistence).toBe(false);
  });

  it("默认流水线设置含五个内置工序定义，读取返回可安全修改的深拷贝", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const view = await bridge.getPipelineSettings();

    expect(view.definitions.map((definition) => definition.id)).toEqual([
      "semantic_classification",
      "relation_build",
      "narrative_update",
      "semantic_index",
      "folder_synthesis",
    ]);
    expect(view.definitions.map((definition) => definition.ordinal)).toEqual([
      10, 20, 30, 40, 50,
    ]);
    expect(view.settings.version).toBe(1);
    expect(view.settings.enabled).toBe(true);
    expect(view.settings.stages.map((stage) => stage.id)).toEqual([
      "semantic_classification",
      "relation_build",
      "narrative_update",
      "semantic_index",
      "folder_synthesis",
    ]);
    expect(
      view.settings.stages.map((stage) => stage.enabled),
    ).toEqual([true, true, true, true, true]);
    expect(view.settings.stages[0].options).toEqual({
      max_tags: 8,
      allow_cloud: fixtureDefault("semantic_classification", "allow_cloud"),
    });
    expect(view.settings.stages[1].options).toEqual({
      min_score: 0.4,
      max_candidates: 50,
      // T4.2 的语义通道选项：默认权重 0（关闭），跟随 fixture 默认值。
      semantic_candidates: fixtureDefault("relation_build", "semantic_candidates"),
      semantic_min_similarity: fixtureDefault(
        "relation_build",
        "semantic_min_similarity",
      ),
      semantic_weight: fixtureDefault("relation_build", "semantic_weight"),
    });
    expect(view.settings.stages[2].options).toEqual({
      max_narratives: 4,
      max_items: 12,
      max_purpose_chars: 2000,
      allow_cloud: fixtureDefault("narrative_update", "allow_cloud"),
    });
    expect(view.settings.stages[3].options).toEqual({
      index_categories: true,
      index_tags: true,
      index_narratives: true,
      max_narratives: 20,
      allow_cloud: fixtureDefault("semantic_index", "allow_cloud"),
    });
    expect(view.definitions[1].options[0]).toMatchObject({
      key: "min_score",
      kind: "number",
      default: 0.4,
      min: 0,
      max: 1,
    });
    expect(view.definitions[2].options.map((option) => option.key)).toEqual([
      "max_narratives",
      "max_items",
      "max_purpose_chars",
      "allow_cloud",
    ]);
    expect(view.definitions[3].options.map((option) => option.key)).toEqual([
      "index_categories",
      "index_tags",
      "index_narratives",
      "max_narratives",
      "allow_cloud",
    ]);
    expect(bridge.info.persistence).toBe(false);

    // 调用方修改返回值（设置、选项或定义）不能改到 Mock 内部状态。
    view.settings.stages[0].options.max_tags = 99;
    view.settings.stages.push({
      id: "semantic_classification",
      enabled: false,
      options: {},
    });
    view.definitions[0].options[0].label = "被外部改写";
    const reloaded = await bridge.getPipelineSettings();
    expect(reloaded.settings.stages).toHaveLength(5);
    expect(reloaded.settings.stages[0].options.max_tags).toBe(8);
    expect(reloaded.definitions[0].options[0].label).toBe("标签数量上限");
  });

  it("updatePipelineSettings 完整替换内存设置并返回深拷贝，不持久化", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const replaced = {
      version: 1,
      enabled: false,
      stages: [
        {
          id: "semantic_classification",
          enabled: false,
          options: { max_tags: 3, allow_cloud: true },
        },
      ],
    } satisfies PipelineSettings;

    const saved = await bridge.updatePipelineSettings(replaced);
    expect(saved.settings).toEqual(replaced);
    expect(saved.settings).not.toBe(replaced);
    expect(saved.settings.stages[0]).not.toBe(replaced.stages[0]);
    expect(saved.settings.stages[0].options).not.toBe(
      replaced.stages[0].options,
    );
    expect(saved.definitions).toHaveLength(5);

    // 完整替换：未提交的工序不会被补回，下一次读取就是替换后的内容。
    expect((await bridge.getPipelineSettings()).settings).toEqual(replaced);

    // 返回值仍是深拷贝：改它不影响已保存的内存设置。
    saved.settings.stages[0].options.max_tags = 11;
    expect(
      (await bridge.getPipelineSettings()).settings.stages[0].options.max_tags,
    ).toBe(3);

    // 其他实例仍是默认设置；Mock 仍声明不持久化。
    const other = new MockDesktopBridge({ seed: false, now: fixedNow });
    const untouched = await other.getPipelineSettings();
    expect(untouched.settings.enabled).toBe(true);
    expect(untouched.settings.stages).toHaveLength(5);
    expect(bridge.info.persistence).toBe(false);
  });

  it("getJobDetails 对无内存任务明确 not_found，不伪造任务或日志", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    await expect(bridge.getJobDetails("mock-job")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "not_found",
    });
    await expect(bridge.deleteJob("mock-job")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "not_found",
    });
    expect(await bridge.clearJobs()).toEqual({ clearedCount: 0 });
    expect(await bridge.listJobs()).toEqual([]);
    expect(await bridge.jobCounts()).toMatchObject({
      queued: 0,
      running: 0,
      succeeded: 0,
    });
  });

  it("流水线模型选项按提供商顺序生成，enabledModels 为空时回退到 provider.model", async () => {
    const bridge = new MockDesktopBridge({
      seed: false,
      seedProviders: false,
      now: fixedNow,
    });
    expect(await bridge.getPipelineModel()).toEqual({
      options: [],
      selected: null,
    });

    await bridge.saveModelProviders({
      providers: [
        {
          ...opencodeProvider,
          enabledModels: ["deepseek-v4.1-flash", "kimi-k3", "deepseek-v4.1-flash"],
        },
        { ...ollamaProvider, enabledModels: [] },
      ],
      activeProvider: "opencode_go",
    });

    const view = await bridge.getPipelineModel();
    expect(view.options).toEqual([
      {
        providerId: "opencode_go",
        providerLabel: "OpenCode Go",
        model: "deepseek-v4.1-flash",
      },
      {
        providerId: "opencode_go",
        providerLabel: "OpenCode Go",
        model: "kimi-k3",
      },
      {
        providerId: "ollama",
        providerLabel: "Ollama",
        model: "qwen2.5:7b",
      },
    ]);
    expect(view.selected).toBeNull();
  });

  it("保存与清除流水线模型，半空或未知选择被拒绝", async () => {
    const bridge = new MockDesktopBridge({
      seed: false,
      seedProviders: false,
      now: fixedNow,
    });
    await bridge.saveModelProviders({
      providers: [opencodeProvider, ollamaProvider],
      activeProvider: "opencode_go",
    });

    const saved = await bridge.updatePipelineModel({
      providerId: "ollama",
      model: "qwen2.5:7b",
    });
    expect(saved.selected).toEqual({
      providerId: "ollama",
      providerLabel: "Ollama",
      model: "qwen2.5:7b",
    });
    expect((await bridge.getPipelineModel()).selected).toEqual(saved.selected);

    await expect(
      bridge.updatePipelineModel({ providerId: "ollama", model: null }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.updatePipelineModel({ providerId: null, model: "qwen2.5:7b" }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.updatePipelineModel({ providerId: "missing", model: "qwen2.5:7b" }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.updatePipelineModel({
        providerId: "ollama",
        model: "missing-model",
      }),
    ).rejects.toMatchObject({ code: "invalid_input" });

    // 失败不改变已保存选择。
    expect((await bridge.getPipelineModel()).selected?.model).toBe("qwen2.5:7b");

    const cleared = await bridge.updatePipelineModel({
      providerId: null,
      model: null,
    });
    expect(cleared.selected).toBeNull();
    // 空串等价于未提供，因此两个空串也清除选择。
    expect(
      (await bridge.updatePipelineModel({ providerId: "", model: "  " }))
        .selected,
    ).toBeNull();
  });

  it("保存提供商后失效的流水线选择降级为跟随活动模型", async () => {
    const bridge = new MockDesktopBridge({
      seed: false,
      seedProviders: false,
      now: fixedNow,
    });
    await bridge.saveModelProviders({
      providers: [opencodeProvider, ollamaProvider],
      activeProvider: "opencode_go",
    });
    await bridge.updatePipelineModel({
      providerId: "ollama",
      model: "qwen2.5:7b",
    });

    // 移除 ollama 后，选择不再匹配任何当前选项。
    await bridge.saveModelProviders({
      providers: [opencodeProvider],
      activeProvider: "opencode_go",
    });
    const invalidated = await bridge.getPipelineModel();
    expect(invalidated.selected).toBeNull();
    expect(invalidated.options.map((option) => option.providerId)).toEqual([
      "opencode_go",
      "opencode_go",
    ]);

    // 重新添加提供商后按当前选项重新匹配，与核心的读取时校验一致。
    await bridge.saveModelProviders({
      providers: [opencodeProvider, ollamaProvider],
      activeProvider: "opencode_go",
    });
    expect((await bridge.getPipelineModel()).selected?.providerId).toBe(
      "ollama",
    );
  });

  it("分类计数由内存条目派生：跳过空类别与已删条目，count DESC / name ASC", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    // seed 的 3 条：信息管理 ×2、架构设计 ×1，按计数降序。
    expect(await bridge.listCategories()).toEqual([
      { name: "信息管理", count: 2 },
      { name: "架构设计", count: 1 },
    ]);

    // 文本收入默认分类“笔记”，计数立即反映新条目。
    const created = await bridge.captureText({ text: "一条新笔记" });
    expect(created.item.category).toBe("笔记");
    const categories = await bridge.listCategories();
    expect(categories).toEqual([
      { name: "信息管理", count: 2 },
      { name: "架构设计", count: 1 },
      { name: "笔记", count: 1 },
    ]);
    // 同计数按名称码位升序（与存储层 ORDER BY name 一致）。
    const tied = categories.filter((entry) => entry.count === 1);
    expect(tied.map((entry) => entry.name)).toEqual(
      [...tied.map((entry) => entry.name)].sort(),
    );

    // 删除后计数下降；不再有可见条目的分类整条消失。
    await bridge.deleteItem("mock-seed-welcome");
    expect(await bridge.listCategories()).toEqual([
      { name: "信息管理", count: 1 },
      { name: "架构设计", count: 1 },
      { name: "笔记", count: 1 },
    ]);
    await bridge.deleteItem(created.item.id);
    await bridge.deleteItem("mock-seed-checklist");
    expect(await bridge.listCategories()).toEqual([
      { name: "架构设计", count: 1 },
    ]);
  });

  it("searchItems 精确过滤可选类别，省略类别时行为不变", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    // 省略类别 = 旧的全局列表/搜索语义。
    expect((await bridge.searchItems()).total).toBe(3);
    expect((await bridge.searchItems({ query: "信息" })).total).toBe(2);

    const architecture = await bridge.searchItems({ category: "架构设计" });
    expect(architecture.total).toBe(1);
    expect(architecture.items.map((item) => item.id)).toEqual([
      "mock-seed-tauri",
    ]);

    // 类别与关键词同时生效：命中另一类别的关键词不会跨类别返回。
    expect(
      (
        await bridge.searchItems({ query: "检查", category: "信息管理" })
      ).items.map((item) => item.id),
    ).toEqual(["mock-seed-checklist"]);
    expect(
      (await bridge.searchItems({ query: "检查", category: "架构设计" })).total,
    ).toBe(0);

    // 未知类别是空结果，不是全部条目。
    expect(await bridge.searchItems({ category: "不存在" })).toEqual({
      items: [],
      total: 0,
      query: "",
    });

    // Mock 不复刻核心的空白类别校验：空白等价于未提供（不做过滤）。
    expect((await bridge.searchItems({ category: "  " })).total).toBe(3);

    // 收入条目的默认类别可被精确筛选。
    const created = await bridge.captureText({ text: "类别筛选演示" });
    expect(
      (await bridge.searchItems({ category: "笔记" })).items.map(
        (item) => item.id,
      ),
    ).toEqual([created.item.id]);
  });

  it("searchItems 支持全部包含的标签过滤（忽略大小写），空数组不过滤", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });
    const created = await bridge.captureText({
      text: "标签过滤演示正文",
      tags: ["Budget", "季度"],
    });

    // 省略 tags 与传空数组都保持旧的全局列表行为。
    expect((await bridge.searchItems()).total).toBe(4);
    expect((await bridge.searchItems({ tags: [] })).total).toBe(4);

    // 单个标签忽略大小写。
    const budget = await bridge.searchItems({ tags: ["budget"] });
    expect(budget.items.map((item) => item.id)).toEqual([created.item.id]);

    // 全部包含：两个标签都命中才返回；缺一个就是空结果。
    expect((await bridge.searchItems({ tags: ["BUDGET", "季度"] })).total).toBe(1);
    expect((await bridge.searchItems({ tags: ["budget", "入门"] })).total).toBe(0);

    // 标签与类别、关键词同时生效。
    expect(
      (await bridge.searchItems({ category: "笔记", tags: ["预算"] })).total,
    ).toBe(0);
    expect(
      (await bridge.searchItems({ query: "演示", tags: ["budget"] })).total,
    ).toBe(1);
  });

  it("listNarratives 返回显式内存叙事：最近更新在前、支持分页与副本", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    const all = await bridge.listNarratives();
    expect(all.map((narrative) => narrative.id)).toEqual([
      "mock-narrative-desktop-architecture",
      "mock-narrative-capture-flow",
    ]);
    expect(all[0].itemIds).toEqual(["mock-seed-tauri", "mock-seed-welcome"]);
    expect(all[0]).toMatchObject({
      status: "active",
      origin: "pipeline",
      algorithmVersion: 1,
      purposeKey: "architecture_review",
    });
    // 默认分页不裁剪演示数据，上限被夹到核心的 1–200。
    expect((await bridge.listNarratives({ limit: 500 })).length).toBe(2);
    expect((await bridge.listNarratives({ limit: 1 })).map((n) => n.id)).toEqual(
      ["mock-narrative-desktop-architecture"],
    );
    expect(
      (await bridge.listNarratives({ limit: 1, offset: 1 })).map((n) => n.id),
    ).toEqual(["mock-narrative-capture-flow"]);
    expect(await bridge.listNarratives({ offset: 10 })).toEqual([]);

    // 返回值是副本：改成员数组或标题都不能改到 Mock 内部状态。
    all[0].itemIds.push("外部修改");
    all[0].title = "被外部改写";
    const reloaded = await bridge.listNarratives();
    expect(reloaded[0].itemIds).toEqual([
      "mock-seed-tauri",
      "mock-seed-welcome",
    ]);
    expect(reloaded[0].title).toBe("桌面壳与信息管家的架构取舍");

    // seed=false 时没有条目也就没有演示叙事。
    const empty = new MockDesktopBridge({ seed: false, now: fixedNow });
    expect(await empty.listNarratives()).toEqual([]);
  });

  it("narrativesForItem 按成员过滤，未知条目与新建条目为空", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    expect(
      (await bridge.narrativesForItem("mock-seed-welcome")).map((n) => n.id),
    ).toEqual([
      "mock-narrative-desktop-architecture",
      "mock-narrative-capture-flow",
    ]);
    expect(
      (await bridge.narrativesForItem("mock-seed-tauri")).map((n) => n.id),
    ).toEqual(["mock-narrative-desktop-architecture"]);
    expect(
      (await bridge.narrativesForItem("mock-seed-checklist")).map((n) => n.id),
    ).toEqual(["mock-narrative-capture-flow"]);

    const created = await bridge.captureText({ text: "不属于任何叙事的新条目" });
    expect(await bridge.narrativesForItem(created.item.id)).toEqual([]);
  });

  it("relationsForItem 由共享分类与标签派生关联，未知条目为空", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    // welcome 与 checklist 共享分类「信息管理」；welcome 与 tauri 没有任何
    // 共享分类/标签，因此不构成关联。
    const relations = await bridge.relationsForItem("mock-seed-welcome");
    expect(relations).toEqual([
      {
        relationId: "mock-relation-mock-seed-welcome-mock-seed-checklist",
        otherItemId: "mock-seed-checklist",
        otherTitle: "信息收入检查清单",
        kind: "related_to",
        score: 0.4,
        sharedCategory: "信息管理",
        sharedTags: [],
        semanticSimilarity: null,
      },
    ]);
    expect(await bridge.relationsForItem("mock-seed-tauri")).toEqual([]);
    expect(await bridge.relationsForItem("missing-item")).toEqual([]);

    // 共享标签也算关联：给两个新条目同一标签（大小写不同），evidence 保留
    // 各自条目的写法。
    const first = await bridge.captureText({
      text: "关联派生演示甲",
      tags: ["Budget"],
    });
    const second = await bridge.captureText({
      text: "关联派生演示乙",
      tags: ["budget"],
    });
    const firstRelations = await bridge.relationsForItem(first.item.id);
    expect(firstRelations).toHaveLength(1);
    expect(firstRelations[0].otherItemId).toBe(second.item.id);
    expect(firstRelations[0].sharedCategory).toBe("笔记");
    expect(firstRelations[0].sharedTags).toEqual(["Budget"]);

    // 仅内存派生：删除对端后关联随之消失，不做持久化修补。
    await bridge.deleteItem(second.item.id);
    expect(await bridge.relationsForItem(first.item.id)).toEqual([]);
  });

  it("删除条目后叙事不留悬空成员，失去全部成员的叙事消失", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    await bridge.deleteItem("mock-seed-welcome");
    const afterFirst = await bridge.listNarratives();
    expect(afterFirst.map((narrative) => narrative.id)).toEqual([
      "mock-narrative-desktop-architecture",
      "mock-narrative-capture-flow",
    ]);
    expect(
      afterFirst.every(
        (narrative) => !narrative.itemIds.includes("mock-seed-welcome"),
      ),
    ).toBe(true);
    expect(afterFirst[0].itemIds).toEqual(["mock-seed-tauri"]);

    // 架构叙事失去最后一个成员后整条消失，不再出现在列表或条目详情里。
    await bridge.deleteItem("mock-seed-tauri");
    const afterSecond = await bridge.listNarratives();
    expect(afterSecond.map((narrative) => narrative.id)).toEqual([
      "mock-narrative-capture-flow",
    ]);
    expect(
      afterSecond.every(
        (narrative) =>
          !narrative.itemIds.includes("mock-seed-welcome") &&
          !narrative.itemIds.includes("mock-seed-tauri"),
      ),
    ).toBe(true);
    expect(
      (await bridge.narrativesForItem("mock-seed-welcome")).map((n) => n.id),
    ).toEqual([]);
    expect(
      (await bridge.narrativesForItem("mock-seed-checklist")).map((n) => n.id),
    ).toEqual(["mock-narrative-capture-flow"]);
  });

  it("seed=false 且无叙事时 narrativesForItem 返回空列表", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    await expect(
      bridge.narrativesForItem("mock-seed-welcome"),
    ).resolves.toEqual([]);
    await expect(bridge.narrativesForItem("missing-item")).resolves.toEqual([]);
    await expect(bridge.listNarratives()).resolves.toEqual([]);
    await expect(bridge.listCategories()).resolves.toEqual([]);
  });

  it("searchHybrid 匹配标题/正文/标签/分类，支持类别与标签过滤", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    const all = await bridge.searchHybrid({ query: "" });
    expect(all).toMatchObject({
      query: "",
      mode: "hybrid",
      count: 3,
      degraded: false,
      degradedReason: null,
    });
    // 最近更新在前，同一时间戳用 id 兜底。
    expect(all.hits.map((hit) => hit.itemId)).toEqual([
      "mock-seed-welcome",
      "mock-seed-tauri",
      "mock-seed-checklist",
    ]);

    // 大小写不敏感的标签命中：seed 里是 "Tauri"，用小写查也能命中。
    expect(
      (await bridge.searchHybrid({ query: "tauri" })).hits.map(
        (hit) => hit.itemId,
      ),
    ).toEqual(["mock-seed-tauri"]);
    // 分类也参与词面匹配（searchItems 不含分类，这里必须单独覆盖）。
    expect(
      (await bridge.searchHybrid({ query: "架构设计" })).hits.map(
        (hit) => hit.itemId,
      ),
    ).toEqual(["mock-seed-tauri"]);
    // 多个 token 是 AND：某个词不在同一条目里就不命中。
    expect((await bridge.searchHybrid({ query: "架构 检查" })).hits).toEqual([]);

    // 关键词 + 类别精确过滤 + 标签 AND 过滤同时生效。
    expect(
      (
        await bridge.searchHybrid({
          query: "信息",
          category: "信息管理",
          tags: ["入门"],
        })
      ).hits.map((hit) => hit.itemId),
    ).toEqual(["mock-seed-welcome"]);
    expect(
      (await bridge.searchHybrid({ query: "", tags: ["架构", "入门"] })).hits,
    ).toEqual([]);
    // 未知类别是空结果，不是全部条目。
    expect(
      await bridge.searchHybrid({ query: "", category: "不存在" }),
    ).toMatchObject({ count: 0, hits: [] });

    // 命中字段与条目一一对应，documentId/chunkId 只是稳定占位值。
    const welcomeHit = (await bridge.searchHybrid({ query: "入门" })).hits[0];
    expect(welcomeHit).toMatchObject({
      itemId: "mock-seed-welcome",
      documentId: "mock-seed-welcome",
      chunkId: "mock-seed-welcome#0",
      title: "欢迎使用信息流",
      primaryType: "note",
      category: "信息管理",
      tags: ["入门", "信息管家"],
      score: 1,
      updatedAt: "2026-01-02T02:22:05.000Z",
      sourceLocator: null,
      cloudPolicy: "local_only",
      securityLevel: "normal",
    });
    expect(welcomeHit.snippet.startsWith("先保存，再理解。")).toBe(true);
    expect(welcomeHit.snippet.length).toBeLessThanOrEqual(120);
    // 只有真实定位串才进 sourceLocator：文本条目为 null，url 条目用其 location。
    expect(
      (await bridge.searchHybrid({ query: "tauri" })).hits[0]?.sourceLocator,
    ).toBe("https://example.invalid/inflow/design");

    // 返回值是副本：改命中标签不会改到内存条目。
    welcomeHit.tags.push("外部修改");
    expect((await bridge.getItem("mock-seed-welcome"))?.tags).toEqual([
      "入门",
      "信息管家",
    ]);

    // vector 也走同一词面匹配（Mock 没有向量通道），mode 原样回显。
    const vector = await bridge.searchHybrid({ query: "tauri", mode: "vector" });
    expect(vector.mode).toBe("vector");
    expect(vector.count).toBe(1);

    // 未知模式明确报错，不把未知值当作可用检索。
    await expect(
      bridge.searchHybrid({ query: "", mode: "mystery" }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
    });
  });

  it("searchHybrid 的 limit 缺省 20、上限 100，越界被夹取而不是报错", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    for (let index = 0; index < 120; index += 1) {
      await bridge.captureText({ text: `批量条目 ${index}` });
    }

    expect((await bridge.searchHybrid({ query: "批量" })).count).toBe(20);
    expect((await bridge.searchHybrid({ query: "批量", limit: 1 })).count).toBe(
      1,
    );
    // Mock 不复刻核心的 validation_error(field=limit)：上下越界都夹取。
    expect((await bridge.searchHybrid({ query: "批量", limit: 0 })).count).toBe(
      1,
    );
    const capped = await bridge.searchHybrid({ query: "批量", limit: 500 });
    expect(capped.count).toBe(100);
    expect(capped.hits).toHaveLength(100);
  });

  it("semanticEntitySearch 从内存条目派生分类与标签，narrative 为空结果", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    const categories = await bridge.semanticEntitySearch({
      query: "",
      kind: "category",
    });
    expect(categories).toEqual({
      query: "",
      kind: "category",
      // 词面 Mock 如实标出身份，界面不会把这些分数当成真实嵌入结果。
      providerId: "mock",
      model: "mock-lexical",
      dimensions: 0,
      total: 2,
      hits: [
        {
          kind: "category",
          key: "信息管理",
          score: 1,
          title: "信息管理",
          summary: null,
          itemCount: 2,
        },
        {
          kind: "category",
          key: "架构设计",
          score: 1,
          title: "架构设计",
          summary: null,
          itemCount: 1,
        },
      ],
    });

    // 标签是大小写不敏感的子串匹配，只命中 "Tauri"；total 仍统计全部 label。
    const tags = await bridge.semanticEntitySearch({ query: "ta", kind: "tag" });
    expect(tags.hits.map((hit) => hit.key)).toEqual(["Tauri"]);
    expect(tags.total).toBe(6);
    expect(tags.hits[0]).toMatchObject({
      kind: "tag",
      score: 1,
      itemCount: 1,
    });

    // limit 只裁剪本页，total 是该 kind 下仍在用的 label 总数。
    const limited = await bridge.semanticEntitySearch({
      query: "",
      kind: "tag",
      limit: 1,
    });
    expect(limited.hits).toHaveLength(1);
    expect(limited.total).toBe(6);

    // Mock 不做叙事嵌入：narrative 明确返回空结果，不编造叙事命中。
    expect(
      await bridge.semanticEntitySearch({ query: "架构", kind: "narrative" }),
    ).toMatchObject({ kind: "narrative", total: 0, hits: [] });

    // itemCount 跟随条目变化：给欢迎条目补一个已有标签后计数 +1。
    await bridge.updateItem({
      itemId: "mock-seed-welcome",
      expectedRevision: 1,
      tags: ["入门", "信息管家", "架构"],
    });
    expect(
      (await bridge.semanticEntitySearch({ query: "架构", kind: "tag" })).hits,
    ).toEqual([
      {
        kind: "tag",
        key: "架构",
        score: 1,
        title: "架构",
        summary: null,
        itemCount: 2,
      },
    ]);

    // 删除唯一条目后 label 失去全部使用者，从命中与 total 一起消失。
    await bridge.deleteItem("mock-seed-checklist");
    const afterDelete = await bridge.semanticEntitySearch({
      query: "",
      kind: "tag",
    });
    expect(afterDelete.hits.map((hit) => hit.key)).not.toContain("检查清单");
    expect(afterDelete.total).toBe(4);

    await expect(
      bridge.semanticEntitySearch({ query: "", kind: "unknown" }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
    });

    const empty = new MockDesktopBridge({ seed: false, now: fixedNow });
    expect(
      await empty.semanticEntitySearch({ query: "", kind: "category" }),
    ).toMatchObject({ total: 0, hits: [] });
  });

  it("updateItem 只写出现的字段并 revision+1，冲突/缺条目/未知策略明确报错", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });
    const before = await bridge.getItem("mock-seed-tauri");
    expect(before).toMatchObject({
      title: "Tauri 2 桌面壳的职责边界",
      category: "架构设计",
      tags: ["架构", "Tauri"],
      revision: 2,
    });

    const updated = await bridge.updateItem({
      itemId: "mock-seed-tauri",
      expectedRevision: 2,
      title: "Tauri 2 桌面壳的边界",
    });
    expect(updated).toMatchObject({
      id: "mock-seed-tauri",
      title: "Tauri 2 桌面壳的边界",
      // 未出现的字段保持原值，不被清空。
      category: "架构设计",
      tags: ["架构", "Tauri"],
      content: before?.content,
      cloudPolicy: "local_only",
      revision: 3,
      createdAt: before?.createdAt,
      updatedAt: "2026-01-02T03:04:05.000Z",
    });
    // 返回的是副本：改返回值不会改到内存条目。
    updated.tags.push("外部修改");
    expect((await bridge.getItem("mock-seed-tauri"))?.tags).toEqual([
      "架构",
      "Tauri",
    ]);
    // 写后读回同步到列表与检索。
    expect(
      (await bridge.searchItems({ query: "桌面壳的边界" })).items.map(
        (item) => item.id,
      ),
    ).toEqual(["mock-seed-tauri"]);

    // `summary` 在核心是存储元数据，桌面 LibraryItem 不含该字段：接受但不回显。
    const withSummary = await bridge.updateItem({
      itemId: "mock-seed-welcome",
      expectedRevision: 1,
      summary: "一行摘要",
    });
    expect(withSummary).not.toHaveProperty("summary");
    expect(withSummary.revision).toBe(2);

    const edited = await bridge.updateItem({
      itemId: "mock-seed-tauri",
      expectedRevision: 3,
      category: "桌面架构",
      tags: ["架构", "Tauri", "桌面"],
      cloudPolicy: "cloud_allowed",
    });
    expect(edited).toMatchObject({
      title: "Tauri 2 桌面壳的边界",
      category: "桌面架构",
      tags: ["架构", "Tauri", "桌面"],
      cloudPolicy: "cloud_allowed",
      revision: 4,
    });
    // 分类计数与实体检索由同一份 items 派生，立即反映新分类。
    expect((await bridge.listCategories()).map((entry) => entry.name)).toContain(
      "桌面架构",
    );
    expect(
      (
        await bridge.semanticEntitySearch({ query: "桌面", kind: "category" })
      ).hits.map((hit) => hit.key),
    ).toEqual(["桌面架构"]);

    // 过期 revision 在写入前拒绝：一个字段都不改。
    await expect(
      bridge.updateItem({
        itemId: "mock-seed-tauri",
        expectedRevision: 3,
        title: "过期写入",
      }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "revision_conflict",
    });
    expect((await bridge.getItem("mock-seed-tauri"))?.title).toBe(
      "Tauri 2 桌面壳的边界",
    );

    // 未知内容策略是校验失败，同样不落库。
    await expect(
      bridge.updateItem({
        itemId: "mock-seed-tauri",
        expectedRevision: 4,
        cloudPolicy: "secret",
      }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
    });
    expect((await bridge.getItem("mock-seed-tauri"))?.cloudPolicy).toBe(
      "cloud_allowed",
    );

    await expect(
      bridge.updateItem({
        itemId: "missing-item",
        expectedRevision: 1,
        title: "无处可写",
      }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "item_not_found",
      message: "条目不存在或已被删除。",
    });

    // 已删除条目与不存在条目一样报 item_not_found。
    await bridge.deleteItem("mock-seed-tauri");
    await expect(
      bridge.updateItem({
        itemId: "mock-seed-tauri",
        expectedRevision: 5,
        title: "已删除",
      }),
    ).rejects.toMatchObject({ code: "item_not_found" });
  });

  it("captureSecret 把描述当普通条目，明文只由 revealSecret 返回", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const captured = await bridge.captureSecret({
      description: "  工作邮箱密码：登录邮件系统。  ",
      secret: " Zx9Qv2Lm7T0p ",
      title: "邮箱密码",
    });

    expect(captured.jobId).toBeNull();
    expect(captured.item).toMatchObject({
      title: "邮箱密码",
      primaryType: "note",
      content: "工作邮箱密码：登录邮件系统。",
      category: "笔记",
      hasSecret: true,
      securityLevel: "normal",
      cloudPolicy: "cloud_allowed",
      saveMode: "inline",
      revision: 1,
    });
    // 返回 DTO 里没有明文：只有保险箱（内存 Map）持有它。
    expect(JSON.stringify(captured)).not.toContain("Zx9Qv2Lm7T0p");

    // 描述和普通条目一样进入列表/搜索，条目只带锁标记。
    expect((await bridge.searchItems()).items.map((item) => item.id)).toEqual([
      captured.item.id,
    ]);
    expect((await bridge.searchItems({ query: "邮箱" })).total).toBe(1);
    expect((await bridge.getItem(captured.item.id))?.hasSecret).toBe(true);
    // 普通收入不带密码。
    const plain = await bridge.captureText({ text: "普通正文" });
    expect(plain.item.hasSecret).toBe(false);

    // 明文按条目 id 取回，保留调用方的原始字节（不 trim）。
    expect(await bridge.revealSecret(captured.item.id)).toEqual({
      secret: " Zx9Qv2Lm7T0p ",
    });

    // 输入校验与稳定码：空描述/空密码、secret 级别、未知条目。
    await expect(
      bridge.captureSecret({ description: "   ", secret: "x" }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.captureSecret({ description: "有描述", secret: "   " }),
    ).rejects.toMatchObject({ code: "invalid_input" });
    await expect(
      bridge.captureSecret({
        description: "有描述",
        secret: "x",
        securityLevel: "secret",
      }),
    ).rejects.toMatchObject({ code: "secret_not_supported" });
    await expect(bridge.revealSecret("missing-item")).rejects.toMatchObject({
      code: "item_not_found",
    });
    // 没有密码的普通条目：稳定码 + 可读原因，不返回空串冒充成功。
    await expect(bridge.revealSecret(plain.item.id)).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "secret_store_error",
      details: { reason: "no_secret" },
    });
  });

  it("updateSecret 只前移描述 revision，只换密钥不动 revision 与时间戳", async () => {
    // 可变时钟：密钥变更不该刷新 updatedAt，描述变更才刷新。
    let clock = new Date("2026-01-02T03:04:05.000Z");
    const bridge = new MockDesktopBridge({ seed: false, now: () => clock });
    const captured = await bridge.captureSecret({
      description: "旧描述",
      secret: "old-secret",
      title: "邮箱密码",
    });
    const itemId = captured.item.id;
    clock = new Date("2026-01-02T04:05:06.000Z");

    // 只换密钥：条目 revision / updatedAt 都不动（正文没变）。
    const rotated = await bridge.updateSecret({
      itemId,
      expectedRevision: 1,
      secret: "new-secret",
    });
    expect(rotated).toMatchObject({
      id: itemId,
      title: "邮箱密码",
      content: "旧描述",
      hasSecret: true,
      revision: 1,
      updatedAt: "2026-01-02T03:04:05.000Z",
    });
    expect(await bridge.revealSecret(itemId)).toEqual({ secret: "new-secret" });

    // 改描述：revision 前移、正文与 updatedAt 更新，密钥保留。
    clock = new Date("2026-01-02T05:06:07.000Z");
    const rewritten = await bridge.updateSecret({
      itemId,
      expectedRevision: 1,
      description: "新描述",
    });
    expect(rewritten).toMatchObject({
      content: "新描述",
      hasSecret: true,
      revision: 2,
      updatedAt: "2026-01-02T05:06:07.000Z",
    });
    expect(await bridge.revealSecret(itemId)).toEqual({ secret: "new-secret" });
    expect((await bridge.searchItems({ query: "新描述" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "旧描述" })).total).toBe(0);

    // 过期 revision、空 patch、缺失条目都保留稳定码且不写任何字段。
    await expect(
      bridge.updateSecret({ itemId, expectedRevision: 1, secret: "stale" }),
    ).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "revision_conflict",
    });
    expect(await bridge.revealSecret(itemId)).toEqual({ secret: "new-secret" });
    await expect(
      bridge.updateSecret({ itemId, expectedRevision: 2 }),
    ).rejects.toMatchObject({ code: "validation_error" });
    await expect(
      bridge.updateSecret({ itemId: "missing-item", expectedRevision: 1, secret: "x" }),
    ).rejects.toMatchObject({ code: "item_not_found" });
  });

  it("记忆设置只存在内存：空补丁报错，保存后版本号前移且不再是默认值", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    const initial = await bridge.getMemorySettings();
    expect(initial).toEqual({
      demandCollectionEnabled: true,
      storeQueryText: false,
      sessionPreferenceCandidates: false,
      settingsRevision: 1,
      defaults: true,
    });
    // 返回副本：改返回值不影响下一次读取。
    initial.storeQueryText = true;
    expect((await bridge.getMemorySettings()).storeQueryText).toBe(false);

    await expect(bridge.updateMemorySettings({})).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "validation_error",
      details: { field: "settings" },
    });

    const updated = await bridge.updateMemorySettings({
      sessionPreferenceCandidates: true,
    });
    expect(updated).toEqual({
      demandCollectionEnabled: true,
      storeQueryText: false,
      sessionPreferenceCandidates: true,
      settingsRevision: 2,
      defaults: false,
    });
  });

  it("记忆条目列表分页、详情读出正文，反馈推进版本并校验版本冲突", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });
    // 预览有一页演示条目，列表不含正文。
    const page = await bridge.memoryFind({ limit: 2 });
    expect(page.count).toBe(2);
    expect(page.limit).toBe(2);
    const cursor = page.cursor;
    expect(cursor).not.toBeNull();
    expect(page.entries[0]).not.toHaveProperty("content");

    const second = await bridge.memoryFind({ limit: 2, cursor: cursor ?? undefined });
    expect(second.entries).toHaveLength(1);
    expect(second.cursor).toBeNull();

    await expect(bridge.memoryFind({ limit: 0 })).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "limit" },
    });
    await expect(bridge.memoryFind({ limit: 101 })).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "limit" },
    });
    await expect(
      bridge.memoryFind({ cursor: "unknown-cursor" }),
    ).rejects.toMatchObject({ code: "memory_cursor_expired" });

    const detail = await bridge.memoryRead(page.entries[1].ref);
    expect(detail.entry.entryId).toBe(page.entries[1].entryId);
    expect(detail.current).toBe(true);
    expect(detail.content.length).toBeGreaterThan(0);
    expect(detail.entry).not.toHaveProperty("content");
    // 演示正文本就很短：一页读完时 nextOffset 为 null。
    expect(detail.nextOffset).toBeNull();
    // 显式 offset 按码点切页；读完仍报 null。
    const offsetDetail = await bridge.memoryRead(page.entries[1].ref, 5);
    expect(offsetDetail.content).toBe(
      Array.from(detail.content).slice(5).join(""),
    );
    expect(offsetDetail.nextOffset).toBeNull();

    const confirmed = await bridge.memoryFeedback({
      entryId: page.entries[1].entryId,
      action: "confirm",
      expectedRevision: 1,
    });
    expect(confirmed).toMatchObject({
      status: "active",
      userConfirmed: true,
      revision: 2,
    });
    expect(confirmed.ref).not.toBe(page.entries[1].ref);
    // Mock 不保留历史版本：只有当前版本的引用可读，新引用指向新版本。
    expect((await bridge.memoryRead(confirmed.ref)).entry.revision).toBe(2);
    await expect(
      bridge.memoryFeedback({
        entryId: page.entries[1].entryId,
        action: "confirm",
        expectedRevision: 1,
      }),
    ).rejects.toMatchObject({ code: "memory_revision_conflict" });
    await expect(
      bridge.memoryFeedback({
        entryId: "missing-entry",
        action: "confirm",
        expectedRevision: 1,
      }),
    ).rejects.toMatchObject({ code: "memory_not_found" });
    await expect(
      bridge.memoryFeedback({
        entryId: page.entries[1].entryId,
        action: "bogus",
        expectedRevision: 2,
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "action" },
    });
  });

  it("Agent 写授权按核心白名单校验但 Mock 仍然只读", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    // 缺省与空数组都是只读，照常回答。
    const plain = await bridge.agentAsk({ question: "总结" });
    expect(plain.sessionId).toBeTruthy();
    const empty = await bridge.agentAsk({ question: "总结", confirmedTools: [] });
    expect(empty.sessionId).toBeTruthy();
    const started = await bridge.agentStart({
      question: "总结",
      confirmedTools: ["info_capture", " info_capture "],
    });
    expect(started.runId).toBeTruthy();

    // 未知名字、空名与超过 4 个都按 core 的稳定错误处理。
    for (const confirmedTools of [
      ["info_search"],
      [""],
      ["info_capture", "info_update", "memory_upsert", "memory_feedback", "info_capture"],
    ]) {
      await expect(
        bridge.agentAsk({ question: "总结", confirmedTools }),
      ).rejects.toMatchObject({
        name: "DesktopBridgeError",
        code: "validation_error",
        details: { field: "confirmed_tools" },
      });
    }
    await expect(
      bridge.agentStart({
        question: "总结",
        confirmedTools: ["bogus"],
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "confirmed_tools" },
    });

    // 校验通过也不会写入：Mock 没有真实代理或记忆写入链路。
    const result = await bridge.agentAsk({
      question: "总结",
      confirmedTools: ["memory_upsert"],
    });
    expect(result.status).toBeDefined();
  });

  it("清除行为历史走两步一次性令牌，令牌只在内存且不能重放", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });

    await expect(
      bridge.memoryRequestConfirmation({ operation: "memory_unknown" }),
    ).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "operation" },
    });

    const issued = await bridge.memoryRequestConfirmation({
      operation: "memory_clear_behavior_history",
    });
    expect(issued.operation).toBe("memory_clear_behavior_history");
    expect(issued.token).toMatch(/^mock-token-/);

    // 别的操作签发的令牌不能清除历史。
    const other = await bridge.memoryRequestConfirmation({
      operation: "memory_forget",
      targetId: "entry-1",
    });
    await expect(
      bridge.memoryClearBehaviorHistory({ confirmationToken: other.token }),
    ).rejects.toMatchObject({ code: "memory_confirmation_required" });

    const cleared = await bridge.memoryClearBehaviorHistory({
      confirmationToken: issued.token,
    });
    expect(cleared.occurredAt).toBe("2026-01-02T03:04:05.000Z");
    expect(cleared.keptEntries).toBe((await bridge.memoryFind()).count);
    expect(cleared.clearedEvents).toBe(0);
    expect(cleared.clearedDerivedDemands).toBe(0);

    await expect(
      bridge.memoryClearBehaviorHistory({ confirmationToken: issued.token }),
    ).rejects.toMatchObject({ code: "memory_confirmation_required" });
  });

  it("搜索历史支持即时点击 10 分钟去重、置顶排序、级联删除独占会话与清空", async () => {
    let clock = new Date("2026-12-05T10:00:00.000Z");
    const bridge = new MockDesktopBridge({ seed: true, now: () => clock });

    const firstClick = await bridge.recordSearchHistory({
      query: "Tauri",
      searchMode: "hybrid",
      clickedItemId: "mock-seed-tauri",
      resultCount: 1,
    });
    expect(firstClick.kind).toBe("instant_click");

    // 5 分钟内同查询、同检索模式与相同筛选条件去重合并
    clock = new Date("2026-12-05T10:05:00.000Z");
    const merged = await bridge.recordSearchHistory({
      query: "Tauri",
      searchMode: "hybrid",
      clickedItemId: "mock-seed-tauri",
      resultCount: 2,
    });
    expect(merged.id).toBe(firstClick.id);
    expect(merged.resultCount).toBe(2);

    // Agent 提交记入历史并携带 sessionId
    clock = new Date("2026-12-05T10:06:00.000Z");
    const started = await bridge.agentStart({
      question: "对比架构设计图表",
      searchContext: {
        liveHitItemIds: ["mock-seed-tauri"],
        searchMode: "hybrid",
      },
    });
    const page1 = await bridge.listSearchHistory();
    expect(page1.total).toBe(2);
    expect(page1.entries[0].kind).toBe("agent");
    expect(page1.entries[0].sessionId).toBe(started.sessionId);

    // 置顶旧条目后排到首位
    await bridge.pinSearchHistory({ id: firstClick.id, pinned: true });
    const pinnedList = await bridge.listSearchHistory();
    expect(pinnedList.entries[0].id).toBe(firstClick.id);
    expect(pinnedList.entries[0].pinned).toBe(true);

    // 清空（保留置顶）会移除未置顶的 Agent 历史并清理其独占会话
    const cleared = await bridge.clearSearchHistory({ includePinned: false });
    expect(cleared.clearedCount).toBe(1);
    expect((await bridge.listSearchHistory()).entries.map((e) => e.id)).toEqual([
      firstClick.id,
    ]);
    await expect(bridge.getAgentSession(started.sessionId)).rejects.toMatchObject({
      code: "not_found",
    });

    // 删除剩余置顶历史
    expect(await bridge.deleteSearchHistory(firstClick.id)).toEqual({
      deletedId: firstClick.id,
    });
    expect((await bridge.listSearchHistory()).total).toBe(0);
  });

  it("同一轮先点击本地结果再提交 Agent 只保留一条并继承点击与置顶", async () => {
    let clock = new Date("2026-12-05T10:00:00.000Z");
    const bridge = new MockDesktopBridge({ seed: true, now: () => clock });
    const clicked = await bridge.recordSearchHistory({
      query: "Tauri",
      searchMode: "hybrid",
      clickedItemId: "mock-seed-tauri",
      resultCount: 2,
    });
    await bridge.pinSearchHistory({ id: clicked.id, pinned: true });

    clock = new Date("2026-12-05T10:05:00.000Z");
    const started = await bridge.agentStart({
      question: "  Tauri  ",
      sessionId: "session-same-round",
      searchContext: {
        liveHitItemIds: ["mock-seed-tauri"],
        searchMode: "hybrid",
      },
    });

    const adoptedPage = await bridge.listSearchHistory();
    expect(adoptedPage.total).toBe(1);
    expect(adoptedPage.entries[0]).toMatchObject({
      id: clicked.id,
      kind: "agent",
      sessionId: started.sessionId,
      clickedItemId: "mock-seed-tauri",
      pinned: true,
      createdAt: clicked.createdAt,
    });

    clock = new Date("2026-12-05T10:06:00.000Z");
    const clickedAgain = await bridge.recordSearchHistory({
      query: "Tauri",
      searchMode: "hybrid",
      clickedItemId: "mock-seed-tauri",
      resultCount: 3,
    });
    expect(clickedAgain).toMatchObject({
      id: clicked.id,
      kind: "agent",
      sessionId: started.sessionId,
      clickedItemId: "mock-seed-tauri",
      resultCount: 3,
    });
    expect((await bridge.listSearchHistory()).total).toBe(1);
  });

  it("同一轮先提交 Agent 再点击本地结果仍保留会话且不同 Agent 会话不互并", async () => {
    let clock = new Date("2026-12-05T10:00:00.000Z");
    const bridge = new MockDesktopBridge({ seed: true, now: () => clock });
    const firstAgent = await bridge.agentStart({
      question: "Tauri",
      sessionId: "session-first",
      searchContext: {
        liveHitItemIds: ["mock-seed-tauri"],
        searchMode: "hybrid",
      },
    });
    const agentPage = await bridge.listSearchHistory();
    const agentEntry = agentPage.entries[0];

    clock = new Date("2026-12-05T10:03:00.000Z");
    const mergedClick = await bridge.recordSearchHistory({
      query: "Tauri",
      searchMode: "hybrid",
      clickedItemId: "mock-seed-tauri",
      resultCount: 4,
    });
    expect(mergedClick).toMatchObject({
      id: agentEntry.id,
      kind: "agent",
      sessionId: firstAgent.sessionId,
      clickedItemId: "mock-seed-tauri",
      createdAt: agentEntry.createdAt,
    });
    expect((await bridge.listSearchHistory()).total).toBe(1);

    clock = new Date("2026-12-05T10:04:00.000Z");
    const secondAgent = await bridge.agentStart({
      question: "Tauri",
      sessionId: "session-second",
      searchContext: {
        liveHitItemIds: ["mock-seed-tauri"],
        searchMode: "hybrid",
      },
    });
    const separatePage = await bridge.listSearchHistory();
    expect(separatePage.total).toBe(2);
    expect(separatePage.entries.map((entry) => entry.sessionId).sort()).toEqual(
      [firstAgent.sessionId, secondAgent.sessionId].sort(),
    );
  });

  it("captureSecret 不硬编码标签，允许描述配置云策略且 private+cloud_allowed 仍被拒绝", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const captured = await bridge.captureSecret({
      description: "npm 恢复code",
      title: "npm 恢复code",
      secret: "K8mP4wQ2xR7v",
    });

    expect(captured.item.tags).toEqual([]);
    expect(captured.item.securityLevel).toBe("normal");
    expect(captured.item.cloudPolicy).toBe("cloud_allowed");

    // 显式选择仅本地处理描述。
    const localOnly = await bridge.captureSecret({
      description: "本地密码描述",
      secret: "LocalOnly-9x7q",
      cloudPolicy: "local_only",
    });
    expect(localOnly.item.securityLevel).toBe("normal");
    expect(localOnly.item.cloudPolicy).toBe("local_only");

    // 显式 private + cloud_allowed 仍被拒绝。
    await expect(
      bridge.captureSecret({
        description: "私密描述",
        secret: "Private-9x7q",
        securityLevel: "private",
        cloudPolicy: "cloud_allowed",
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "cloud_policy", reason: "private_requires_local_only" },
    });

    // 流水线或用户补充分类/标签后，可按分类与标签命中，明文永不可检索。
    await bridge.updateItem({
      itemId: captured.item.id,
      expectedRevision: captured.item.revision,
      category: "安全凭证",
      tags: ["密码", "恢复码"],
    });
    expect(
      (await bridge.searchHybrid({ query: "密码" })).hits.map((hit) => hit.itemId),
    ).toContain(captured.item.id);
    expect(
      (await bridge.searchHybrid({ query: "npm 密码" })).hits.map(
        (hit) => hit.itemId,
      ),
    ).toContain(captured.item.id);
    expect(
      (await bridge.searchHybrid({ query: "K8mP4wQ2xR7v" })).hits,
    ).toEqual([]);
  });

  it("reanalyzeItem 按条目类型返回对应任务类型，缺失条目抛 item_not_found", async () => {
    const bridge = new MockDesktopBridge({ seed: true, now: fixedNow });
    const textCapture = await bridge.captureText({
      text: "需要重新分析的笔记正文",
      title: "待分析笔记",
    });

    const textResult = await bridge.reanalyzeItem(textCapture.item.id);
    expect(textResult.item.id).toBe(textCapture.item.id);
    expect(textResult.jobType).toBe("process_pipeline");
    expect(textResult.alreadyActive).toBe(false);
    expect(textResult.jobId).toBeTruthy();

    const folderCapture = await bridge.captureFolder("E:\\Demo\\ReanalyzeDir");
    const folderResult = await bridge.reanalyzeItem(folderCapture.item.id);
    expect(folderResult.jobType).toBe("analyze_folder");
    expect(folderResult.alreadyActive).toBe(false);

    await expect(bridge.reanalyzeItem("missing-item")).rejects.toMatchObject({
      code: "item_not_found",
    });

    // 若库中原有纯单链接普通笔记，重新分析时就地升级为 webpage 且不生成第二条重复条目。
    const mockBridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const linkOnly = await mockBridge.captureText({
      text: "example.com/in-place",
    });
    const beforeList = await mockBridge.searchItems({ limit: 20 });
    expect(beforeList.total).toBe(1);

    // 人为回退成带 linkedWebpages 的旧笔记以覆盖原地升级场景。
    const internalItems = (
      mockBridge as unknown as { items: Array<Record<string, unknown>> }
    ).items;
    internalItems[0] = {
      ...beforeList.items[0],
      primaryType: "note",
      format: "text",
      content: "example.com/in-place",
      source: { kind: "text", label: "手动输入" },
      linkedWebpages: [
        {
          itemId: "child-dup",
          url: "https://example.com/in-place",
          title: "example.com/in-place",
          fetched: false,
        },
      ],
    };

    const promoted = await mockBridge.reanalyzeItem(linkOnly.item.id);
    expect(promoted.jobType).toBe("fetch_webpage");
    expect(promoted.item.id).toBe(linkOnly.item.id);
    expect(promoted.item.primaryType).toBe("webpage");
    expect(promoted.item.source.kind).toBe("url");
    expect(promoted.item.source.location).toBe("https://example.com/in-place");
    expect(promoted.item.linkedWebpages).toBeUndefined();

    const afterList = await mockBridge.searchItems({ limit: 20 });
    expect(afterList.total).toBe(1);
    expect(afterList.items[0].primaryType).toBe("webpage");
  });

  it("listFolderEntries 在全快照搜索里匹配名称、相对路径与摘要，并遵守 limit", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const folder = await bridge.captureFolder("E:\\Demo\\ExpandableFolder");

    const byName = await bridge.listFolderEntries({
      itemId: folder.item.id,
      search: "readme",
      limit: 12,
      sort: "importance",
    });
    expect(byName.entries.map((entry) => entry.name)).toEqual(["README.md"]);

    const byPath = await bridge.listFolderEntries({
      itemId: folder.item.id,
      search: "docs/design",
      limit: 12,
      sort: "importance",
    });
    expect(byPath.entries.map((entry) => entry.name)).toEqual(["design.md"]);

    // 摘要命中：关键词只出现在 excerpt 里，名称与相对路径都不含「架构设计」。
    const byExcerpt = await bridge.listFolderEntries({
      itemId: folder.item.id,
      search: "架构设计",
      limit: 12,
      sort: "importance",
    });
    expect(byExcerpt.total).toBe(1);
    expect(byExcerpt.entries.map((entry) => entry.name)).toEqual([
      "design.md",
    ]);

    // 文件夹条目从不包含密码明文：Mock 快照里没有任何 secret 字段可供检索。
    expect(
      (
        await bridge.listFolderEntries({
          itemId: folder.item.id,
          search: "本地加密密码明文",
          limit: 12,
        })
      ).entries,
    ).toEqual([]);

    const limited = await bridge.listFolderEntries({
      itemId: folder.item.id,
      limit: 2,
      sort: "importance",
    });
    expect(limited.total).toBe(4);
    expect(limited.entries).toHaveLength(2);
  });

  it("captureText 默认普通条目允许云端、支持显式 local_only，private 强制本地", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    const normalDefault = await bridge.captureText({ text: "默认允许云端" });
    expect(normalDefault.item.securityLevel).toBe("normal");
    expect(normalDefault.item.cloudPolicy).toBe("cloud_allowed");

    const explicitLocal = await bridge.captureText({
      text: "显式本地处理",
      cloudPolicy: "local_only",
    });
    expect(explicitLocal.item.cloudPolicy).toBe("local_only");

    const privateDefault = await bridge.captureText({
      text: "私密默认本地",
      securityLevel: "private",
    });
    expect(privateDefault.item.securityLevel).toBe("private");
    expect(privateDefault.item.cloudPolicy).toBe("local_only");

    await expect(
      bridge.captureText({
        text: "私密拒绝云端",
        securityLevel: "private",
        cloudPolicy: "cloud_allowed",
      }),
    ).rejects.toMatchObject({
      code: "validation_error",
      details: { field: "cloud_policy", reason: "private_requires_local_only" },
    });
  });

  it("开机自动启动设置默认开启并在内存中切换且保持 registered=false", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    expect(await bridge.getAutostartSettings()).toEqual({
      enabled: true,
      registered: false,
      supported: true,
      errorMessage: null,
    });

    expect(await bridge.updateAutostartSettings({ enabled: false })).toEqual({
      enabled: false,
      registered: false,
      supported: true,
      errorMessage: null,
    });

    expect(await bridge.getAutostartSettings()).toEqual({
      enabled: false,
      registered: false,
      supported: true,
      errorMessage: null,
    });
  });

  it("语言设置支持读写、部分更新并拒绝空补丁", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    expect(await bridge.getLocaleSettings()).toEqual({
      preference: "system",
      resolved: "zh-CN",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });

    expect(
      await bridge.updateLocaleSettings({ preference: "en" }),
    ).toEqual({
      preference: "en",
      resolved: "en",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });

    expect(
      await bridge.updateLocaleSettings({ aiOutputLanguage: "follow_ui" }),
    ).toEqual({
      preference: "en",
      resolved: "en",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_ui",
    });

    await expect(bridge.updateLocaleSettings({})).rejects.toMatchObject({
      code: "validation_error",
    });
  });

  it("更新设置支持渠道切换与镜像 HTTPS 校验，开发预览模式拒绝应用内下载安装", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    const initial = await bridge.getUpdateSettings();
    expect(initial.channel).toBe("stable");
    expect(initial.autoCheck).toBe(true);

    const updated = await bridge.updateUpdateSettings({
      channel: "prerelease",
      mirrorPrefix: "https://ghproxy.example/",
    });
    expect(updated.channel).toBe("prerelease");
    expect(updated.mirrorPrefix).toBe("https://ghproxy.example");

    await expect(
      bridge.updateUpdateSettings({ mirrorPrefix: "http://insecure.example" }),
    ).rejects.toMatchObject({ code: "validation_error" });

    const checked = await bridge.checkForUpdates(true);
    expect(checked.state).toBe("up_to_date");
    expect(checked.channel).toBe("prerelease");

    await expect(bridge.downloadUpdate()).rejects.toMatchObject({
      code: "unsupported_operation",
    });
    await expect(bridge.installUpdateAndRestart()).rejects.toMatchObject({
      code: "unsupported_operation",
    });
    await expect(
      bridge.openUpdateReleasePage("https://evil.example/release"),
    ).rejects.toMatchObject({ code: "security_violation" });
  });
});

