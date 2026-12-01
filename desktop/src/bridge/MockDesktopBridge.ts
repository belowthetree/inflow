import { DesktopBridgeError } from "./DesktopBridge";
import type { DesktopBridge } from "./DesktopBridge";
import type {
  AgentAskInput,
  AgentAskResult,
  AgentCancelResult,
  AgentRunPage,
  AgentRunStarted,
  AgentSessionDetail,
  AgentSessionList,
  AgentSessionMessage,
  AgentStartInput,
  AgentStreamEvent,
  BackgroundJob,
  CaptureFileResult,
  CaptureTextInput,
  CaptureTextResult,
  DeleteItemResult,
  DesktopBridgeInfo,
  JobCounts,
  JobDetails,
  JobStatus,
  LibraryItem,
  ApiKeySource,
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderInput,
  ModelProviderKeyInput,
  ModelProviderKind,
  ModelProvidersPatch,
  ModelSettings,
  NarrativeSummary,
  ParsingSettings,
  ParsingStatus,
  PipelineModelInput,
  PipelineModelOption,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
  PipelineStageDefinition,
  SearchItemsResult,
  StorageSettings,
  WhisperDownloadCancelResult,
  WhisperDownloadProgress,
  WhisperModelStatus,
} from "./types";
import {
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
  DEFAULT_WHISPER_MODEL_STATUS,
} from "./types";

export interface MockDesktopBridgeOptions {
  /** 是否注入演示条目。测试通常关闭，开发预览默认开启。 */
  seed?: boolean;
  /** 模拟本地核心的异步延迟，便于观察加载状态。 */
  latencyMs?: number;
  /** Mock 模式没有真实窗口管理，由页面注入“打开主窗口”的行为。 */
  onOpenMainWindow?: () => void;
  /** 用于测试或多实例场景的固定起始时间。 */
  now?: () => Date;
  /** 是否预置演示提供商。测试空状态时关闭。 */
  seedProviders?: boolean;
}

/**
 * 浏览器预览专用的文本收入输入。
 *
 * 真实桥接契约是 generated 的 `CaptureTextInput`；`tags` 只是 Mock 为了演示
 * 标签渲染保留的预览字段，核心由本地分类生成标签，因此它绝不进入 wire DTO。
 */
type MockCaptureTextInput = CaptureTextInput & { tags?: string[] };

const MAX_TITLE_LENGTH = 42;
const DEFAULT_SEARCH_LIMIT = 50;

/** 浏览器预览的演示模型目录：不联网，也不代表提供商真实列表。 */
const MOCK_MODEL_CATALOG: Record<ModelProviderKind, string[]> = {
  opencode_go: ["deepseek-v4.1-flash", "kimi-k3", "glm-5.3"],
  openai_compatible: ["gpt-4.1-mini", "gpt-4o", "text-embedding-3-small"],
  ollama: ["qwen2.5:7b", "llama3.2:3b", "bge-m3"],
};

/**
 * 浏览器预览的流水线工序定义。
 *
 * 与核心 `PipelineRegistry::builtin` 的三个内置工序保持同一 id、ordinal 与
 * 选项 key/kind/default/min/max；这里只是核心的 Mock 替身，界面仍只读
 * definitions 渲染，不复制核心业务默认值。导出给测试桩复用同一份定义。
 */
export const MOCK_PIPELINE_STAGE_DEFINITIONS: PipelineStageDefinition[] = [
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
        kind: "integer",
        default: 8,
        min: 0,
        max: 12,
      },
      {
        key: "allow_cloud",
        label: "允许云端模型",
        description: "仅当条目也允许云端处理时生效。",
        kind: "boolean",
        default: false,
        min: null,
        max: null,
      },
    ],
  },
  {
    id: "relation_build",
    name: "动态关联",
    description: "按共享分类与关键词标签重建当前信息的关联和证据。",
    ordinal: 20,
    options: [
      {
        key: "min_score",
        label: "最低关联分数",
        description: "相同分类计 0.4，每个共享标签增加 0.3。",
        kind: "number",
        default: 0.4,
        min: 0,
        max: 1,
      },
      {
        key: "max_candidates",
        label: "候选数量上限",
        description: "每次重建最多保留的高分关联数量。",
        kind: "integer",
        default: 50,
        min: 1,
        max: 200,
      },
    ],
  },
  {
    id: "narrative_update",
    name: "叙事更新",
    description: "列举关联信息的多个可能用途，并更新多对多叙事索引。",
    ordinal: 30,
    options: [
      {
        key: "max_narratives",
        label: "叙事数量上限",
        description: "一个关联组件单次最多更新的叙事数量。",
        kind: "integer",
        default: 4,
        min: 1,
        max: 8,
      },
      {
        key: "max_items",
        label: "叙事信息上限",
        description: "发送给模型和单个叙事允许引用的最大信息数。",
        kind: "integer",
        default: 12,
        min: 2,
        max: 50,
      },
      {
        key: "allow_cloud",
        label: "允许云端模型",
        description: "目标与每条参考信息都必须独立允许云端处理。",
        kind: "boolean",
        default: false,
        min: null,
        max: null,
      },
    ],
  },
];

