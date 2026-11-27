import { DesktopBridgeError } from "./DesktopBridge";
import type { DesktopBridge } from "./DesktopBridge";
import type {
  AgentAskInput,
  AgentAskResult,
  BackgroundJob,
  CaptureFileResult,
  CaptureTextInput,
  CaptureTextResult,
  DesktopBridgeInfo,
  JobCounts,
  JobStatus,
  LibraryItem,
  ModelListInput,
  ModelListResult,
  ModelProbeInput,
  ModelProbeResult,
  ModelProvider,
  ModelSettings,
  ModelSettingsPatch,
  ParsingSettings,
  ParsingStatus,
  SearchItemsInput,
  SearchItemsResult,
  StorageSettings,
} from "./types";
import {
  DEFAULT_MODEL_SETTINGS,
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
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
}

const MAX_TITLE_LENGTH = 42;
const DEFAULT_SEARCH_LIMIT = 50;

/** 浏览器预览的演示模型目录：不联网，也不代表提供商真实列表。 */
const MOCK_MODEL_CATALOG: Record<Exclude<ModelProvider, "none">, string[]> = {
  opencode_go: ["deepseek-v4.1-flash", "kimi-k3", "glm-5.3"],
  openai_compatible: ["gpt-4.1-mini", "gpt-4o", "text-embedding-3-small"],
  ollama: ["qwen2.5:7b", "llama3.2:3b", "bge-m3"],
};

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
  private modelSettings: ModelSettings = { ...DEFAULT_MODEL_SETTINGS };
  private storageSettings: StorageSettings = {
    dataDir: "mock://memory/infoworld",
    defaultDataDir: "mock://memory/infoworld",
    configuredDataDir: "mock://memory/infoworld",
    source: "default",
    canUpdate: true,
    restartRequired: false,
  };
  /** 仅用于模拟 configured/source，绝不会出现在任何读取 DTO 或日志中。 */
  private memoryApiKey: string | null = null;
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
  }

  async agentAsk(input: AgentAskInput): Promise<AgentAskResult> {
    await this.wait();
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
    return { ...this.modelSettings };
  }

  async updateModelSettings(
    settings: ModelSettingsPatch,
  ): Promise<ModelSettings> {
    await this.wait();
    if (settings.clearApiKey === true) {
      this.memoryApiKey = null;
    } else if (settings.apiKey) {
      this.memoryApiKey = settings.apiKey;
    }

    const apiKeyConfigured = this.memoryApiKey !== null;
    const provider = settings.provider ?? this.modelSettings.provider;
    const model = settings.model ?? this.modelSettings.model;
    const baseUrl = settings.baseUrl ?? this.modelSettings.baseUrl;
    // 与真实核心一致：切换提供商后旧模型池不再适用。
    const enabledModels =
      settings.enabledModels ??
      (provider === this.modelSettings.provider
        ? this.modelSettings.enabledModels
        : []);
    if (
      enabledModels.length > 0 &&
      model.trim() &&
      !enabledModels.includes(model)
    ) {
      throw new DesktopBridgeError(
        "当前模型必须属于已启用的模型列表。",
        "invalid_input",
      );
    }
    if (provider === "none" && enabledModels.length > 0) {
      throw new DesktopBridgeError(
        "离线模式不能启用云端模型。",
        "invalid_input",
      );
    }
    this.modelSettings = {
      provider,
      model,
      enabledModels: [...enabledModels],
      baseUrl,
      apiKeyEnv: settings.apiKeyEnv ?? this.modelSettings.apiKeyEnv,
      apiKeyConfigured,
      apiKeySource: apiKeyConfigured ? "store" : "none",
      available:
        provider !== "none" &&
        Boolean(model.trim() && baseUrl.trim()) &&
        (provider === "ollama" || apiKeyConfigured),
    };
    return { ...this.modelSettings };
  }

  async listModels(input: ModelListInput): Promise<ModelListResult> {
    await this.wait();
    const provider = input.provider ?? this.modelSettings.provider;
    if (provider === "none") {
      throw new DesktopBridgeError("离线模式没有可获取的模型。", "invalid_input");
    }
    if (provider !== "ollama" && !input.baseUrl?.trim()) {
      throw new DesktopBridgeError("请先填写 Base URL。", "invalid_input");
    }
    // 浏览器预览不联网：返回固定的演示目录，不会伪装成真实提供商结果。
    return {
      provider,
      models: [...MOCK_MODEL_CATALOG[provider]],
    };
  }

  async testModel(input: ModelProbeInput): Promise<ModelProbeResult> {
    await this.wait();
    const provider = input.provider ?? this.modelSettings.provider;
    const model = (input.model ?? this.modelSettings.model).trim();
    if (provider === "none") {
      throw new DesktopBridgeError("离线模式没有可测试的模型。", "invalid_input");
    }
    if (!model) {
      throw new DesktopBridgeError("请先填写模型。", "invalid_input");
    }
    if (provider !== "ollama" && !input.baseUrl?.trim()) {
      throw new DesktopBridgeError("请先填写 Base URL。", "invalid_input");
    }
    // 明确说明这是内存 Mock 的固定回复，没有访问任何远端。
    return {
      provider,
      model,
      reply: "pong（内存 Mock，未联网）",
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

  async captureText(input: CaptureTextInput): Promise<CaptureTextResult> {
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
      source: { kind: "text", label: "手动输入" },
      securityLevel: input.securityLevel ?? "normal",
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

  async searchItems(input: SearchItemsInput = {}): Promise<SearchItemsResult> {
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

  async pickFiles(): Promise<string[]> {
    // 浏览器无法安全取得本机绝对路径；桌面端按钮在 Mock 模式下不展示。
    return [];
  }

  async getParsingSettings(): Promise<ParsingSettings> {
    return { ...this.parsingSettings };
  }

  async updateParsingSettings(
    settings: Partial<ParsingSettings>,
  ): Promise<ParsingSettings> {
    this.parsingSettings = { ...this.parsingSettings, ...settings };
    return { ...this.parsingSettings };
  }

  async parsingStatus(): Promise<ParsingStatus> {
    return {
      ...DEFAULT_PARSING_STATUS,
      settings: { ...this.parsingSettings },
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
      source: { kind: "text", label: "系统示例" },
      securityLevel: "normal",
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
      source: {
        kind: "url",
        label: "docs/information-butler-design.md",
        location: "https://example.invalid/infoworld/design",
      },
      securityLevel: "normal",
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
      source: { kind: "text", label: "设计文档摘录" },
      securityLevel: "normal",
      saveMode: "inline",
      createdAt: minutesAgo(1440),
      updatedAt: minutesAgo(1440),
      revision: 1,
    },
  ];
}