interface MockAgentRun {
  sessionId: string;
  events: AgentStreamEvent[];
  result: AgentAskResult;
  done: boolean;
  cancelled: boolean;
  servedText: string;
  assistantSaved: boolean;
}

/**
 * 纯内存桥接实现，用于前端独立运行和自动化测试。
 *
 * 重要：它不会写磁盘、不会发 IPC、也不会共享给其他窗口。
 * 刷新页面后数据即丢失；界面必须通过 info.persistence=false 明确提示。
 */
export class MockDesktopBridge implements DesktopBridge {
  readonly info: DesktopBridgeInfo = {
    runtime: "mock",
    bridgeName: "MockDesktopBridge",
    storage: "memory",
    persistence: false,
    description:
      "条目、Agent 演示回答与设置均只使用当前实例的内存 Mock，不会写入磁盘或连接真实服务；刷新页面或重启应用后内容会丢失。",
  };

  private items: LibraryItem[] = [];
  private parsingSettings: ParsingSettings = { ...DEFAULT_PARSING_SETTINGS };
  private pipelineSettings: PipelineSettings = defaultPipelineSettings();
  private whisperStatus: WhisperModelStatus = { ...DEFAULT_WHISPER_MODEL_STATUS };
  private providers: ModelProviderInput[] = [];
  private activeProvider = "";
  /** 流水线专用模型的原始选择；读取时再按当前选项过滤，失效即 selected=null。 */
  private pipelineModelSelection: {
    providerId: string;
    model: string;
  } | null = null;
  private providerKeys = new Map<string, string>();
  private agentRuns = new Map<string, MockAgentRun>();
  private agentSessions = new Map<
    string,
    {
      sessionId: string;
      title: string;
      createdAt: string;
      updatedAt: string;
      messages: AgentSessionMessage[];
    }
  >();
  private storageSettings: StorageSettings = {
    dataDir: "mock://memory/infoworld",
    defaultDataDir: "mock://memory/infoworld",
    configuredDataDir: "mock://memory/infoworld",
    source: "default",
    canUpdate: true,
    restartRequired: false,
  };
  private sequence = 0;
  private readonly latencyMs: number;
  private readonly onOpenMainWindow?: () => void;
  private readonly now: () => Date;

  constructor(options: MockDesktopBridgeOptions = {}) {
    this.latencyMs = Math.max(0, options.latencyMs ?? 0);
    this.onOpenMainWindow = options.onOpenMainWindow;
    this.now = options.now ?? (() => new Date());

    if (options.seed ?? true) {
      this.items = buildSeedItems(this.now());
    }
    if (options.seedProviders ?? true) {
      this.providers = [
        {
          id: "opencode_go",
          label: "OpenCode Go",
          kind: "opencode_go",
          model: "deepseek-v4.1-flash",
          enabledModels: ["deepseek-v4.1-flash"],
          baseUrl: "https://opencode.ai/inference/go/openai/v1",
          apiKeyEnv: "OPENCODE_API_KEY",
        },
      ];
      this.activeProvider = "opencode_go";
    }
  }

  async agentAsk(input: AgentAskInput): Promise<AgentAskResult> {
    await this.wait();
    return this.buildAgentResult(input);
  }

  async agentStart(input: AgentStartInput): Promise<AgentRunStarted> {
    await this.wait();
    const result = this.buildAgentResult(input);
    const answer = result.answer ?? "";
    const events: AgentStreamEvent[] = [
      { type: "tool", phase: "start", name: "info_search" },
      { type: "tool", phase: "end", name: "info_search", ok: true },
    ];
    if (answer) {
      const chunkSize = Math.max(4, Math.ceil(answer.length / 8));
      for (let index = 0; index < answer.length; index += chunkSize) {
        events.push({
          type: "text",
          text: answer.slice(index, index + chunkSize),
        });
      }
    }
    const runId = this.nextId();
    if (this.agentRuns.size >= 32) {
      const oldest = this.agentRuns.keys().next().value;
      if (oldest !== undefined) {
        this.agentRuns.delete(oldest);
      }
    }
    this.agentRuns.set(runId, {
      sessionId: result.sessionId,
      events,
      result,
      done: false,
      cancelled: false,
      servedText: "",
      assistantSaved: false,
    });
    this.recordUserMessage(result.sessionId, input.question);
    return { runId, sessionId: result.sessionId };
  }

  async agentEvents(runId: string, cursor: number): Promise<AgentRunPage> {
    await this.wait();
    const run = this.agentRuns.get(runId);
    if (!run) {
      throw new DesktopBridgeError("运行不存在或已过期。", "not_found");
    }
    if (run.cancelled) {
      run.done = true;
      const cancelled = {
        ...run.result,
        status: "cancelled",
        answer: run.servedText || null,
      };
      this.recordAssistantMessage(run, cancelled);
      return {
        runId,
        cursor,
        events: [],
        done: true,
        result: cancelled,
      };
    }
    const batch = run.events.slice(cursor, cursor + 5);
    let accumulated = run.servedText;
    for (const event of batch) {
      if (event.type === "text" && typeof event.text === "string") {
        accumulated += event.text;
      }
    }
    run.servedText = accumulated;
    const nextCursor = cursor + batch.length;
    const done = nextCursor >= run.events.length;
    if (done) {
      run.done = true;
    }
    const finalResult = done
      ? {
          ...run.result,
          answer: run.result.answer ?? (accumulated || null),
        }
      : null;
    if (finalResult) {
      this.recordAssistantMessage(run, finalResult);
    }
    return {
      runId,
      cursor: nextCursor,
      events: batch,
      done,
      result: finalResult,
    };
  }

  async agentCancel(runId: string): Promise<AgentCancelResult> {
    await this.wait();
    const run = this.agentRuns.get(runId);
    if (!run || run.done) {
      return { cancelled: false };
    }
    run.cancelled = true;
    this.recordAssistantMessage(run, {
      ...run.result,
      status: "cancelled",
      answer: run.servedText || null,
    });
    return { cancelled: true };
  }

  async listAgentSessions(
    options: { limit?: number; offset?: number } = {},
  ): Promise<AgentSessionList> {
    await this.wait();
    const limit = Math.max(1, Math.min(100, options.limit ?? 30));
    const offset = Math.max(0, options.offset ?? 0);
    const all = [...this.agentSessions.values()].sort(
      (left, right) =>
        right.updatedAt.localeCompare(left.updatedAt) ||
        right.sessionId.localeCompare(left.sessionId),
    );
    return {
      sessions: all.slice(offset, offset + limit).map((session) => ({
        sessionId: session.sessionId,
        title: session.title,
        createdAt: session.createdAt,
        updatedAt: session.updatedAt,
        messageCount: session.messages.length,
      })),
      total: all.length,
    };
  }

  async getAgentSession(sessionId: string): Promise<AgentSessionDetail> {
    await this.wait();
    const session = this.agentSessions.get(sessionId);
    if (!session) {
      throw new DesktopBridgeError("会话不存在或已过期。", "not_found");
    }
    return {
      sessionId: session.sessionId,
      title: session.title,
      createdAt: session.createdAt,
      updatedAt: session.updatedAt,
      messages: session.messages.map((message) => ({
        ...message,
        citations: message.citations.map((citation) => ({ ...citation })),
      })),
    };
  }

  private recordUserMessage(sessionId: string, question: string): void {
    const now = this.now().toISOString();
    let session = this.agentSessions.get(sessionId);
    if (!session) {
      session = {
        sessionId,
        title: sessionTitle(question),
        createdAt: now,
        updatedAt: now,
        messages: [],
      };
      this.agentSessions.set(sessionId, session);
    }
    session.messages.push({
      id: this.nextId(),
      role: "user",
      content: question.trim(),
      status: null,
      mode: null,
      // generated `AgentSessionMessage` 把 steps 声明为 number；真实核心的
      // 用户消息是 null（见 dto.rs 的 Option<u64>），界面只读取 agent 消息。
      steps: 0,
      citations: [],
      createdAt: now,
    });
    session.updatedAt = now;
  }

  private recordAssistantMessage(
    run: MockAgentRun,
    result: AgentAskResult,
  ): void {
    if (run.assistantSaved) {
      return;
    }
    const session = this.agentSessions.get(run.sessionId);
    if (!session) {
      return;
    }
    const now = this.now().toISOString();
    session.messages.push({
      id: this.nextId(),
      role: "agent",
      content: result.answer ?? "",
      status: result.status,
      mode: result.mode,
      steps: result.steps,
      citations: result.citations.map((citation) => ({ ...citation })),
      createdAt: now,
    });
    session.updatedAt = now;
    run.assistantSaved = true;
  }

  private buildAgentResult(input: AgentAskInput): AgentAskResult {
    const question = input.question.trim();
    if (!question) {
      throw new DesktopBridgeError("问题不能为空。", "invalid_input");
    }

    const tokens = question
      .toLocaleLowerCase("zh-CN")
      .split(/\s+/)
      .filter(Boolean);
    const matches = this.items
      .filter((item) => tokens.some((token) => matchesToken(item, token)))
      .slice(0, 3);
    const citations = matches.map((item, index) => ({
      index: index + 1,
      itemId: item.id,
      documentId: `${item.id}-document`,
      chunkId: `${item.id}-chunk-0`,
      title: item.title,
      sourceLocator: item.source.location ?? item.source.label,
      snippet: item.content.slice(0, 180),
    }));

    return {
      sessionId: input.sessionId ?? this.nextId(),
      mode: "mock",
      status: matches.length > 0 ? "answered" : "no_answer",
      answer:
        matches.length > 0
          ? `这是仅基于当前内存条目的演示回答：找到${matches
              .map((item) => `「${item.title}」`)
              .join("、")}。请打开引用核对原文。`
          : "当前内存条目中没有找到足够依据。这条演示回答不会写入磁盘。",
      steps: 1,
      citations,
    };
  }

  async getModelSettings(): Promise<ModelSettings> {
    await this.wait();
    return this.modelSnapshot();
  }

  async saveModelProviders(
    settings: ModelProvidersPatch,
  ): Promise<ModelSettings> {
    await this.wait();
    const { providers, activeProvider } = settings;
    const seen = new Set<string>();
    for (const provider of providers) {
      const id = provider.id.trim();
      if (!/^[a-z][a-z0-9_-]{0,63}$/.test(id)) {
        throw new DesktopBridgeError(`提供商 id 非法：${id}`, "invalid_input");
      }
      if (seen.has(id)) {
        throw new DesktopBridgeError("提供商 id 不能重复。", "invalid_input");
      }
      seen.add(id);
      const model = provider.model.trim();
      if (!model) {
        throw new DesktopBridgeError(
          `提供商「${provider.label || id}」还没有模型。`,
          "invalid_input",
        );
      }
      const enabled = normalizeModelList(provider.enabledModels);
      if (enabled.length > 0 && !enabled.includes(model)) {
        throw new DesktopBridgeError(
          "当前模型必须属于已启用的模型列表。",
          "invalid_input",
        );
      }
      if (provider.kind !== "ollama" && !provider.baseUrl.trim()) {
        throw new DesktopBridgeError(
          `提供商「${provider.label || id}」缺少 Base URL。`,
          "invalid_input",
        );
      }
    }
    if (providers.length > 0 && !seen.has(activeProvider)) {
      throw new DesktopBridgeError("活动提供商不存在。", "invalid_input");
    }
    if (providers.length === 0 && activeProvider) {
      throw new DesktopBridgeError(
        "没有提供商时不能设置活动提供商。",
        "invalid_input",
      );
    }
    const kept = new Set(seen);
    for (const id of [...this.providerKeys.keys()]) {
      if (!kept.has(id)) {
        this.providerKeys.delete(id);
      }
    }
    this.providers = providers.map((provider) => ({
      id: provider.id.trim(),
      label: provider.label.trim() || defaultProviderLabel(provider.kind),
      kind: provider.kind,
      model: provider.model.trim(),
      enabledModels: normalizeModelList(provider.enabledModels),
      baseUrl: provider.baseUrl.trim().replace(/\/+$/, ""),
      apiKeyEnv: provider.apiKeyEnv.trim(),
    }));
    this.activeProvider = providers.length > 0 ? activeProvider : "";
    return this.modelSnapshot();
  }

  async updateModelProviderKey(
    input: ModelProviderKeyInput,
  ): Promise<ModelSettings> {
    await this.wait();
    const { providerId, apiKey, clearApiKey } = input;
    if (!this.providers.some((provider) => provider.id === providerId)) {
      throw new DesktopBridgeError("提供商不存在。", "not_found");
    }
    if (apiKey && clearApiKey) {
      throw new DesktopBridgeError(
        "apiKey 与 clearApiKey 不能同时使用。",
        "invalid_input",
      );
    }
    if (clearApiKey) {
      this.providerKeys.delete(providerId);
    } else if (apiKey) {
      this.providerKeys.set(providerId, apiKey);
    }
    return this.modelSnapshot();
  }

  async listModels(input: ModelListInput): Promise<ModelList> {
    await this.wait();
    const saved = input.providerId
      ? this.providers.find((provider) => provider.id === input.providerId)
      : undefined;
    const provider = this.resolveProviderKind(input.provider, saved?.kind);
    if (!provider) {
      throw new DesktopBridgeError("请先选择提供商。", "invalid_input");
    }
    const baseUrl = input.baseUrl?.trim() || saved?.baseUrl || "";
    if (provider !== "ollama" && !baseUrl) {
      throw new DesktopBridgeError("请先填写 Base URL。", "invalid_input");
    }
    // 浏览器预览不联网：返回固定的演示目录，不会伪装成真实提供商结果。
    return {
      provider,
      models: [...MOCK_MODEL_CATALOG[provider]],
    };
  }

  async testModel(input: ModelProbeInput): Promise<ModelProbe> {
    await this.wait();
    const saved = input.providerId
      ? this.providers.find((provider) => provider.id === input.providerId)
      : undefined;
    const provider = this.resolveProviderKind(input.provider, saved?.kind);
    if (!provider) {
      throw new DesktopBridgeError("请先选择提供商。", "invalid_input");
    }
    const model = (input.model ?? saved?.model ?? "").trim();
    if (!model) {
      throw new DesktopBridgeError("请先填写模型。", "invalid_input");
    }
    const baseUrl = input.baseUrl?.trim() || saved?.baseUrl || "";
    if (provider !== "ollama" && !baseUrl) {
      throw new DesktopBridgeError("请先填写 Base URL。", "invalid_input");
    }
    // 明确说明这是内存 Mock 的固定回复，没有访问任何远端。
    return {
      provider,
      model,
      reply: "pong（内存 Mock，未联网）",
    };
  }

  /**
   * 把只写请求里的提供商 token 收窄成 generated 的 `ModelProviderKind`。
   *
   * 真实核心对未知 token 返回校验错误；Mock 也明确报错，而不是把未知值
   * 当作可用提供商。
   */
  private resolveProviderKind(
    requested: string | undefined,
    saved: ModelProviderKind | undefined,
  ): ModelProviderKind | undefined {
    if (requested === undefined || requested === "") {
      return saved;
    }
    switch (requested) {
      case "opencode_go":
      case "openai_compatible":
      case "ollama":
        return requested;
      default:
        throw new DesktopBridgeError("未知的提供商类型。", "invalid_input");
    }
  }

  private modelSnapshot(): ModelSettings {
    const providers = this.providers.map((provider) => {
      const key = this.providerKeys.get(provider.id);
      const keySource: ApiKeySource = key ? "store" : "none";
      const complete = Boolean(
        provider.model.trim() &&
          (provider.kind === "ollama" || provider.baseUrl.trim()),
      );
      const needsKey =
        provider.kind !== "ollama" && Boolean(provider.apiKeyEnv);
      const available = complete && (!needsKey || Boolean(key));
      return {
        ...provider,
        enabledModels: [...provider.enabledModels],
        apiKeyConfigured: Boolean(key),
        apiKeySource: keySource,
        available,
      };
    });
    const active = providers.find(
      (provider) => provider.id === this.activeProvider,
    );
    return {
      activeProvider: this.activeProvider,
      available: Boolean(active?.available),
      providers,
    };
  }

  async getStorageSettings(): Promise<StorageSettings> {
    await this.wait();
    return { ...this.storageSettings };
  }

  async updateStorageSettings(dataDir: string): Promise<StorageSettings> {
    await this.wait();
    const nextDataDir = dataDir.trim();
    if (!nextDataDir) {
      throw new DesktopBridgeError("数据目录不能为空。", "invalid_input");
    }
    this.storageSettings = {
      ...this.storageSettings,
      // 与真实核心一致：活动目录重启前不变，只更新定位目标。
      configuredDataDir: nextDataDir,
      source: "settings",
      restartRequired: true,
    };
    return { ...this.storageSettings };
  }

  async captureText(input: MockCaptureTextInput): Promise<CaptureTextResult> {
    await this.wait();

    const text = input.text.trim();
    if (!text) {
      throw new DesktopBridgeError("内容不能为空。", "invalid_input");
    }

    if (input.securityLevel === "secret") {
      throw new DesktopBridgeError(
        "秘密信息需要独立保险库，当前桌面基础工程尚未接入保险库，无法保存。",
        "invalid_input",
      );
    }

    const timestamp = this.now().toISOString();
    const explicitTitle = input.title?.trim();
    const item: LibraryItem = {
      id: this.nextId(),
      title: explicitTitle || deriveTitle(text),
      primaryType: "note",
      content: text,
      tags: normalizeTags(input.tags ?? []),
      format: "text",
      source: { kind: "text", label: "手动输入" },
      securityLevel: input.securityLevel ?? "normal",
      cloudPolicy: "local_only",
      saveMode: "inline",
      createdAt: timestamp,
      updatedAt: timestamp,
      revision: 1,
    };

    // 新条目置顶，避免列表被示例数据淹没。
    this.items = [item, ...this.items];
    return { item: cloneItem(item), jobId: null };
  }

  async captureFile(_path: string): Promise<CaptureFileResult> {
    await this.wait();
    throw new DesktopBridgeError(
      "浏览器预览无法读取本机文件；文件收入需要在桌面应用中使用。",
      "invalid_input",
    );
  }

  async searchItems(
    input: { query?: string; limit?: number } = {},
  ): Promise<SearchItemsResult> {
    await this.wait();

    const query = (input.query ?? "").trim();
    const tokens = query.toLocaleLowerCase("zh-CN").split(/\s+/).filter(Boolean);
    const limit = Math.max(1, input.limit ?? DEFAULT_SEARCH_LIMIT);

    const matched = this.items
      .filter((item) => tokens.every((token) => matchesToken(item, token)))
      .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));

    return {
      items: matched.slice(0, limit).map(cloneItem),
      total: matched.length,
      query,
    };
  }

  async getItem(id: string): Promise<LibraryItem | null> {
    await this.wait();
    const item = this.items.find((candidate) => candidate.id === id);
    return item ? cloneItem(item) : null;
  }

  /**
   * 从内存条目中删除一条；列表、搜索与 total 都由同一份 `items` 派生，
   * 因此删除后自动同步。未知/已删除条目与真实核心一样明确报错。
   */
  async deleteItem(itemId: string): Promise<DeleteItemResult> {
    await this.wait();
    const index = this.items.findIndex((item) => item.id === itemId);
    if (index < 0) {
      throw new DesktopBridgeError(
        "条目不存在或已被删除。",
        "not_found",
      );
    }
    this.items.splice(index, 1);
    return { itemId };
  }

  async listJobs(_options: {
    status?: JobStatus;
    limit?: number;
  } = {}): Promise<BackgroundJob[]> {
    // 浏览器预览不运行后台 Worker，因此没有真实任务可展示。
    return [];
  }

  async jobCounts(): Promise<JobCounts> {
    return {
      queued: 0,
      running: 0,
      retry_wait: 0,
      succeeded: 0,
      failed: 0,
      cancelled: 0,
    };
  }

  async retryJob(_jobId: string): Promise<BackgroundJob> {
    throw new DesktopBridgeError(
      "浏览器预览没有后台任务。",
      "not_found",
    );
  }

  async cancelJob(_jobId: string): Promise<BackgroundJob> {
    throw new DesktopBridgeError(
      "浏览器预览没有后台任务。",
      "not_found",
    );
  }

  async getJobDetails(_jobId: string): Promise<JobDetails> {
    await this.wait();
    // 浏览器预览不运行后台 Worker，没有可展示的内存任务；
    // 这里明确报 not_found，不伪造任务行、阶段结果或日志。
    throw new DesktopBridgeError(
      "浏览器预览没有后台任务，因此没有任务详情；请在桌面应用中查看。",
      "not_found",
    );
  }

  async pickFiles(): Promise<string[]> {
    // 浏览器无法安全取得本机绝对路径；桌面端按钮在 Mock 模式下不展示。
    return [];
  }

  async getParsingSettings(): Promise<ParsingSettings> {
    return { ...this.parsingSettings };
  }

  async updateParsingSettings(
    settings: ParsingSettings,
  ): Promise<ParsingSettings> {
    this.parsingSettings = { ...settings };
    this.applyMockModelPath(settings.asrModel);
    return { ...this.parsingSettings };
  }

  async parsingStatus(): Promise<ParsingStatus> {
    return {
      ...DEFAULT_PARSING_STATUS,
      settings: { ...this.parsingSettings },
    };
  }

  async getPipelineSettings(): Promise<PipelineSettingsView> {
    await this.wait();
    return this.pipelineView();
  }

  async updatePipelineSettings(
    settings: PipelineSettings,
  ): Promise<PipelineSettingsView> {
    await this.wait();
    // 完整替换当前实例的内存设置并返回深拷贝；Mock 不复刻核心的业务校验，
    // 也不写入磁盘（info.persistence=false）。
    this.pipelineSettings = clonePipelineSettings(settings);
    return this.pipelineView();
  }

  async getPipelineModel(): Promise<PipelineModelSettings> {
    await this.wait();
    return this.pipelineModelView();
  }

  async updatePipelineModel(
    input: PipelineModelInput,
  ): Promise<PipelineModelSettings> {
    await this.wait();
    // 与核心一致：空串等价于未提供；两个都空表示清除，半空则拒绝。
    const providerId = input.providerId?.trim() || null;
    const model = input.model?.trim() || null;
    if (providerId === null && model === null) {
      this.pipelineModelSelection = null;
      return this.pipelineModelView();
    }
    if (providerId === null || model === null) {
      throw new DesktopBridgeError(
        "流水线模型必须同时提供提供商与模型。",
        "invalid_input",
      );
    }
    const options = this.pipelineModelOptions();
    if (!options.some((option) => option.providerId === providerId)) {
      throw new DesktopBridgeError(
        "流水线模型的提供商不存在。",
        "invalid_input",
      );
    }
    if (
      !options.some(
        (option) =>
          option.providerId === providerId && option.model === model,
      )
    ) {
      throw new DesktopBridgeError(
        "流水线模型不在该提供商的模型列表中。",
        "invalid_input",
      );
    }
    this.pipelineModelSelection = { providerId, model };
    return this.pipelineModelView();
  }

  /**
   * 由已保存提供商生成选项：`enabledModels` 非空时按序去重，否则回退到
   * provider.model；label 为空时用 id，避免设置页出现空行。
   *
   * 与核心 `pipeline_model_options` 保持同一规则；这是 Mock 替身，不联网。
   */
  private pipelineModelOptions(): PipelineModelOption[] {
    const options: PipelineModelOption[] = [];
    for (const provider of this.providers) {
      const label = provider.label.trim() || provider.id;
      const enabled = normalizeModelList(provider.enabledModels);
      const models =
        enabled.length > 0 ? enabled : normalizeModelList([provider.model]);
      for (const model of models) {
        options.push({ providerId: provider.id, providerLabel: label, model });
      }
    }
    return options;
  }

  /** 选择只在仍精确匹配一个当前选项时返回，失效选择降级为跟随活动模型。 */
  private pipelineModelView(): PipelineModelSettings {
    const options = this.pipelineModelOptions();
    const selection = this.pipelineModelSelection;
    return {
      options,
      selected: selection
        ? (options.find(
            (option) =>
              option.providerId === selection.providerId &&
              option.model === selection.model,
          ) ?? null)
        : null,
    };
  }

  async narrativesForItem(_itemId: string): Promise<NarrativeSummary[]> {
    await this.wait();
    // 浏览器预览不运行后台 Worker，也没有叙事索引；返回空列表，不伪造叙事。
    return [];
  }

  private pipelineView(): PipelineSettingsView {
    return {
      settings: clonePipelineSettings(this.pipelineSettings),
      definitions: MOCK_PIPELINE_STAGE_DEFINITIONS.map(
        clonePipelineStageDefinition,
      ),
    };
  }

  async getWhisperModelStatus(): Promise<WhisperModelStatus> {
    await this.wait();
    return this.snapshotWhisperStatus();
  }

  async downloadWhisperModel(_profileId: string): Promise<WhisperModelStatus> {
    await this.wait();
    throw new DesktopBridgeError(
      "浏览器预览不会下载模型；下载由桌面应用的本地核心完成（固定目录 + SHA1 校验）。",
      "unsupported_operation",
    );
  }

  async cancelWhisperModelDownload(): Promise<WhisperDownloadCancelResult> {
    await this.wait();
    return { cancelled: false };
  }

  async whisperModelDownloadProgress(): Promise<WhisperDownloadProgress> {
    return {
      active: false,
      profileId: "",
      downloadedBytes: 0,
      totalBytes: 0,
    };
  }

  async importWhisperModel(_path: string): Promise<WhisperModelStatus> {
    await this.wait();
    throw new DesktopBridgeError(
      "浏览器预览无法读取本机文件；请在桌面应用中导入模型。",
      "invalid_input",
    );
  }

  async setWhisperModelPath(path: string): Promise<WhisperModelStatus> {
    await this.wait();
    const trimmed = path.trim();
    if (!trimmed) {
      throw new DesktopBridgeError("模型路径不能为空。", "validation_error");
    }
    this.parsingSettings = { ...this.parsingSettings, asrModel: trimmed };
    this.applyMockModelPath(trimmed);
    this.whisperStatus = {
      ...this.whisperStatus,
      detail: "浏览器预览没有语音转写引擎；路径只在当前实例内存中生效",
    };
    return this.snapshotWhisperStatus();
  }

  private applyMockModelPath(rawPath: string): void {
    const trimmed = rawPath.trim();
    if (!trimmed) {
      this.whisperStatus = {
        ...this.whisperStatus,
        configured: false,
        model: null,
      };
      return;
    }
    const parts = trimmed.split(/[\\/]/);
    this.whisperStatus = {
      ...this.whisperStatus,
      configured: true,
      available: false,
      model: {
        name: parts[parts.length - 1] || trimmed,
        sizeBytes: 0,
        origin: "custom",
      },
    };
  }

  private snapshotWhisperStatus(): WhisperModelStatus {
    return {
      ...this.whisperStatus,
      model: this.whisperStatus.model
        ? { ...this.whisperStatus.model }
        : null,
      profiles: this.whisperStatus.profiles.map((profile) => ({
        ...profile,
      })),
    };
  }

  async openMainWindow(): Promise<void> {
    this.onOpenMainWindow?.();
  }

  private nextId(): string {
    this.sequence += 1;
    const random =
      typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? crypto.randomUUID()
        : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
    return `mock-${random}-${this.sequence}`;
  }

  private async wait(): Promise<void> {
    if (this.latencyMs > 0) {
      await new Promise<void>((resolve) => {
        setTimeout(resolve, this.latencyMs);
      });
    }
  }
}

function matchesToken(item: LibraryItem, token: string): boolean {
  const haystack = [item.title, item.content, item.tags.join(" ")]
    .join("\n")
    .toLocaleLowerCase("zh-CN");
  return haystack.includes(token);
}

function normalizeTags(tags: string[]): string[] {
  const seen = new Set<string>();
  for (const tag of tags) {
    const trimmed = tag.trim().replace(/^#/, "");
    if (trimmed) {
      seen.add(trimmed);
    }
  }
  return [...seen];
}

function deriveTitle(text: string): string {
  const firstLine = text.split(/\r?\n/, 1)[0]?.trim() ?? "";
  if (firstLine.length <= MAX_TITLE_LENGTH) {
    return firstLine;
  }
  return `${firstLine.slice(0, MAX_TITLE_LENGTH)}…`;
}

function cloneItem(item: LibraryItem): LibraryItem {
  return {
    ...item,
    tags: [...item.tags],
    source: { ...item.source },
  };
}

/** 默认流水线设置：全局与三个工序启用，选项取定义默认值（version=1）。 */
function defaultPipelineSettings(): PipelineSettings {
  return {
    version: 1,
    enabled: true,
    stages: MOCK_PIPELINE_STAGE_DEFINITIONS.map((definition) => ({
      id: definition.id,
      enabled: true,
      options: Object.fromEntries(
        definition.options.map(
          (option) => [option.key, option.default] as const,
        ),
      ),
    })),
  };
}

/** 设置深拷贝：工序数组与选项表都不与调用方共享。 */
function clonePipelineSettings(settings: PipelineSettings): PipelineSettings {
  return {
    version: settings.version,
    enabled: settings.enabled,
    stages: settings.stages.map((stage) => ({
      id: stage.id,
      enabled: stage.enabled,
      options: { ...stage.options },
    })),
  };
}

/** 定义深拷贝：调用方修改返回值不会改到 Mock 的静态定义。 */
function clonePipelineStageDefinition(
  definition: PipelineStageDefinition,
): PipelineStageDefinition {
  return {
    ...definition,
    options: definition.options.map((option) => ({ ...option })),
  };
}

function buildSeedItems(now: Date): LibraryItem[] {
  const minutesAgo = (minutes: number) =>
    new Date(now.getTime() - minutes * 60_000).toISOString();

  return [
    {
      id: "mock-seed-welcome",
      title: "欢迎使用 InfoWorld 信息管家",
      primaryType: "note",
      content:
        "先保存，再理解。\n\n这里是桌面端的开发预览，所有内容都来自内存 Mock。后续接入本地核心后，文本、文件与链接会统一进入信息库，并可检索、分类和关联。\n\n可以试着在左侧收入一段文字，或搜索“悬浮球”。",
      tags: ["入门", "信息管家"],
      format: "markdown",
      source: { kind: "text", label: "系统示例" },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      saveMode: "inline",
      createdAt: minutesAgo(42),
      updatedAt: minutesAgo(42),
      revision: 1,
    },
    {
      id: "mock-seed-tauri",
      title: "Tauri 2 桌面壳的职责边界",
      primaryType: "webpage",
      content:
        "Tauri 只负责窗口、托盘、悬浮球与操作系统集成，不直接在界面层实现业务逻辑。\n\n主窗口、悬浮球、CLI 和 MCP 都应通过同一个应用服务访问数据；桌面端通过 DesktopBridge 与核心通信，IPC 细节留在桥接层。",
      tags: ["架构", "Tauri"],
      format: "html",
      source: {
        kind: "url",
        label: "docs/information-butler-design.md",
        location: "https://example.invalid/infoworld/design",
      },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      saveMode: "inline",
      createdAt: minutesAgo(180),
      updatedAt: minutesAgo(120),
      revision: 2,
    },
    {
      id: "mock-seed-checklist",
      title: "信息收入检查清单",
      primaryType: "document",
      content:
        "1. 收到任何内容先创建条目，不以模型可用或格式支持为前提。\n2. 原文与派生数据分离，解析失败不删除条目。\n3. 收入接口只负责持久化与任务入队，不阻塞等待 OCR 或向量。\n4. 所有入口使用同一应用服务，不各自实现写库。\n5. 删除先进入回收站，永久清除需要二次确认。",
      tags: ["检查清单", "收入"],
      format: "text",
      source: { kind: "text", label: "设计文档摘录" },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      saveMode: "inline",
      createdAt: minutesAgo(1440),
      updatedAt: minutesAgo(1440),
      revision: 1,
    },
  ];
}

function normalizeModelList(values: string[]): string[] {
  const models: string[] = [];
  for (const value of values) {
    const cleaned = value.trim();
    if (cleaned && !models.includes(cleaned)) {
      models.push(cleaned);
    }
  }
  return models;
}

function defaultProviderLabel(kind: ModelProviderKind): string {
  switch (kind) {
    case "opencode_go":
      return "OpenCode Go";
    case "openai_compatible":
      return "OpenAI 兼容";
    default:
      return "Ollama";
  }
}
function sessionTitle(question: string): string {
  const cleaned = question.replace(/\s+/g, " ").trim();
  if (!cleaned) {
    return "新对话";
  }
  return cleaned.length <= 60 ? cleaned : `${cleaned.slice(0, 60)}…`;
}