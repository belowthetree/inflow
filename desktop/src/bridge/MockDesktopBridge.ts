import { DesktopBridgeError } from "./DesktopBridge";
import type { DesktopBridge } from "./DesktopBridge";
import {
  extractTextLinks,
  normalizeLooseHttpUrl,
  safeHostname,
} from "../lib/textLinks";
import { t } from "../i18n";
import {
  detectBrowserLocale,
  getLocale,
  readStoredLocalePreference,
} from "../i18n/locale";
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
  AutostartSettings,
  AutostartSettingsInput,
  BackgroundJob,
  BrowserBridgeSettings,
  BrowserBridgeSettingsInput,
  CaptureFileResult,
  CaptureFolderResult,
  CapturePathResult,
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
  CaptureUrlInput,
  CaptureUrlResult,
  CategorySummary,
  ClearJobsResult,
  ClearSearchHistoryInput,
  ClearSearchHistoryResult,
  CloudPolicy,
  ContextMenuSettings,
  ContextMenuSettingsInput,
  CreateSubscriptionDigestInput,
  CreateSubscriptionInput,
  DeleteItemResult,
  DeleteJobResult,
  DeleteSearchHistoryResult,
  DeleteSubscriptionDigestInput,
  DeleteSubscriptionDigestResult,
  DeleteSubscriptionInput,
  DeleteSubscriptionResult,
  DesktopBridgeInfo,
  DiscoverFeedsInput,
  DiscoveredFeedDto,
  EmbeddingDownloadCancelResult,
  EmbeddingDownloadProgress,
  EmbeddingModelInfo,
  EmbeddingModelsStatus,
  EmbeddingPage,
  EmbeddingRebuildProgress,
  EmbeddingSettingsInput,
  EmbeddingSettingsView,
  EmbeddingVectorStatus,
  EntitySearchHit,
  EntitySearchInput,
  EntitySearchResult,
  ExportOpmlResult,
  FolderEntryDto,
  FolderEntryPageDto,
  FolderSnapshotView,
  HybridSearchHit,
  HybridSearchInput,
  HybridSearchResult,
  ImportOpmlInput,
  ImportOpmlResult,
  ItemRelationSummary,
  JobCounts,
  JobDetails,
  JobStatus,
  LibraryItem,
  ListFolderEntriesInput,
  ListSubscriptionDigestRunsInput,
  ListSubscriptionRunsInput,
  LocaleSettingsInput,
  LocaleSettingsView,
  MemoryClearBehaviorHistoryInput,
  MemoryClearBehaviorHistoryResult,
  MemoryConfirmationInput,
  MemoryConfirmationResult,
  MemoryEntryDetail,
  MemoryEntryPage,
  MemoryEntrySummary,
  MemoryFeedbackInput,
  MemorySettingsInput,
  MemorySettingsView,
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
  OpenItemLocationInput,
  OpenItemUrlInput,
  ParsingSettings,
  ParsingStatus,
  PipelineModelInput,
  PipelineModelOption,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
  PipelineStageDefinition,
  PinSearchHistoryInput,
  PromoteFolderFileInput,
  PromoteFolderFileResult,
  QuickSearchHandoff,
  QuickSearchSettings,
  QuickSearchSettingsInput,
  ReanalyzeItemResult,
  RecordSearchHistoryInput,
  RelocateFolderInput,
  RescanFolderResult,
  RevealSecretResult,
  RunSubscriptionDigestInput,
  SearchHistoryEntry,
  SearchHistoryFilters,
  SearchHistoryPage,
  SearchItemsResult,
  SelectionCaptureSettings,
  SelectionCaptureSettingsInput,
  SetItemWatchModeInput,
  StorageSettings,
  SubscriptionDigestCitationDto,
  SubscriptionDigestDto,
  SubscriptionDigestMetaDto,
  SubscriptionDigestRunDto,
  SubscriptionDigestRunResult,
  SubscriptionDto,
  SubscriptionRunDto,
  SubscriptionRuntimeStatus,
  SubscriptionSettings,
  SubscriptionSyncResult,
  SyncAllSubscriptionsResult,
  TestSubscriptionInput,
  TestSubscriptionResult,
  TestWebToolsInput,
  TestWebToolsResult,
  UpdateItemInput,
  UpdateSecretInput,
  UpdateSettings,
  UpdateSettingsInput,
  UpdateStatus,
  UpdateSubscriptionDigestInput,
  UpdateSubscriptionInput,
  UpdateWebToolsSettingsInput,
  WatchReconcileResult,
  WatchRuntimeStatus,
  WatchSettings,
  WebToolsSettings,
  WhisperDownloadCancelResult,
  WhisperDownloadProgress,
  WhisperModelStatus,
} from "./types";
import {
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
  DEFAULT_SELECTION_EXCLUDED_APPS,
  DEFAULT_SELECTION_HOTKEY,
  DEFAULT_SUBSCRIPTION_SETTINGS,
  DEFAULT_WATCH_SETTINGS,
  DEFAULT_WEB_TOOLS_SETTINGS,
  DEFAULT_WHISPER_MODEL_STATUS,
} from "./types";
import pipelineDefinitionsFixture from "../test/fixtures/pipeline-definitions.json";
import { validateProviderInputs } from "../lib/providerRules";
import {
  DEFAULT_QUICK_SEARCH_SHORTCUT,
  parseQuickSearchShortcut,
} from "../lib/quickSearchShortcut";

export interface MockDesktopBridgeOptions {
  /** 是否注入演示条目。测试通常关闭，开发预览默认开启。 */
  seed?: boolean;
  /** 模拟本地核心的异步延迟，便于观察加载状态。 */
  latencyMs?: number;
  /** Mock 模式没有真实窗口管理，由页面注入“打开主窗口”的行为。 */
  onOpenMainWindow?: () => void;
  /** Mock 模式下隐藏快速搜索浮窗的回调。 */
  onHideQuickSearch?: () => void;
  /** Mock 模式下从快速搜索移交主窗口的回调。 */
  onHandoffQuickSearch?: (input: QuickSearchHandoff) => void;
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
/** 文本收入的默认分类；真实核心由本地分类生成，Mock 用固定演示值。 */
const MOCK_DEFAULT_CATEGORY = "笔记";
/** 叙事的默认分页与上限，与核心 `list_narratives` 的 1–200 校验一致。 */
const DEFAULT_NARRATIVE_LIMIT = 50;
const MAX_NARRATIVE_LIMIT = 200;
/** 混合检索的缺省分页与上限，与核心 facade 的 20 / 100 一致。 */
const DEFAULT_HYBRID_LIMIT = 20;
const MAX_HYBRID_LIMIT = 100;
/** 实体检索的缺省分页与上限，与核心 facade 的 10 / 100 一致。 */
const DEFAULT_ENTITY_LIMIT = 10;
const MAX_ENTITY_LIMIT = 100;
/** 命中片段只做截断，不做高亮：Mock 没有解析层，重排片段就是伪造。 */
const MOCK_SNIPPET_LENGTH = 120;
/** Mock 的检索分数：词面命中只有“命中/不命中”，没有可解释的相关度。 */
const MOCK_HIT_SCORE = 1;
/**
 * Mock 关联的固定分数：真实核心的“同分类”基础分是 0.4。
 *
 * Mock 没有关系表，也没有向量通道，所以只有一个可解释的固定值，不伪造
 * 语义相似度。
 */
const MOCK_RELATION_SCORE = 0.4;

/**
 * 记忆层既有的一次性确认操作白名单，与核心 `CONFIRMATION_OPERATIONS` 一致。
 *
 * Mock 只按这份名单校验 `memoryRequestConfirmation` 的 `operation`，不执行
 * 任何真实副作用（遗忘、重建、清除都只发生在真实核心）。
 */
const MOCK_CONFIRMATION_OPERATIONS = [
  "memory_forget",
  "memory_rebuild",
  "memory_clear_behavior_history",
  "memory_clear_all",
  "memory_release_suppression",
];

/** 记忆条目反馈动作，与核心 `MemoryFeedbackAction` 一致。 */
const MOCK_FEEDBACK_ACTIONS = ["confirm", "reject", "pin", "unpin"];

/** 记忆正文单页码点数，与核心 `MemoryService::read` 的默认读页一致。 */
const MOCK_MEMORY_READ_PAGE = 2_000;

/** Agent 写工具白名单，与核心 `WRITE_TOOLS` 一致。 */
const MOCK_WRITE_TOOLS = [
  "info_capture",
  "info_update",
  "memory_upsert",
  "memory_feedback",
];

/**
 * 校验逐次写授权，与核心桌面 facade 同规则。
 *
 * 缺省或空数组 = 只读；名字去 trim 后必须属于写工具白名单；原始数组超过 4 个
 * （即去重前已超上限）与未知名字都抛同一个 `validation_error`。Mock 仍不执行
 * 任何写入：这里只让预览的失败路径与核心一致。
 */
function validateConfirmedTools(confirmedTools?: string[]): void {
  if (!confirmedTools || confirmedTools.length === 0) {
    return;
  }
  if (confirmedTools.length > MOCK_WRITE_TOOLS.length) {
    throw new DesktopBridgeError(
      "最多只能确认 4 个 Agent 写工具。",
      "validation_error",
      { field: "confirmed_tools" },
    );
  }
  for (const name of confirmedTools) {
    if (!MOCK_WRITE_TOOLS.includes(name.trim())) {
      throw new DesktopBridgeError(
        "确认的 Agent 写工具不在白名单内。",
        "validation_error",
        { field: "confirmed_tools" },
      );
    }
  }
}

/** 浏览器预览的演示模型目录：不联网，也不代表提供商真实列表。 */
const MOCK_MODEL_CATALOG: Record<ModelProviderKind, string[]> = {
  opencode_go: ["deepseek-v4.1-flash", "kimi-k3", "glm-5.3"],
  openai_compatible: ["gpt-4.1-mini", "gpt-4o", "text-embedding-3-small"],
  ollama: ["qwen2.5:7b", "llama3.2:3b", "bge-m3"],
};

/** 浏览器预览的内置 ONNX 模型目录，与核心目录的公开字段一致。 */
const MOCK_EMBEDDING_CATALOG: EmbeddingModelInfo[] = [
  {
    id: "bge-small-zh-v1.5",
    name: "BGE Small 中文",
    description: "体积最小、速度最快的中文模型，适合作为默认选择。",
    dimensions: 512,
    maxTokens: 512,
    languages: "中文",
    license: "MIT",
    licenseUrl: "https://huggingface.co/BAAI/bge-small-zh-v1.5",
    downloadBytes: 24_343_727,
    installed: false,
    selected: false,
    installedAt: null,
  },
  {
    id: "bge-m3",
    name: "BGE-M3 多语",
    description: "质量最好、支持 8192 上下文的多语模型；下载与内存占用较大。",
    dimensions: 1024,
    maxTokens: 8192,
    languages: "中文 / 英文 / 多语",
    license: "MIT",
    licenseUrl: "https://huggingface.co/BAAI/bge-m3",
    downloadBytes: 585_542_422,
    installed: false,
    selected: false,
    installedAt: null,
  },
  {
    id: "all-MiniLM-L6-v2",
    name: "MiniLM 英文",
    description: "最小的英文模型，速度快；中文内容不建议使用。",
    dimensions: 384,
    maxTokens: 256,
    languages: "英文",
    license: "Apache-2.0",
    licenseUrl: "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2",
    downloadBytes: 23_685_172,
    installed: false,
    selected: false,
    installedAt: null,
  },
];

/**
 * 浏览器预览的流水线工序定义。
 *
 * 数据来自核心导出的 `desktop/src/test/fixtures/pipeline-definitions.json`
 * （`cargo run -p inflow-core --bin export -- --fixtures desktop/src/test/fixtures`），
 * 与 `PipelineRegistry::builtin()` 的 id/ordinal/选项 key/kind/default/min/max
 * 逐字一致；Mock 不再手写第二份规则。导出给测试桩复用同一份定义。
 */
export const MOCK_PIPELINE_STAGE_DEFINITIONS: PipelineStageDefinition[] =
  pipelineDefinitionsFixture as unknown as PipelineStageDefinition[];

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
 * 分类计数由内存条目派生，叙事是显式演示数据，两者都不代表真实核心结果。
 */
export class MockDesktopBridge implements DesktopBridge {
  readonly info: DesktopBridgeInfo = {
    runtime: "mock",
    bridgeName: "MockDesktopBridge",
    storage: "memory",
    persistence: false,
    get description() {
      return t("mock.bridgeDesc");
    },
  };

  private items: LibraryItem[] = [];
  /**
   * 浏览器预览的密码保险箱：明文只在这个 Map 里，**不写 localStorage、不落
   * 磁盘、不进入条目正文**；`revealSecret` 是唯一读出明文的入口。
   *
   * 真实核心把密文留在 `secrets` 表；Mock 没有加密层，因此这里只模拟
   * “描述可检索、密钥按需返回”的可见行为，不代表真实保险箱强度。
   */
  private secrets = new Map<string, string>();
  /**
   * 演示叙事：只从内存条目派生成员关系，不做任何真实聚合或模型调用。
   * 随 seed 一起创建，删除条目时同步清理成员，避免出现悬空 itemIds。
   */
  private narratives: NarrativeSummary[] = [];
  private parsingSettings: ParsingSettings = { ...DEFAULT_PARSING_SETTINGS };
  private webToolsSettings: WebToolsSettings = { ...DEFAULT_WEB_TOOLS_SETTINGS };
  private webToolsApiKey: string | null = null;
  private subscriptionSettings: SubscriptionSettings = {
    ...DEFAULT_SUBSCRIPTION_SETTINGS,
  };
  private subscriptions: SubscriptionDto[] = [];
  private subscriptionRuns = new Map<string, SubscriptionRunDto[]>();
  private subscriptionExclusiveItems = new Map<string, Set<string>>();
  private subscriptionCredentials = new Set<string>();
  private subscriptionDigests: SubscriptionDigestDto[] = [];
  private subscriptionDigestRuns = new Map<string, SubscriptionDigestRunDto[]>();
  private subscriptionDigestItems = new Map<string, Set<string>>();
  private watchSettings: WatchSettings = {
    ...DEFAULT_WATCH_SETTINGS,
    extraIgnorePatterns: [...DEFAULT_WATCH_SETTINGS.extraIgnorePatterns],
  };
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
  /** 浏览器预览的 embedding 设置与内置模型安装状态（仅内存）。 */
  private embeddingSettings: EmbeddingSettingsView = {
    provider: "builtin_onnx",
    model: "bge-small-zh-v1.5",
    dimensions: 512,
    baseUrl: "",
    apiKeyEnv: "",
    device: "auto",
  };
  private installedEmbeddingModels = new Set<string>(["bge-small-zh-v1.5"]);
  private embeddingVector: EmbeddingVectorStatus = {
    generation: 3,
    indexGeneration: 2,
    providerId: "builtin_onnx",
    model: "bge-small-zh-v1.5",
    dimensions: 512,
    status: "ready",
    chunkCount: 12,
    expectedChunkCount: 12,
    pendingChunks: 0,
    usable: true,
    providerAvailable: true,
    lastError: null,
  };
  private agentRuns = new Map<string, MockAgentRun>();
  private searchHistory: SearchHistoryEntry[] = [];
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
  /**
   * 浏览器预览的记忆设置与条目；与核心一样只存在内存，刷新即丢失。
   *
   * 条目正文只在这个 Map 里，`memoryFind` 的列表投影永远不含它；
   * `memoryRead` 是读出正文的唯一入口。
   */
  private memorySettings: MemorySettingsView = {
    demandCollectionEnabled: true,
    storeQueryText: false,
    sessionPreferenceCandidates: false,
    settingsRevision: 1,
    defaults: true,
  };
  private memoryEntries: MemoryEntrySummary[] = [];
  private memoryBodies = new Map<string, string>();
  /**
   * 一次性确认令牌：只在内存里，不写 `localStorage`、不写日志；消费即删除。
   */
  private memoryTokens = new Map<string, { operation: string; used: boolean }>();
  private storageSettings: StorageSettings = {
    dataDir: "mock://memory/inflow",
    defaultDataDir: "mock://memory/inflow",
    configuredDataDir: "mock://memory/inflow",
    source: "default",
    canUpdate: true,
    restartRequired: false,
  };
  private sequence = 0;
  private folderSnapshots = new Map<string, FolderSnapshotView>();
  private folderEntries = new Map<string, FolderEntryDto[]>();
  private readonly latencyMs: number;
  private readonly onOpenMainWindow?: () => void;
  private readonly onHideQuickSearch?: () => void;
  private readonly onHandoffQuickSearch?: (input: QuickSearchHandoff) => void;
  private readonly now: () => Date;
  private quickSearchSettings: QuickSearchSettings = {
    enabled: true,
    shortcut: DEFAULT_QUICK_SEARCH_SHORTCUT,
    hideOnBlur: true,
    registered: false,
    conflictMessage: null,
    defaultShortcut: DEFAULT_QUICK_SEARCH_SHORTCUT,
  };
  private autostartSettings: AutostartSettings = {
    enabled: true,
    registered: false,
    supported: true,
    errorMessage: null,
  };
  private localeSettings: LocaleSettingsView | null = null;
  private contextMenuSettings: ContextMenuSettings = {
    enabled: true,
    includeBackground: true,
    registered: false,
    backgroundRegistered: false,
    supported: true,
    skippedInDev: false,
    errorMessage: null,
  };
  private browserBridgeSettings: BrowserBridgeSettings = {
    enabled: true,
    registered: false,
    supported: true,
    cliAvailable: true,
    extensionDirAvailable: false,
    builtinExtensionId: "aighemglggbcphhpfhmagdcjmmlfgdkn",
    customExtensionIds: [],
    skippedInDev: false,
    errorMessage: null,
  };
  private selectionCaptureSettings: SelectionCaptureSettings = {
    enabled: true,
    triggerMode: "auto",
    hotkey: DEFAULT_SELECTION_HOTKEY,
    defaultHotkey: DEFAULT_SELECTION_HOTKEY,
    hotkeyRegistered: false,
    hotkeyConflictMessage: null,
    clipboardFallback: true,
    ignoreFullscreen: true,
    minChars: 1,
    autoHideMs: 5000,
    excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
    defaultExcludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
    supported: true,
    active: false,
    skippedInDev: false,
    accessibilityRequired: false,
    accessibilityGranted: true,
    errorMessage: null,
  };
  private updateSettings: UpdateSettings = {
    channel: "stable",
    autoCheck: true,
    checkIntervalHours: 24,
    skippedVersion: null,
    lastCheckedAt: null,
    mirrorPrefix: null,
  };
  private updateStatus: UpdateStatus = {
    currentVersion: "0.1.15",
    installKind: "dev",
    channel: "stable",
    state: "idle",
    downloadedBytes: 0,
    totalBytes: 0,
    release: null,
    lastCheckedAt: null,
    errorMessage: null,
  };

  constructor(options: MockDesktopBridgeOptions = {}) {
    this.latencyMs = Math.max(0, options.latencyMs ?? 0);
    this.onOpenMainWindow = options.onOpenMainWindow;
    this.onHideQuickSearch = options.onHideQuickSearch;
    this.onHandoffQuickSearch = options.onHandoffQuickSearch;
    this.now = options.now ?? (() => new Date());

    if (options.seed ?? true) {
      this.items = buildSeedItems(this.now());
      // 叙事成员只引用上面这批演示条目；seed=false 时没有条目也就没有叙事。
      this.narratives = buildSeedNarratives(this.now());
      this.seedMemoryEntries();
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
    // 与核心同规则校验逐次写授权；Mock 仍然只读，不执行写入。
    validateConfirmedTools(input.confirmedTools);
    return this.buildAgentResult(input);
  }

  async agentStart(input: AgentStartInput): Promise<AgentRunStarted> {
    await this.wait();
    validateConfirmedTools(input.confirmedTools);
    const result = this.buildAgentResult(input);
    const answer = result.answer ?? "";
    const events: AgentStreamEvent[] = [
      { type: "tool", phase: "start", name: "info_search" },
      { type: "tool", phase: "end", name: "info_search", ok: true },
    ];
    if (result.presentation) {
      events.push({
        type: "tool",
        phase: "start",
        name: "ui_present",
      });
      events.push({
        type: "presentation",
        presentation: result.presentation,
      });
      events.push({
        type: "tool",
        phase: "end",
        name: "ui_present",
        ok: true,
      });
    }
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
    this.upsertAgentSearchHistory(
      input.question,
      result.sessionId,
      input.searchContext?.searchMode ?? "hybrid",
      {
        ...(input.searchContext?.category
          ? { category: input.searchContext.category }
          : {}),
        ...(input.searchContext?.tags && input.searchContext.tags.length > 0
          ? { tags: [...input.searchContext.tags] }
          : {}),
        ...(input.searchContext?.format
          ? { format: input.searchContext.format }
          : {}),
      },
      result.citations.length,
    );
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
        ...(message.presentation
          ? { presentation: structuredClone(message.presentation) }
          : {}),
      })),
    };
  }

  async listSearchHistory(
    options: { query?: string; limit?: number; offset?: number } = {},
  ): Promise<SearchHistoryPage> {
    await this.wait();
    const limit = Math.max(1, Math.min(200, options.limit ?? 50));
    const offset = Math.max(0, options.offset ?? 0);
    const filter = options.query?.trim().toLocaleLowerCase(getLocale()) ?? "";
    const filtered = this.searchHistory
      .filter(
        (entry) =>
          !filter || entry.query.toLocaleLowerCase(getLocale()).includes(filter),
      )
      .sort(
        (left, right) =>
          Number(right.pinned) - Number(left.pinned) ||
          right.updatedAt.localeCompare(left.updatedAt) ||
          right.id.localeCompare(left.id),
      );
    return {
      entries: filtered.slice(offset, offset + limit).map(cloneSearchHistory),
      total: filtered.length,
    };
  }

  async recordSearchHistory(
    input: RecordSearchHistoryInput,
  ): Promise<SearchHistoryEntry> {
    await this.wait();
    const query = input.query.trim();
    if (!query) {
      throw new DesktopBridgeError("搜索关键词不能为空。", "validation_error", {
        field: "query",
      });
    }
    const nowDate = this.now();
    const nowIso = nowDate.toISOString();
    const searchMode = input.searchMode?.trim().toLowerCase() || "hybrid";
    const filters: SearchHistoryFilters = cloneSearchFilters(input.filters);
    const resultCount = Math.max(0, input.resultCount ?? 0);

    const existing = this.findRecentSearchHistory(
      query,
      searchMode,
      filters,
      nowDate,
      ["agent", "instant_click"],
    );
    if (existing) {
      existing.clickedItemId = input.clickedItemId ?? existing.clickedItemId;
      existing.resultCount = resultCount;
      existing.updatedAt = nowIso;
      return cloneSearchHistory(existing);
    }

    const created: SearchHistoryEntry = {
      id: this.nextId(),
      query,
      kind: "instant_click",
      searchMode,
      filters,
      sessionId: null,
      clickedItemId: input.clickedItemId ?? null,
      resultCount,
      pinned: false,
      createdAt: nowIso,
      updatedAt: nowIso,
    };
    this.searchHistory.unshift(created);
    return cloneSearchHistory(created);
  }

  async pinSearchHistory(
    input: PinSearchHistoryInput,
  ): Promise<SearchHistoryEntry> {
    await this.wait();
    const entry = this.searchHistory.find((candidate) => candidate.id === input.id);
    if (!entry) {
      throw new DesktopBridgeError("搜索历史记录不存在。", "not_found");
    }
    entry.pinned = input.pinned;
    return cloneSearchHistory(entry);
  }

  async deleteSearchHistory(id: string): Promise<DeleteSearchHistoryResult> {
    await this.wait();
    const index = this.searchHistory.findIndex((candidate) => candidate.id === id);
    if (index < 0) {
      throw new DesktopBridgeError("搜索历史记录不存在。", "not_found");
    }
    const [removed] = this.searchHistory.splice(index, 1);
    if (
      removed.sessionId &&
      !this.searchHistory.some((other) => other.sessionId === removed.sessionId)
    ) {
      this.agentSessions.delete(removed.sessionId);
    }
    return { deletedId: id };
  }

  async clearSearchHistory(
    input: ClearSearchHistoryInput = { includePinned: false },
  ): Promise<ClearSearchHistoryResult> {
    await this.wait();
    const kept: SearchHistoryEntry[] = [];
    const removed: SearchHistoryEntry[] = [];
    for (const entry of this.searchHistory) {
      if (!input.includePinned && entry.pinned) {
        kept.push(entry);
      } else {
        removed.push(entry);
      }
    }
    this.searchHistory = kept;
    const keptSessions = new Set(
      kept.map((entry) => entry.sessionId).filter((sid): sid is string => Boolean(sid)),
    );
    for (const entry of removed) {
      if (entry.sessionId && !keptSessions.has(entry.sessionId)) {
        this.agentSessions.delete(entry.sessionId);
      }
    }
    return { clearedCount: removed.length };
  }

  private upsertAgentSearchHistory(
    rawQuery: string,
    sessionId: string,
    searchMode: string,
    filters: SearchHistoryFilters,
    resultCount: number,
  ): void {
    const query = rawQuery.trim();
    if (!query) {
      return;
    }
    const nowDate = this.now();
    const nowIso = nowDate.toISOString();
    const normalizedMode = searchMode.trim().toLowerCase();
    const normalizedFilters = cloneSearchFilters(filters);
    const normalizedCount = Math.max(0, resultCount);
    const existing = this.searchHistory.find(
      (entry) => entry.kind === "agent" && entry.sessionId === sessionId,
    );
    if (existing) {
      if (normalizedCount > 0) {
        existing.resultCount = normalizedCount;
      }
      existing.updatedAt = nowIso;
      return;
    }

    const adopted = this.findRecentSearchHistory(
      query,
      normalizedMode,
      normalizedFilters,
      nowDate,
      ["instant_click"],
    );
    if (adopted) {
      adopted.kind = "agent";
      adopted.sessionId = sessionId;
      if (normalizedCount > 0) {
        adopted.resultCount = normalizedCount;
      }
      adopted.updatedAt = nowIso;
      return;
    }

    this.searchHistory.unshift({
      id: this.nextId(),
      query,
      kind: "agent",
      searchMode: normalizedMode,
      filters: normalizedFilters,
      sessionId,
      clickedItemId: null,
      resultCount: normalizedCount,
      pinned: false,
      createdAt: nowIso,
      updatedAt: nowIso,
    });
  }

  private findRecentSearchHistory(
    query: string,
    searchMode: string,
    filters: SearchHistoryFilters,
    now: Date,
    kinds: SearchHistoryEntry["kind"][],
  ): SearchHistoryEntry | undefined {
    const filtersJson = JSON.stringify(filters);
    const tenMinutesMs = 10 * 60 * 1000;
    return this.searchHistory
      .filter(
        (entry) =>
          kinds.includes(entry.kind) &&
          entry.query === query &&
          entry.searchMode === searchMode &&
          JSON.stringify(entry.filters) === filtersJson &&
          now.getTime() - new Date(entry.updatedAt).getTime() <= tenMinutesMs,
      )
      .sort(
        (left, right) =>
          right.updatedAt.localeCompare(left.updatedAt) ||
          right.createdAt.localeCompare(left.createdAt) ||
          right.id.localeCompare(left.id),
      )[0];
  }

  async getMemorySettings(): Promise<MemorySettingsView> {
    await this.wait();
    return { ...this.memorySettings };
  }

  async updateMemorySettings(
    input: MemorySettingsInput,
  ): Promise<MemorySettingsView> {
    await this.wait();
    if (
      input.demandCollectionEnabled === undefined &&
      input.storeQueryText === undefined &&
      input.sessionPreferenceCandidates === undefined
    ) {
      throw new DesktopBridgeError("至少需要一个记忆设置字段。", "validation_error", {
        field: "settings",
      });
    }
    this.memorySettings = {
      demandCollectionEnabled:
        input.demandCollectionEnabled ?? this.memorySettings.demandCollectionEnabled,
      storeQueryText:
        input.storeQueryText ?? this.memorySettings.storeQueryText,
      sessionPreferenceCandidates:
        input.sessionPreferenceCandidates ??
        this.memorySettings.sessionPreferenceCandidates,
      settingsRevision: this.memorySettings.settingsRevision + 1,
      defaults: false,
    };
    return { ...this.memorySettings };
  }

  async memoryRequestConfirmation(
    input: MemoryConfirmationInput,
  ): Promise<MemoryConfirmationResult> {
    await this.wait();
    // 与核心一致的确认操作白名单；Mock 只签发票，不执行副作用。
    if (!MOCK_CONFIRMATION_OPERATIONS.includes(input.operation)) {
      throw new DesktopBridgeError("未知的一次性确认操作。", "validation_error", {
        field: "operation",
      });
    }
    const token = `mock-token-${this.nextId()}`;
    this.memoryTokens.set(token, { operation: input.operation, used: false });
    return { token, operation: input.operation };
  }

  async memoryClearBehaviorHistory(
    input: MemoryClearBehaviorHistoryInput,
  ): Promise<MemoryClearBehaviorHistoryResult> {
    await this.wait();
    const issued = this.memoryTokens.get(input.confirmationToken);
    if (
      !issued ||
      issued.used ||
      issued.operation !== "memory_clear_behavior_history"
    ) {
      throw new DesktopBridgeError(
        "一次性确认令牌无效或已使用。",
        "memory_confirmation_required",
      );
    }
    // 令牌一次性：消费即删除，重放与核心一样失败关闭。
    this.memoryTokens.delete(input.confirmationToken);
    return {
      clearedEvents: 0,
      clearedDerivedDemands: 0,
      keptEntries: this.memoryEntries.length,
      occurredAt: this.now().toISOString(),
    };
  }

  async memoryFind(
    options: { limit?: number; cursor?: string } = {},
  ): Promise<MemoryEntryPage> {
    await this.wait();
    const limit = options.limit ?? 20;
    if (!Number.isInteger(limit) || limit < 1 || limit > 100) {
      throw new DesktopBridgeError("limit 必须是 1–100 的整数。", "validation_error", {
        field: "limit",
      });
    }
    const offset = this.memoryCursorOffset(options.cursor);
    const entries = this.memoryEntries
      .slice(offset, offset + limit)
      .map((entry) => ({ ...entry }));
    const nextOffset = offset + entries.length;
    return {
      entries,
      count: entries.length,
      limit,
      cursor:
        nextOffset < this.memoryEntries.length
          ? `mock-memory-cursor:${nextOffset}`
          : null,
    };
  }

  async memoryRead(
    reference: string,
    offset = 0,
  ): Promise<MemoryEntryDetail> {
    await this.wait();
    const entry = this.memoryEntries.find(
      (candidate) => candidate.ref === reference,
    );
    if (!entry) {
      throw new DesktopBridgeError("记忆引用无效或版本已变化。", "memory_invalid_ref");
    }
    // 与核心一致：按 Unicode 码点偏移切一页，读完时 nextOffset 为 null。
    const characters = Array.from(this.memoryBodies.get(entry.entryId) ?? "");
    const start = Math.min(Math.max(0, offset), characters.length);
    const end = Math.min(start + MOCK_MEMORY_READ_PAGE, characters.length);
    return {
      entry: { ...entry },
      content: characters.slice(start, end).join(""),
      // Mock 不保留历史版本：已知的引用都指向当前版本。
      current: true,
      nextOffset: end < characters.length ? end : null,
    };
  }

  async memoryFeedback(
    input: MemoryFeedbackInput,
  ): Promise<MemoryEntrySummary> {
    await this.wait();
    const index = this.memoryEntries.findIndex(
      (candidate) => candidate.entryId === input.entryId,
    );
    if (index < 0) {
      throw new DesktopBridgeError("记忆条目不存在。", "memory_not_found");
    }
    if (!MOCK_FEEDBACK_ACTIONS.includes(input.action)) {
      throw new DesktopBridgeError("未知的记忆反馈操作。", "validation_error", {
        field: "action",
      });
    }
    const entry = this.memoryEntries[index];
    if (entry.revision !== input.expectedRevision) {
      throw new DesktopBridgeError("记忆条目版本冲突。", "memory_revision_conflict");
    }
    const revision = entry.revision + 1;
    const updated: MemoryEntrySummary = {
      ...entry,
      status:
        input.action === "reject"
          ? "rejected"
          : input.action === "confirm"
            ? "active"
            : entry.status,
      pinned:
        input.action === "pin"
          ? true
          : input.action === "unpin"
            ? false
            : entry.pinned,
      // reject 清掉确认；confirm 建立确认；pin/unpin 保留原有确认（与核心一致）。
      userConfirmed:
        input.action === "reject"
          ? false
          : input.action === "confirm"
            ? true
            : entry.userConfirmed,
      revision,
      updatedAt: this.now().toISOString(),
      // 引用绑定版本：旧引用不会读到新版本。
      ref: `mock-mem:${entry.entryId}:${revision}`,
    };
    this.memoryEntries[index] = updated;
    return { ...updated };
  }

  /** Mock 的记忆游标：只是条目偏移，越界或未知都按核心的过期错误处理。 */
  private memoryCursorOffset(cursor?: string): number {
    if (!cursor) {
      return 0;
    }
    const prefix = "mock-memory-cursor:";
    const raw = cursor.startsWith(prefix)
      ? Number(cursor.slice(prefix.length))
      : Number.NaN;
    if (
      !Number.isInteger(raw) ||
      raw < 0 ||
      raw > this.memoryEntries.length
    ) {
      throw new DesktopBridgeError("记忆游标已过期。", "memory_cursor_expired");
    }
    return raw;
  }

  /** 浏览器预览的演示记忆条目：正文只在内存，随实例销毁。 */
  private seedMemoryEntries(): void {
    const now = this.now();
    const seeded: Array<{
      id: string;
      kind: string;
      status: string;
      origin: string;
      intent: string | null;
      evidenceState: string;
      body: string;
      confirmed: boolean;
    }> = [
      {
        id: "mem-preference-1",
        kind: "preference",
        status: "active",
        origin: "user",
        intent: "organize",
        evidenceState: "supported",
        body: "偏好演示：回答先给结论，再给要点。",
        confirmed: true,
      },
      {
        id: "mem-note-1",
        kind: "note",
        status: "active",
        origin: "user",
        intent: null,
        evidenceState: "missing",
        body: "笔记演示：周报在每周五下午提交。",
        confirmed: false,
      },
      {
        id: "mem-candidate-1",
        kind: "preference",
        status: "candidate",
        origin: "rule",
        intent: null,
        evidenceState: "supported",
        body: "候选演示：会话结束后生成的偏好候选，等待用户确认。",
        confirmed: false,
      },
    ];
    this.memoryEntries = seeded.map((entry, index) => {
      this.memoryBodies.set(entry.id, entry.body);
      return {
        entryId: entry.id,
        kind: entry.kind,
        status: entry.status,
        origin: entry.origin,
        isDerived: entry.origin === "rule",
        pinned: false,
        userConfirmed: entry.confirmed,
        intent: entry.intent,
        evidenceState: entry.evidenceState,
        revision: 1,
        updatedAt: new Date(now.getTime() - index * 60_000).toISOString(),
        ref: `mock-mem:${entry.id}:1`,
      };
    });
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
      ...(result.presentation
        ? { presentation: structuredClone(result.presentation) }
        : {}),
      createdAt: now,
    });
    session.updatedAt = now;
    run.assistantSaved = true;
  }

  private buildAgentResult(
    input: AgentAskInput | AgentStartInput,
  ): AgentAskResult {
    const question = input.question.trim();
    if (!question) {
      throw new DesktopBridgeError("问题不能为空。", "invalid_input");
    }

    const searchContext =
      "searchContext" in input ? input.searchContext : undefined;
    const liveIds = new Set(searchContext?.liveHitItemIds ?? []);

    const tokens = question
      .toLocaleLowerCase(getLocale())
      .split(/\s+/)
      .filter(Boolean);
    const directMatches = this.items.filter((item) =>
      tokens.some((token) => matchesToken(item, token)),
    );
    // 优先补充实时结果之外的新条目，再合并直接命中。
    const extraMatches = directMatches.filter((item) => !liveIds.has(item.id));
    const ordered = [
      ...extraMatches,
      ...directMatches.filter((item) => liveIds.has(item.id)),
    ];
    const matches = ordered.slice(0, 4);
    const citations = matches.map((item, index) => ({
      index: index + 1,
      itemId: item.id,
      documentId: `${item.id}-document`,
      chunkId: `${item.id}-chunk-0`,
      title: item.title,
      sourceLocator: item.source.location ?? item.source.label,
      snippet: item.content.slice(0, 180),
    }));

    const presentation = buildMockPresentation(
      question,
      matches,
      liveIds,
    );

    return {
      sessionId: input.sessionId ?? this.nextId(),
      mode: "mock",
      status: matches.length > 0 ? "answered" : "no_answer",
      answer:
        matches.length > 0
          ? `这是仅基于当前内存条目的演示回答：找到${matches
              .map((item, index) => `「${item.title}」[${index + 1}]`)
              .join("、")}。请打开引用核对原文。`
          : "当前内存条目中没有找到足够依据。这条演示回答不会写入磁盘。",
      steps: 1,
      citations,
      ...(presentation ? { presentation } : {}),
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
    // 客户端校验只保留一份：规则与文案由 providerRules 提供，与面板同源。
    const validation = validateProviderInputs(providers, activeProvider);
    if (validation) {
      throw new DesktopBridgeError(validation, "invalid_input");
    }
    const kept = new Set(providers.map((provider) => provider.id.trim()));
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
      // 旧调用方可能不带该字段；Mock 与核心一样缺省为 auto / true。
      reasoningEffort: provider.reasoningEffort ?? "auto",
      visionEnabled: provider.visionEnabled ?? true,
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
        // 读取 DTO 保证 string / boolean：内存里的旧草稿缺字段时回落默认值。
        reasoningEffort: provider.reasoningEffort ?? "auto",
        visionEnabled: provider.visionEnabled ?? true,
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

    const securityLevel = input.securityLevel ?? "normal";
    const cloudPolicy =
      input.cloudPolicy ??
      (securityLevel === "private" ? "local_only" : "cloud_allowed");
    if (securityLevel === "private" && cloudPolicy === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private content requires cloud_policy = local_only",
        "validation_error",
        { field: "cloud_policy", reason: "private_requires_local_only" },
      );
    }

    const extracted = extractTextLinks(input.text);
    if (extracted.onlySingleLink && extracted.urls.length === 1) {
      const captured = await this.captureUrl({
        url: extracted.urls[0],
        title: input.title,
        securityLevel,
        cloudPolicy,
        enqueueFetch: true,
      });
      return { item: captured.item, jobId: captured.jobId };
    }

    const timestamp = this.now().toISOString();
    const explicitTitle = input.title?.trim();
    const newChildren: LibraryItem[] = [];
    const linkedWebpages: NonNullable<LibraryItem["linkedWebpages"]> = [];

    for (const url of extracted.urls) {
      let child = this.items.find(
        (existing) =>
          existing.primaryType === "webpage" &&
          !existing.hasSecret &&
          existing.securityLevel === securityLevel &&
          existing.source.kind === "url" &&
          existing.source.location === url,
      );
      if (!child) {
        let host = safeHostname(url);
        let derivedTitle = host;
        try {
          const parsed = new URL(url);
          host = parsed.hostname;
          derivedTitle =
            parsed.pathname && parsed.pathname !== "/"
              ? `${parsed.hostname}${parsed.pathname}`
              : parsed.hostname;
        } catch {
          // 保留 safeHostname 兜底
        }
        child = {
          id: this.nextId(),
          title: derivedTitle,
          primaryType: "webpage",
          content: `已保存网页链接：${url}`,
          summary: `${host} 网页摘要（预览模式）`,
          tags: [],
          category: "参考",
          format: "html",
          source: {
            kind: "url",
            label: host,
            location: url,
          },
          securityLevel,
          cloudPolicy,
          hasSecret: false,
          saveMode: "inline",
          createdAt: timestamp,
          updatedAt: timestamp,
          revision: 1,
        };
        newChildren.push(child);
      }

      linkedWebpages.push({
        itemId: child.id,
        url,
        title: child.title,
        ...(child.summary ? { summary: child.summary } : {}),
        fetched: child.content.trim().length > 0,
        ...(child.assetPreview
          ? { assetPreview: { ...child.assetPreview } }
          : {}),
      });
    }

    const item: LibraryItem = {
      id: this.nextId(),
      title: explicitTitle || deriveTitle(text),
      primaryType: "note",
      content: text,
      tags: normalizeTags(input.tags ?? []),
      category: MOCK_DEFAULT_CATEGORY,
      format: "text",
      source: { kind: "text", label: "手动输入", labelKind: "manual" },
      securityLevel,
      cloudPolicy,
      hasSecret: false,
      saveMode: "inline",
      ...(linkedWebpages.length > 0 ? { linkedWebpages } : {}),
      createdAt: timestamp,
      updatedAt: timestamp,
      revision: 1,
    };

    // 新条目与新抓取的子网页一起置顶，避免列表被示例数据淹没。
    this.items = [item, ...newChildren, ...this.items];
    return { item: cloneItem(item), jobId: null };
  }

  /** 浏览器预览收入网页链接：兼容无协议前缀链接并校验 HTTP(S) URL 与策略，在内存生成网页条目。 */
  async captureUrl(input: CaptureUrlInput): Promise<CaptureUrlResult> {
    await this.wait();

    const rawUrl = input.url.trim();
    if (!rawUrl) {
      throw new DesktopBridgeError("网页链接不能为空。", "invalid_url");
    }
    const normalizedLoose = normalizeLooseHttpUrl(rawUrl);
    if (!normalizedLoose) {
      throw new DesktopBridgeError(
        "请输入有效的 HTTP(S) 网页链接。",
        "invalid_url",
      );
    }
    let parsed: URL;
    try {
      parsed = new URL(normalizedLoose);
    } catch {
      throw new DesktopBridgeError(
        "请输入有效的 HTTP(S) 网页链接。",
        "invalid_url",
      );
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new DesktopBridgeError(
        "仅支持收入 http:// 或 https:// 网页链接。",
        "invalid_url",
      );
    }
    if (input.securityLevel === "secret") {
      throw new DesktopBridgeError(
        "秘密级别需要独立保险库，网页链接不支持 secret。",
        "secret_not_supported",
      );
    }
    const securityLevel = input.securityLevel ?? "normal";
    const cloudPolicy =
      input.cloudPolicy ??
      (securityLevel === "private" ? "local_only" : "cloud_allowed");
    if (securityLevel === "private" && cloudPolicy === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private content requires cloud_policy = local_only",
        "validation_error",
        { field: "cloud_policy", reason: "private_requires_local_only" },
      );
    }

    const timestamp = this.now().toISOString();
    const normalizedUrl = parsed.toString();
    const defaultTitle =
      parsed.pathname && parsed.pathname !== "/"
        ? `${parsed.hostname}${parsed.pathname}`
        : parsed.hostname;
    const item: LibraryItem = {
      id: this.nextId(),
      title: input.title?.trim() || defaultTitle,
      primaryType: "webpage",
      content: "",
      tags: [],
      category: "参考",
      format: "html",
      source: {
        kind: "url",
        label: parsed.hostname,
        location: normalizedUrl,
      },
      securityLevel,
      cloudPolicy,
      hasSecret: false,
      saveMode: "inline",
      createdAt: timestamp,
      updatedAt: timestamp,
      revision: 1,
    };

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

  /**
   * 内存密码收入：描述是普通条目正文，密钥只进 `secrets` Map。
   *
   * 描述走与 `captureText` 相同的内存路径（可被列表/搜索命中），返回的
   * `{ item, jobId: null }` 只含描述条目；缺省 `securityLevel=normal`、
   * `cloudPolicy=cloud_allowed`（仅作用于描述，密码本体绝不上传；显式
   * `securityLevel=private` 时缺省 `local_only` 且拒绝 `cloud_allowed`），
   * 与真实核心一致。浏览器预览不运行后台 Worker，因此 `jobId` 恒为 null，
   * 也不伪造嵌入任务。
   */
  async captureSecret(
    input: CaptureSecretInput,
  ): Promise<CaptureSecretResult> {
    await this.wait();

    const description = input.description.trim();
    if (!description) {
      throw new DesktopBridgeError("描述不能为空。", "invalid_input");
    }
    if (!input.secret.trim()) {
      throw new DesktopBridgeError("密码不能为空。", "invalid_input");
    }
    if (input.securityLevel === "secret") {
      throw new DesktopBridgeError(
        "秘密级别需要独立保险库，请用密码模式保存。",
        "secret_not_supported",
      );
    }
    const securityLevel = input.securityLevel ?? "normal";
    const cloudPolicy =
      input.cloudPolicy ??
      (securityLevel === "private" ? "local_only" : "cloud_allowed");
    if (securityLevel === "private" && cloudPolicy === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private content requires cloud_policy = local_only",
        "validation_error",
        { field: "cloud_policy", reason: "private_requires_local_only" },
      );
    }

    const timestamp = this.now().toISOString();
    const explicitTitle = input.title?.trim();
    const item: LibraryItem = {
      id: this.nextId(),
      title: explicitTitle || deriveTitle(description),
      primaryType: "note",
      content: description,
      tags: [],
      category: MOCK_DEFAULT_CATEGORY,
      format: "text",
      source: { kind: "text", label: "手动输入", labelKind: "manual" },
      securityLevel,
      cloudPolicy,
      hasSecret: true,
      saveMode: "inline",
      createdAt: timestamp,
      updatedAt: timestamp,
      revision: 1,
    };

    this.secrets.set(item.id, input.secret);
    this.items = [item, ...this.items];
    return { item: cloneItem(item), jobId: null };
  }

  async searchItems(
    input: {
      query?: string;
      limit?: number;
      category?: string;
      tags?: string[];
    } = {},
  ): Promise<SearchItemsResult> {
    await this.wait();

    const query = (input.query ?? "").trim();
    const tokens = query.toLocaleLowerCase(getLocale()).split(/\s+/).filter(Boolean);
    const limit = Math.max(1, input.limit ?? DEFAULT_SEARCH_LIMIT);
    // 类别是精确匹配（区分大小写，与存储里的原文一致）；省略或空白表示不过滤。
    // Mock 不复刻核心对空白类别的 validation_error。
    const category = input.category?.trim() || null;
    // 标签是“全部包含”的 AND 过滤，比较时忽略大小写；省略或空数组不过滤。
    const requiredTags = (input.tags ?? [])
      .map((tag) => tag.trim())
      .filter(Boolean)
      .map((tag) => tag.toLocaleLowerCase(getLocale()));

    const matched = this.items
      .filter(
        (item) =>
          (!category || item.category === category) &&
          requiredTags.every((required) =>
            item.tags.some(
              (tag) => tag.toLocaleLowerCase(getLocale()) === required,
            ),
          ) &&
          tokens.every((token) => matchesToken(item, token)),
      )
      .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));

    return {
      items: matched.slice(0, limit).map(cloneItem),
      total: matched.length,
      query,
    };
  }

  /** 由内存条目派生分类计数：跳过已删除与空类别，按 count DESC, name ASC。 */
  async listCategories(): Promise<CategorySummary[]> {
    await this.wait();
    return categoryCounts(this.items);
  }

  /**
   * 一页演示叙事：最近更新在前，`offset`/`limit` 按核心语义分页。
   *
   * 与真实核心不同，Mock 对越界 `limit` 直接夹到 1–200 而不是报
   * `validation_error`（Mock 不复刻核心的业务校验）；`seed=false` 时为空数组。
   */
  async listNarratives(
    options: { limit?: number; offset?: number } = {},
  ): Promise<NarrativeSummary[]> {
    await this.wait();
    const limit = Math.max(
      1,
      Math.min(MAX_NARRATIVE_LIMIT, options.limit ?? DEFAULT_NARRATIVE_LIMIT),
    );
    const offset = Math.max(0, options.offset ?? 0);
    return sortNarratives(this.narratives)
      .slice(offset, offset + limit)
      .map(cloneNarrative);
  }

  async getItem(id: string): Promise<LibraryItem | null> {
    await this.wait();
    const item = this.items.find((candidate) => candidate.id === id);
    return item ? cloneItem(item) : null;
  }

  /**
   * 内存混合检索：**仅内存、不持久化**，也不做向量。
   *
   * 三种 `mode` 都退化为同一个不区分大小写的子串匹配（覆盖标题、正文、标签
   * 与分类），因此这里没有可降级的通道，`degraded` 恒为 false——这不是核心
   * 的降级语义，只是 Mock 没有向量通道；`score` 固定为 1。
   *
   * `category` 是精确过滤（区分大小写，与存储原文一致），`tags` 是全部包含的
   * AND 过滤。`limit` 缺省 20 并夹到 1–100（Mock 不复刻核心对越界 limit 的
   * `validation_error`）；未知 `mode` 仍明确报错，不把未知模式当作可用检索。
   * 空白 query 等价于不过滤，与 `searchItems` 的空查询语义一致。
   */
  async searchHybrid(input: HybridSearchInput): Promise<HybridSearchResult> {
    await this.wait();

    const mode = (input.mode ?? "hybrid").trim().toLowerCase();
    if (mode !== "hybrid" && mode !== "fts" && mode !== "vector") {
      throw new DesktopBridgeError("未知的检索模式。", "validation_error");
    }
    const query = input.query.trim();
    const tokens = query
      .toLocaleLowerCase(getLocale())
      .split(/\s+/)
      .filter(Boolean);
    const limit = Math.max(
      1,
      Math.min(MAX_HYBRID_LIMIT, input.limit ?? DEFAULT_HYBRID_LIMIT),
    );
    const category = input.category?.trim() || null;
    const requiredTags = (input.tags ?? [])
      .map((tag) => tag.trim())
      .filter(Boolean);

    const matched = this.items
      .filter(
        (item) =>
          (!category || item.category === category) &&
          requiredTags.every((tag) => item.tags.includes(tag)) &&
          tokens.every((token) => matchesHybridToken(item, token)),
      )
      .sort(
        (left, right) =>
          right.updatedAt.localeCompare(left.updatedAt) ||
          left.id.localeCompare(right.id),
      );

    const hits = matched.slice(0, limit).map(hybridHit);
    return {
      query,
      mode,
      count: hits.length,
      degraded: false,
      degradedReason: null,
      hits,
    };
  }

  /**
   * 内存实体检索：**仅内存、不持久化**，也不做嵌入。
   *
   * 分类与标签都从当前内存条目派生（空白 label 跳过、已删条目自然不计入），
   * `narrative` 直接返回空结果，因为 Mock 不做叙事嵌入也不编造叙事命中。
   * 匹配是 label 上的不区分大小写子串匹配，`score` 固定为 1；`providerId` /
   * `model` / `dimensions` 显式标成 mock 词面身份，界面不会把这些分数当成
   * 真实嵌入结果。
   *
   * `limit` 缺省 10 并夹到 1–100（Mock 不复刻核心的 `validation_error`）；
   * `total` 是该 kind 下仍在用的 label 总数，不受本页裁剪影响。空白 query
   * 等价于不过滤；未知 `kind` 明确报错。
   */
  async semanticEntitySearch(
    input: EntitySearchInput,
  ): Promise<EntitySearchResult> {
    await this.wait();

    const kind = input.kind.trim().toLowerCase();
    if (kind !== "category" && kind !== "tag" && kind !== "narrative") {
      throw new DesktopBridgeError("未知的实体类型。", "validation_error");
    }
    const query = input.query.trim();
    const limit = Math.max(
      1,
      Math.min(MAX_ENTITY_LIMIT, input.limit ?? DEFAULT_ENTITY_LIMIT),
    );
    const identity = {
      query,
      kind,
      // 词面命中没有嵌入模型：身份字段如实标成 mock，不冒用内置模型名。
      providerId: "mock",
      model: "mock-lexical",
      dimensions: 0,
    };
    if (kind === "narrative") {
      return { ...identity, total: 0, hits: [] };
    }

    const needle = query.toLocaleLowerCase(getLocale());
    const counts = entityLabelCounts(this.items, kind);
    const hits = [...counts.entries()]
      .filter(
        ([label]) =>
          !needle || label.toLocaleLowerCase(getLocale()).includes(needle),
      )
      .sort(([left], [right]) => compareLabels(left, right))
      .slice(0, limit)
      .map(
        ([label, itemCount]): EntitySearchHit => ({
          kind,
          key: label,
          score: MOCK_HIT_SCORE,
          // 分类/标签的 label 就是它的可读投影；summary 不编造。
          title: label,
          summary: null,
          itemCount,
        }),
      );
    return { ...identity, total: counts.size, hits };
  }

  /**
   * 从内存条目中删除一条；列表、搜索、分类计数与 total 都由同一份 `items`
   * 派生，因此删除后自动同步。叙事成员同步清理：被删条目不再出现在
   * `itemIds` 里，失去全部成员的演示叙事一并移除，不留悬空成员。
   * 未知/已删除条目与真实核心一样明确报错。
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
    this.narratives = this.narratives
      .map((narrative) => ({
        ...narrative,
        itemIds: narrative.itemIds.filter((id) => id !== itemId),
      }))
      .filter((narrative) => narrative.itemIds.length > 0);
    return { itemId };
  }

  /**
   * 内存预览重新分析：校验条目存在并按类型返回对应任务类型与模拟任务 id。
   * 浏览器预览不运行后台 Worker，不会伪造模型分析结果。
   */
  async reanalyzeItem(itemId: string): Promise<ReanalyzeItemResult> {
    await this.wait();
    const index = this.items.findIndex((entry) => entry.id === itemId);
    if (index < 0) {
      throw new DesktopBridgeError(
        "条目不存在或已被删除。",
        "item_not_found",
      );
    }
    const item = this.items[index];
    const isFolder =
      item.primaryType === "folder" || item.source.kind === "folder";
    const isWebpage =
      item.primaryType === "webpage" ||
      (item.primaryType !== "image" && item.source.kind === "url");
    if (
      !isFolder &&
      !isWebpage &&
      !item.hasSecret &&
      item.primaryType === "note" &&
      item.saveMode === "inline"
    ) {
      const extracted = extractTextLinks(item.content);
      if (extracted.onlySingleLink && extracted.urls.length === 1) {
        const url = extracted.urls[0];
        let host = safeHostname(url);
        let defaultTitle = host;
        try {
          const parsed = new URL(url);
          host = parsed.hostname;
          defaultTitle =
            parsed.pathname && parsed.pathname !== "/"
              ? `${parsed.hostname}${parsed.pathname}`
              : parsed.hostname;
        } catch {
          // 保留 safeHostname 兜底
        }
        const trimmedContent = item.content.trim();
        const keepCustomTitle =
          item.title !== trimmedContent &&
          item.title !== url &&
          item.title !== defaultTitle &&
          item.title !== "未命名笔记";
        const { linkedWebpages: _cleared, ...base } = item;
        const promoted: LibraryItem = {
          ...base,
          primaryType: "webpage",
          format: "html",
          title: keepCustomTitle ? item.title : defaultTitle,
          summary: `${host} 网页摘要（预览模式）`,
          category: "参考",
          tags: [],
          source: {
            kind: "url",
            label: host,
            location: url,
          },
          updatedAt: this.now().toISOString(),
        };
        this.items[index] = promoted;
        return {
          item: cloneItem(promoted),
          jobId: this.nextId(),
          jobType: "fetch_webpage",
          alreadyActive: false,
        };
      }
    }
    const jobType = isFolder
      ? "analyze_folder"
      : isWebpage
        ? "fetch_webpage"
        : item.saveMode === "managed" || item.saveMode === "reference"
          ? "parse_document"
          : "process_pipeline";
    return {
      item: cloneItem(item),
      jobId: this.nextId(),
      jobType,
      alreadyActive: false,
    };
  }

  /**
   * 内存条目纠错：**仅内存、不持久化**。
   *
   * 与核心同一顺序：缺失条目 `item_not_found` → 过期 `expectedRevision`
   * `revision_conflict`（写前拒绝，一个字段都不改）→ 未知 `cloudPolicy`
   * `validation_error`。只写 `input` 里出现的字段，其余字段保持原值；
   * 成功后 `revision + 1` 并刷新 `updatedAt`，返回写后读回的副本。
   *
   * `summary` 在核心落在条目的存储元数据里，桌面 `LibraryItem` 不含该字段，
   * 因此 Mock 接受它但没有可回显的位置（与真实读回形状一致）。
   */
  async updateItem(input: UpdateItemInput): Promise<LibraryItem> {
    await this.wait();

    const index = this.items.findIndex((item) => item.id === input.itemId);
    if (index < 0) {
      throw new DesktopBridgeError(
        "条目不存在或已被删除。",
        "item_not_found",
      );
    }
    const current = this.items[index];
    if (current.revision !== input.expectedRevision) {
      throw new DesktopBridgeError(
        "条目已被其他修改更新，请重新读取后再试。",
        "revision_conflict",
      );
    }
    // `cloudPolicy` 是 wire 字符串：`secret` 不是策略值，未知 token 明确报错。
    const cloudPolicy =
      input.cloudPolicy === undefined
        ? undefined
        : wireCloudPolicy(input.cloudPolicy);

    const updated: LibraryItem = {
      ...current,
      tags: [...current.tags],
      source: { ...current.source },
      revision: current.revision + 1,
      updatedAt: this.now().toISOString(),
    };
    if (input.title !== undefined) {
      updated.title = input.title;
    }
    if (input.category !== undefined) {
      updated.category = input.category;
    }
    if (input.tags !== undefined) {
      updated.tags = [...input.tags];
    }
    if (cloudPolicy !== undefined) {
      updated.cloudPolicy = cloudPolicy;
    }
    this.items[index] = updated;
    return cloneItem(updated);
  }

  /**
   * 内存密码纠错：**仅内存、不持久化**。
   *
   * 判定顺序与 `updateItem` 一致：缺失条目 `item_not_found` → 过期
   * `expectedRevision` `revision_conflict`（写前拒绝）→ 两个字段都缺省
   * `validation_error`。改描述才前移 revision 并刷新 `updatedAt`（正文变了），
   * 只换密钥只更新 `secrets`，条目 revision 与时间戳都不动。
   */
  async updateSecret(input: UpdateSecretInput): Promise<LibraryItem> {
    await this.wait();

    const index = this.items.findIndex((item) => item.id === input.itemId);
    if (index < 0) {
      throw new DesktopBridgeError(
        "条目不存在或已被删除。",
        "item_not_found",
      );
    }
    const current = this.items[index];
    if (current.revision !== input.expectedRevision) {
      throw new DesktopBridgeError(
        "条目已被其他修改更新，请重新读取后再试。",
        "revision_conflict",
      );
    }
    if (input.description === undefined && input.secret === undefined) {
      throw new DesktopBridgeError(
        "需要提供新的描述或密码。",
        "validation_error",
      );
    }
    const description = input.description?.trim();
    if (input.description !== undefined && !description) {
      throw new DesktopBridgeError("描述不能为空。", "validation_error");
    }
    if (input.secret !== undefined && !input.secret.trim()) {
      throw new DesktopBridgeError("密码不能为空。", "validation_error");
    }

    const updated: LibraryItem = {
      ...current,
      tags: [...current.tags],
      source: { ...current.source },
    };
    if (description !== undefined) {
      updated.content = description;
      updated.revision = current.revision + 1;
      updated.updatedAt = this.now().toISOString();
    }
    if (input.secret !== undefined) {
      this.secrets.set(updated.id, input.secret);
      updated.hasSecret = true;
    }
    this.items[index] = updated;
    return cloneItem(updated);
  }

  /**
   * 内存解密：唯一返回明文的入口，明文只来自 `secrets` 这个内存 Map。
   *
   * 缺失条目 `item_not_found`；没有密钥 `secret_store_error` 且
   * `details.reason = "no_secret"`（Mock 没有加密层，不会出现
   * `decrypt_failed` / `key_unavailable`，不伪造这两种原因）。
   */
  async revealSecret(itemId: string): Promise<RevealSecretResult> {
    await this.wait();

    if (!this.items.some((item) => item.id === itemId)) {
      throw new DesktopBridgeError(
        "条目不存在或已被删除。",
        "item_not_found",
      );
    }
    const secret = this.secrets.get(itemId);
    if (secret === undefined) {
      throw new DesktopBridgeError(
        "这个条目没有保存密码。",
        "secret_store_error",
        { reason: "no_secret" },
      );
    }
    return { secret };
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

  async deleteJob(_jobId: string): Promise<DeleteJobResult> {
    throw new DesktopBridgeError(
      "浏览器预览没有后台任务。",
      "not_found",
    );
  }

  async clearJobs(): Promise<ClearJobsResult> {
    return { clearedCount: 0 };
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
    const modelEnabled = this.parsingSettings.modelRenderer !== "off";
    return {
      ...DEFAULT_PARSING_STATUS,
      settings: { ...this.parsingSettings },
      model3d: {
        mode: this.parsingSettings.modelRenderer,
        engine: modelEnabled ? "builtin-software" : "null",
        available: modelEnabled,
        detail: modelEnabled
          ? `内置纯 Rust 软渲染器（${this.parsingSettings.modelSnapshotSize}px，2× SSAA）`
          : "3D model snapshot rendering is disabled (metadata only)",
      },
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

  async narrativesForItem(itemId: string): Promise<NarrativeSummary[]> {
    await this.wait();
    // 只按成员关系过滤演示叙事；未知条目自然返回空数组，不伪造叙事。
    return sortNarratives(
      this.narratives.filter((narrative) =>
        narrative.itemIds.includes(itemId),
      ),
    ).map(cloneNarrative);
  }

  /**
   * 由内存条目派生关联摘要：**仅内存、不持久化**，也不重建关系图。
   *
   * 真实核心的关联是关系表的派生结果；Mock 没有关系表，因此把共享分类或至少
   * 一个标签的其他内存条目当作候选对端——这正是 `relation_build` 的规则边。
   * 共享分类/标签从双方当前值算出（标签比较忽略大小写，证据保留左侧写法），
   * `score` 固定为同分类基础分 0.4，`semanticSimilarity` 恒为 null（Mock 没有
   * 向量通道），`otherTitle` 取对端标题、对端不存在时为 null。未知条目返回空
   * 数组，与核心一致；这里不写任何状态。
   */
  async relationsForItem(itemId: string): Promise<ItemRelationSummary[]> {
    await this.wait();
    const item = this.items.find((candidate) => candidate.id === itemId);
    if (!item) {
      return [];
    }

    const relations: ItemRelationSummary[] = [];
    for (const other of this.items) {
      if (other.id === item.id) {
        continue;
      }
      const shared = sharedCategory(item, other);
      const tags = sharedTags(item, other);
      if (!shared && tags.length === 0) {
        continue;
      }
      relations.push({
        relationId: `mock-relation-${item.id}-${other.id}`,
        otherItemId: other.id,
        otherTitle:
          this.items.find((candidate) => candidate.id === other.id)?.title ??
          null,
        kind: "related_to",
        score: MOCK_RELATION_SCORE,
        sharedCategory: shared,
        sharedTags: tags,
        semanticSimilarity: null,
      });
    }
    return relations.sort(
      (left, right) =>
        right.score - left.score ||
        (left.otherItemId < right.otherItemId
          ? -1
          : left.otherItemId > right.otherItemId
            ? 1
            : 0),
    );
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

  async getEmbeddingPage(): Promise<EmbeddingPage> {
    await this.wait();
    return this.embeddingPage();
  }

  async saveEmbeddingSettings(
    input: EmbeddingSettingsInput,
  ): Promise<EmbeddingPage> {
    await this.wait();
    const provider = input.provider.trim().toLowerCase();
    if (
      !["local_hashing", "builtin_onnx", "ollama", "openai_compatible"].includes(
        provider,
      )
    ) {
      throw new DesktopBridgeError("未知的嵌入提供商。", "validation_error");
    }
    let model = this.embeddingSettings.model;
    let dimensions = this.embeddingSettings.dimensions;
    let device = this.embeddingSettings.device;
    if (input.device !== undefined) {
      const nextDevice = input.device.trim().toLowerCase();
      if (nextDevice !== "auto" && nextDevice !== "cpu") {
        throw new DesktopBridgeError("未知的推理设备。", "validation_error");
      }
      device = nextDevice;
    }
    let baseUrl = "";
    let apiKeyEnv = "";
    if (provider === "builtin_onnx") {
      const spec = MOCK_EMBEDDING_CATALOG.find(
        (entry) => entry.id === (input.model ?? this.embeddingSettings.model),
      );
      if (!spec) {
        throw new DesktopBridgeError("未知的内置向量模型。", "validation_error");
      }
      if (!this.installedEmbeddingModels.has(spec.id)) {
        throw new DesktopBridgeError(
          "该内置模型尚未下载，请先下载再启用。",
          "validation_error",
        );
      }
      model = spec.id;
      dimensions = spec.dimensions;
    } else if (provider === "local_hashing") {
      model = "hashing-v2";
      dimensions = input.dimensions ?? 384;
    } else {
      model = (input.model ?? "").trim();
      if (!model) {
        throw new DesktopBridgeError(
          "请填写向量模型名称。",
          "validation_error",
        );
      }
      dimensions = input.dimensions ?? (provider === "ollama" ? 1024 : 1536);
      baseUrl = (
        input.baseUrl ??
        (provider === "ollama" ? "http://127.0.0.1:11434" : "")
      ).trim();
      if (provider === "openai_compatible" && !baseUrl) {
        throw new DesktopBridgeError(
          "OpenAI 兼容提供商需要 Base URL。",
          "validation_error",
        );
      }
      apiKeyEnv = (input.apiKeyEnv ?? "").trim();
    }
    this.embeddingSettings = {
      provider,
      model,
      dimensions,
      baseUrl,
      apiKeyEnv,
      device,
    };
    // 设置变了但 Mock 不会真的嵌入：把向量状态标成需要重建，重建按钮可恢复。
    this.embeddingVector = {
      ...this.embeddingVector,
      providerId: provider === "builtin_onnx" ? "builtin_onnx" : provider,
      model,
      dimensions,
      status: "empty",
      usable: false,
      pendingChunks: this.embeddingVector.expectedChunkCount,
      lastError: "设置已更改，需要重建向量",
    };
    return this.embeddingPage();
  }

  async downloadEmbeddingModel(_modelId: string): Promise<EmbeddingModelsStatus> {
    await this.wait();
    throw new DesktopBridgeError(
      "浏览器预览不支持下载模型；请在桌面应用中下载。",
      "unsupported_operation",
    );
  }

  async cancelEmbeddingModelDownload(): Promise<EmbeddingDownloadCancelResult> {
    return { cancelled: false };
  }

  async embeddingModelDownloadProgress(): Promise<EmbeddingDownloadProgress> {
    return {
      active: false,
      modelId: "",
      downloadedBytes: 0,
      totalBytes: 0,
      file: "",
      filesDone: 0,
      filesTotal: 0,
    };
  }

  async getVectorRebuildProgress(): Promise<EmbeddingRebuildProgress> {
    return { active: false, completedChunks: 0, totalChunks: 0 };
  }

  async deleteEmbeddingModel(modelId: string): Promise<EmbeddingModelsStatus> {
    await this.wait();
    if (
      this.embeddingSettings.provider === "builtin_onnx" &&
      this.embeddingSettings.model === modelId
    ) {
      throw new DesktopBridgeError(
        "使用中的内置模型不能删除，请先切换模型。",
        "validation_error",
      );
    }
    if (!this.installedEmbeddingModels.has(modelId)) {
      throw new DesktopBridgeError("该模型尚未安装。", "validation_error");
    }
    this.installedEmbeddingModels.delete(modelId);
    return this.embeddingPage().models;
  }

  async verifyEmbeddingModel(modelId: string): Promise<boolean> {
    await this.wait();
    return this.installedEmbeddingModels.has(modelId);
  }

  async getVectorStatus(): Promise<EmbeddingVectorStatus> {
    return { ...this.embeddingVector };
  }

  async rebuildVectorIndex(): Promise<EmbeddingVectorStatus> {
    await this.wait();
    const expected = this.embeddingVector.expectedChunkCount;
    this.embeddingVector = {
      ...this.embeddingVector,
      status: "ready",
      usable: true,
      pendingChunks: 0,
      chunkCount: expected,
      expectedChunkCount: expected,
      lastError: null,
    };
    return { ...this.embeddingVector };
  }

  private embeddingPage(): EmbeddingPage {
    const activeModel =
      this.embeddingSettings.provider === "builtin_onnx"
        ? this.embeddingSettings.model
        : null;
    const models = MOCK_EMBEDDING_CATALOG.map((model) => {
      const installed = this.installedEmbeddingModels.has(model.id);
      return {
        ...model,
        installed,
        selected: activeModel === model.id,
        installedAt: installed ? "2026-12-02T12:00:00Z" : null,
      };
    });
    return {
      settings: { ...this.embeddingSettings },
      models: {
        models,
        activeModel,
        downloading: false,
      },
      vector: { ...this.embeddingVector },
      // 浏览器预览不执行真实推理：会话未加载，activeDevice 只能是 null。
      runtime: {
        requestedDevice: this.embeddingSettings.device,
        activeDevice: null,
        fallbackReason: null,
      },
    };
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

  async pickFolder(): Promise<string | null> {
    await this.wait();
    return null;
  }

  async capturePath(path: string): Promise<CapturePathResult> {
    const trimmed = path.trim();
    const looksLikeFile = /\.[a-zA-Z0-9]{1,8}$/.test(trimmed);
    if (!looksLikeFile) {
      const folder = await this.captureFolder(trimmed);
      return {
        kind: "folder",
        item: folder.item,
        jobId: folder.jobId,
        deduplicated: folder.deduplicated,
      };
    }
    const file = await this.captureFile(trimmed);
    return {
      kind: "file",
      item: file.item,
      jobId: file.jobId,
      deduplicated: false,
    };
  }

  async captureFolder(path: string): Promise<CaptureFolderResult> {
    await this.wait();
    const normalized = path.trim();
    if (!normalized) {
      throw new DesktopBridgeError("文件夹路径不能为空。", "validation_error");
    }
    const existing = this.items.find(
      (item) =>
        item.primaryType === "folder" &&
        item.source.location?.toLowerCase() === normalized.toLowerCase(),
    );
    if (existing) {
      const jobId = this.nextId();
      return { item: cloneItem(existing), jobId, deduplicated: true };
    }
    const now = this.now().toISOString();
    const name =
      normalized.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || "本地文件夹";
    const id = this.nextId();
    const snapshotId = this.nextId();
    const entryReadmeId = this.nextId();
    const entryDocsId = this.nextId();
    const entrySpecId = this.nextId();
    const entryCoverId = this.nextId();
    const entries: FolderEntryDto[] = [
      {
        id: entryDocsId,
        relativePath: "docs",
        parentPath: "",
        name: "docs",
        entryKind: "dir",
        formatFamily: "dir",
        sizeBytes: 42_000,
        childCount: 1,
        mtime: now,
        depth: 1,
        importanceRank: 80,
        sampleStatus: "not_sampled",
        isPreviewableImage: false,
      },
      {
        id: entryReadmeId,
        relativePath: "README.md",
        parentPath: "",
        name: "README.md",
        entryKind: "file",
        extension: "md",
        formatFamily: "doc",
        sizeBytes: 3_200,
        childCount: 0,
        mtime: now,
        depth: 1,
        importanceRank: 1000,
        sampleStatus: "sampled",
        excerpt: `# ${name}\n\n演示文件夹概览与目录说明。`,
        isPreviewableImage: false,
      },
      {
        id: entryCoverId,
        relativePath: "cover.png",
        parentPath: "",
        name: "cover.png",
        entryKind: "file",
        extension: "png",
        formatFamily: "image",
        sizeBytes: 128_000,
        childCount: 0,
        mtime: now,
        depth: 1,
        importanceRank: 100,
        sampleStatus: "skipped_binary",
        isPreviewableImage: true,
      },
      {
        id: entrySpecId,
        relativePath: "docs/design.md",
        parentPath: "docs",
        name: "design.md",
        entryKind: "file",
        extension: "md",
        formatFamily: "doc",
        sizeBytes: 42_000,
        childCount: 0,
        mtime: now,
        depth: 2,
        importanceRank: 600,
        sampleStatus: "sampled",
        excerpt: "## 架构设计\n记录模块职责与交互流程。",
        isPreviewableImage: false,
      },
    ];
    const formatBreakdown = [
      { family: "doc", fileCount: 2, totalBytes: 45_200, ratio: 0.67 },
      { family: "image", fileCount: 1, totalBytes: 128_000, ratio: 0.33 },
    ];
    const overview = `包含项目文档与参考图片的综合文件夹「${name}」（内存演示）。`;
    const snapshot: FolderSnapshotView = {
      itemId: id,
      rootPath: normalized,
      health: "ok",
      hasSnapshot: true,
      snapshotId,
      revision: 1,
      fingerprint: "a".repeat(64),
      folderKind: "docs_collection",
      scanStatus: "complete",
      totalFiles: 3,
      totalDirs: 1,
      totalBytes: 173_200,
      indexedFiles: 3,
      sampledFiles: 2,
      skippedIgnored: 0,
      skippedUnreadable: 0,
      maxDepthReached: 2,
      latestMtime: now,
      scannedAt: now,
      techSignals: ["Markdown"],
      ignoredDirNames: [],
      recent7dFiles: 3,
      recent30dFiles: 3,
      secretFilesSkipped: 0,
      formatBreakdown,
      topExtensions: [
        { extension: "md", fileCount: 2, totalBytes: 45_200 },
        { extension: "png", fileCount: 1, totalBytes: 128_000 },
      ],
      topSubdirs: [
        { path: "docs", name: "docs", fileCount: 1, totalBytes: 42_000 },
      ],
      largestFiles: [
        {
          relativePath: "cover.png",
          name: "cover.png",
          sizeBytes: 128_000,
          formatFamily: "image",
        },
      ],
      analysis: {
        overview,
        purpose: "项目说明、设计文档与参考素材归档",
        structureNotes: [{ path: "docs/", role: "设计规范与架构文档目录" }],
        keyFindings: ["包含根目录说明文档与设计方案", "包含 1 张代表性参考图片"],
        recommendedFiles: [
          { path: "README.md", reason: "项目入口与快速了解" },
          { path: "docs/design.md", reason: "核心架构与设计文档" },
        ],
      },
      ruleSummary: overview,
      previewImages: [
        {
          entryId: entryCoverId,
          relativePath: "cover.png",
          name: "cover.png",
          sizeBytes: 128_000,
          extension: "png",
        },
      ],
      sampledEntries: entries.filter((e) => e.sampleStatus === "sampled"),
    };
    this.folderSnapshots.set(id, snapshot);
    this.folderEntries.set(id, entries);

    const item: LibraryItem = {
      id,
      title: name,
      primaryType: "folder",
      content: `# ${name}\n\n${overview}\n\n## [文件] README.md\n演示文件夹概览与目录说明。`,
      tags: ["设计"],
      category: "文件夹",
      format: "folder",
      source: { kind: "folder", label: name, location: normalized },
      securityLevel: "normal",
      cloudPolicy: "cloud_allowed",
      hasSecret: false,
      saveMode: "reference",
      folderSummary: {
        folderKind: "docs_collection",
        scanStatus: "complete",
        totalFiles: 3,
        totalDirs: 1,
        totalBytes: 173_200,
        sampledFiles: 2,
        overview,
        formatBreakdown,
      },
      createdAt: now,
      updatedAt: now,
      revision: 1,
    };
    this.items = [item, ...this.items];
    const jobId = this.nextId();
    return { item: cloneItem(item), jobId, deduplicated: false };
  }

  async getFolderSnapshot(itemId: string): Promise<FolderSnapshotView> {
    await this.wait();
    const existing = this.folderSnapshots.get(itemId);
    if (existing) {
      return structuredClone(existing);
    }
    const item = this.items.find((entry) => entry.id === itemId);
    if (!item || item.primaryType !== "folder") {
      throw new DesktopBridgeError("未找到该文件夹快照。", "item_not_found");
    }
    return {
      itemId,
      rootPath: item.source.location ?? "",
      health: "ok",
      hasSnapshot: false,
      totalFiles: 0,
      totalDirs: 0,
      totalBytes: 0,
      indexedFiles: 0,
      sampledFiles: 0,
      skippedIgnored: 0,
      skippedUnreadable: 0,
      maxDepthReached: 0,
      techSignals: [],
      ignoredDirNames: [],
      recent7dFiles: 0,
      recent30dFiles: 0,
      secretFilesSkipped: 0,
      formatBreakdown: [],
      topExtensions: [],
      topSubdirs: [],
      largestFiles: [],
      previewImages: [],
      sampledEntries: [],
    };
  }

  async listFolderEntries(
    input: ListFolderEntriesInput,
  ): Promise<FolderEntryPageDto> {
    await this.wait();
    const snapshot = this.folderSnapshots.get(input.itemId);
    let rows = [...(this.folderEntries.get(input.itemId) ?? [])];
    if (input.parentPath !== undefined && input.parentPath !== null) {
      rows = rows.filter((entry) => entry.parentPath === input.parentPath);
    }
    if (input.search?.trim()) {
      const needle = input.search.trim().toLowerCase();
      rows = rows.filter(
        (entry) =>
          entry.name.toLowerCase().includes(needle) ||
          entry.relativePath.toLowerCase().includes(needle) ||
          (entry.excerpt?.toLowerCase().includes(needle) ?? false),
      );
    }
    if (input.formatFamily?.trim()) {
      const family = input.formatFamily.trim().toLowerCase();
      rows = rows.filter((entry) => entry.formatFamily === family);
    }
    if (input.entryKind?.trim()) {
      rows = rows.filter((entry) => entry.entryKind === input.entryKind);
    }
    const total = rows.length;
    const offset = input.offset ?? 0;
    const limit = input.limit ?? 200;
    return {
      snapshotId: snapshot?.snapshotId ?? "",
      entries: rows.slice(offset, offset + limit).map((e) => ({ ...e })),
      total,
    };
  }

  async rescanFolder(itemId: string): Promise<RescanFolderResult> {
    await this.wait();
    const item = this.items.find((entry) => entry.id === itemId);
    if (!item || item.primaryType !== "folder") {
      throw new DesktopBridgeError("文件夹条目不存在。", "item_not_found");
    }
    const snap = this.folderSnapshots.get(itemId);
    if (snap) {
      snap.scannedAt = this.now().toISOString();
      snap.health = "ok";
    }
    return { item: cloneItem(item), jobId: this.nextId() };
  }

  async relocateFolder(
    input: RelocateFolderInput,
  ): Promise<RescanFolderResult> {
    await this.wait();
    const item = this.items.find((entry) => entry.id === input.itemId);
    if (!item || item.primaryType !== "folder") {
      throw new DesktopBridgeError("文件夹条目不存在。", "item_not_found");
    }
    item.source = { ...item.source, location: input.path };
    const snap = this.folderSnapshots.get(input.itemId);
    if (snap) {
      snap.rootPath = input.path;
      snap.health = "ok";
      snap.scannedAt = this.now().toISOString();
    }
    return { item: cloneItem(item), jobId: this.nextId() };
  }

  async promoteFolderFile(
    input: PromoteFolderFileInput,
  ): Promise<PromoteFolderFileResult> {
    await this.wait();
    const entries = this.folderEntries.get(input.itemId) ?? [];
    const target = entries.find((e) => e.relativePath === input.relativePath);
    if (target?.linkedItemId) {
      const existing = this.items.find((i) => i.id === target.linkedItemId);
      if (existing) {
        return { item: cloneItem(existing), jobId: null, alreadyPromoted: true };
      }
    }
    const now = this.now().toISOString();
    const promotedId = this.nextId();
    const name = input.relativePath.split("/").pop() ?? input.relativePath;
    const item: LibraryItem = {
      id: promotedId,
      title: name,
      primaryType: "document",
      content: target?.excerpt ?? `从文件夹提升的单文件：${input.relativePath}`,
      tags: [],
      category: "文档",
      format: target?.extension === "md" ? "markdown" : "text",
      source: { kind: "file", label: name, location: input.relativePath },
      securityLevel: "normal",
      cloudPolicy: "cloud_allowed",
      hasSecret: false,
      saveMode: input.storageMode ?? "managed",
      createdAt: now,
      updatedAt: now,
      revision: 1,
    };
    this.items = [item, ...this.items];
    if (target) {
      target.linkedItemId = promotedId;
    }
    return { item: cloneItem(item), jobId: this.nextId(), alreadyPromoted: false };
  }

  async openItemLocation(_input: OpenItemLocationInput): Promise<void> {
    await this.wait();
  }

  /** 开发预览不真正启动系统程序；界面据此给出「未真正打开」的提示。 */
  async openItemWithDefaultApp(_input: OpenItemLocationInput): Promise<void> {
    await this.wait();
  }

  /** 开发预览不真正打开资源管理器；界面据此给出「未真正定位」的提示。 */
  async revealItemInFileManager(_input: OpenItemLocationInput): Promise<void> {
    await this.wait();
  }

  /** 开发预览仅校验网页条目及 URL 合法性，不真正拉起系统浏览器。 */
  async openItemUrl(input: OpenItemUrlInput): Promise<void> {
    await this.wait();
    const item = this.items.find((entry) => entry.id === input.itemId);
    if (!item) {
      throw new DesktopBridgeError(
        "条目不存在或已被删除。",
        "item_not_found",
      );
    }
    const rawUrl = item.source.kind === "url" ? item.source.location : undefined;
    let valid = false;
    if (rawUrl) {
      try {
        const parsed = new URL(rawUrl);
        valid = parsed.protocol === "http:" || parsed.protocol === "https:";
      } catch {
        valid = false;
      }
    }
    if (!valid) {
      throw new DesktopBridgeError(
        "该条目没有可打开的 HTTP(S) 网页链接。",
        "invalid_url",
      );
    }
  }

  async openMainWindow(): Promise<void> {
    this.onOpenMainWindow?.();
  }

  async dismissCaptureOverlay(): Promise<void> {
    // 浏览器 Mock 预览由组件本地 state 控制隐藏。
  }

  async setCaptureOverlayHover(
    _hovered: boolean,
    _seq?: number,
  ): Promise<void> {
    // 浏览器 Mock 预览不运行原生浮窗计时器。
  }

  async openCapturedItemInMain(itemId?: string | null): Promise<void> {
    if (this.onHandoffQuickSearch && itemId) {
      this.onHandoffQuickSearch({ itemId });
    } else {
      this.onOpenMainWindow?.();
    }
  }

  async hideQuickSearch(): Promise<void> {
    this.onHideQuickSearch?.();
  }

  async resizeQuickSearch(_height: number): Promise<void> {
    // 浏览器 Mock 预览不调整 OS 窗口尺寸。
  }

  async handoffQuickSearchToMain(input: QuickSearchHandoff): Promise<void> {
    if (this.onHandoffQuickSearch) {
      this.onHandoffQuickSearch(input);
    } else {
      this.onOpenMainWindow?.();
    }
  }

  async getQuickSearchSettings(): Promise<QuickSearchSettings> {
    await this.wait();
    return { ...this.quickSearchSettings };
  }

  async updateQuickSearchSettings(
    input: QuickSearchSettingsInput,
  ): Promise<QuickSearchSettings> {
    await this.wait();
    if (
      input.enabled === undefined &&
      input.shortcut === undefined &&
      input.hideOnBlur === undefined
    ) {
      throw new DesktopBridgeError(
        "至少需要修改一项快捷搜索设置。",
        "validation_error",
        { field: "settings" },
      );
    }
    let nextShortcut = this.quickSearchSettings.shortcut;
    if (input.shortcut !== undefined) {
      const parsed = parseQuickSearchShortcut(input.shortcut);
      if (!parsed.ok) {
        throw new DesktopBridgeError(parsed.error, "validation_error", {
          field: "shortcut",
        });
      }
      nextShortcut = parsed.value.canonical;
    }
    this.quickSearchSettings = {
      ...this.quickSearchSettings,
      enabled: input.enabled ?? this.quickSearchSettings.enabled,
      shortcut: nextShortcut,
      hideOnBlur: input.hideOnBlur ?? this.quickSearchSettings.hideOnBlur,
      // 浏览器 Mock 不注册系统级热键，诚实保持 registered=false。
      registered: false,
      conflictMessage: null,
    };
    return { ...this.quickSearchSettings };
  }

  async getAutostartSettings(): Promise<AutostartSettings> {
    await this.wait();
    return { ...this.autostartSettings };
  }

  async updateAutostartSettings(
    input: AutostartSettingsInput,
  ): Promise<AutostartSettings> {
    await this.wait();
    this.autostartSettings = {
      ...this.autostartSettings,
      enabled: input.enabled,
      // 浏览器 Mock 不修改系统注册表，诚实保持 registered=false。
      registered: false,
      errorMessage: null,
    };
    return { ...this.autostartSettings };
  }

  private ensureLocaleSettings(): LocaleSettingsView {
    if (this.localeSettings === null) {
      const systemLocale = detectBrowserLocale();
      const cached = readStoredLocalePreference();
      this.localeSettings = {
        preference: cached ?? "system",
        resolved: cached ?? systemLocale,
        systemLocale,
        aiOutputLanguage: "follow_content",
      };
    }
    return this.localeSettings;
  }

  async getLocaleSettings(): Promise<LocaleSettingsView> {
    await this.wait();
    return { ...this.ensureLocaleSettings() };
  }

  async updateLocaleSettings(
    input: LocaleSettingsInput,
  ): Promise<LocaleSettingsView> {
    await this.wait();
    if (
      input.preference === undefined &&
      input.aiOutputLanguage === undefined
    ) {
      throw new DesktopBridgeError(
        "至少需要修改一项语言设置。",
        "validation_error",
        { field: "locale", reason: "empty_locale_patch" },
      );
    }
    const current = this.ensureLocaleSettings();
    const preference = input.preference ?? current.preference;
    this.localeSettings = {
      ...current,
      preference,
      resolved: preference === "system" ? current.systemLocale : preference,
      aiOutputLanguage: input.aiOutputLanguage ?? current.aiOutputLanguage,
    };
    return { ...this.localeSettings };
  }

  async getContextMenuSettings(): Promise<ContextMenuSettings> {
    await this.wait();
    return { ...this.contextMenuSettings };
  }

  async updateContextMenuSettings(
    input: ContextMenuSettingsInput,
  ): Promise<ContextMenuSettings> {
    await this.wait();
    const enabled = input.enabled ?? this.contextMenuSettings.enabled;
    const includeBackground =
      input.includeBackground ?? this.contextMenuSettings.includeBackground;
    this.contextMenuSettings = {
      ...this.contextMenuSettings,
      enabled,
      includeBackground,
      // 浏览器 Mock 不修改系统注册表，诚实保持 registered/backgroundRegistered=false。
      registered: false,
      backgroundRegistered: false,
      skippedInDev: false,
      errorMessage: null,
    };
    return { ...this.contextMenuSettings };
  }

  async getBrowserBridgeSettings(): Promise<BrowserBridgeSettings> {
    await this.wait();
    return {
      ...this.browserBridgeSettings,
      customExtensionIds: [...this.browserBridgeSettings.customExtensionIds],
    };
  }

  async updateBrowserBridgeSettings(
    input: BrowserBridgeSettingsInput,
  ): Promise<BrowserBridgeSettings> {
    await this.wait();
    const enabled = input.enabled ?? this.browserBridgeSettings.enabled;
    let customIds = this.browserBridgeSettings.customExtensionIds;
    if (input.customExtensionIds !== undefined) {
      const normalized: string[] = [];
      for (const raw of input.customExtensionIds) {
        const lower = raw.trim().toLowerCase();
        if (!lower) continue;
        const bare = lower.startsWith("chrome-extension://")
          ? lower.slice("chrome-extension://".length).replace(/\/$/, "")
          : lower;
        if (!/^[a-p]{32}$/.test(bare)) {
          throw new DesktopBridgeError(
            "扩展 ID 格式无效：请填写 32 位 Chrome/Edge 扩展 ID（a-p）或 chrome-extension:// 源地址。",
            "validation_error",
            { field: "custom_extension_ids" },
          );
        }
        if (
          bare !== this.browserBridgeSettings.builtinExtensionId &&
          !normalized.includes(bare)
        ) {
          normalized.push(bare);
        }
      }
      customIds = normalized;
    }
    this.browserBridgeSettings = {
      ...this.browserBridgeSettings,
      enabled,
      customExtensionIds: customIds,
      registered: false,
      skippedInDev: false,
      errorMessage: null,
    };
    return this.getBrowserBridgeSettings();
  }

  async openBrowserExtensionFolder(): Promise<void> {
    await this.wait();
    if (!this.browserBridgeSettings.extensionDirAvailable) {
      throw new DesktopBridgeError(
        "未找到随应用分发的浏览器扩展目录。",
        "filesystem_error",
      );
    }
  }

  async confirmSelectionCapture(
    _token: number,
    _cloudPolicy?: CloudPolicy,
  ): Promise<CaptureTextResult> {
    await this.wait();
    throw new DesktopBridgeError(
      "该划词内容已失效，请重新选中。",
      "validation_error",
      { field: "token" },
    );
  }

  async excludeSelectionApp(
    processName: string,
  ): Promise<SelectionCaptureSettings> {
    const clean = processName
      .trim()
      .split(/[/\\]/)
      .pop()
      ?.trim()
      .toLowerCase();
    if (!clean) {
      throw new DesktopBridgeError("应用名称无效。", "validation_error", {
        field: "processName",
      });
    }
    const next = this.selectionCaptureSettings.excludedApps.includes(clean)
      ? this.selectionCaptureSettings.excludedApps
      : [...this.selectionCaptureSettings.excludedApps, clean];
    return this.updateSelectionCaptureSettings({ excludedApps: next });
  }

  async getSelectionCaptureSettings(): Promise<SelectionCaptureSettings> {
    await this.wait();
    return {
      ...this.selectionCaptureSettings,
      excludedApps: [...this.selectionCaptureSettings.excludedApps],
      defaultExcludedApps: [...this.selectionCaptureSettings.defaultExcludedApps],
    };
  }

  async updateSelectionCaptureSettings(
    input: SelectionCaptureSettingsInput,
  ): Promise<SelectionCaptureSettings> {
    await this.wait();
    if (
      input.enabled === undefined &&
      input.triggerMode === undefined &&
      input.hotkey === undefined &&
      input.clipboardFallback === undefined &&
      input.ignoreFullscreen === undefined &&
      input.minChars === undefined &&
      input.autoHideMs === undefined &&
      input.excludedApps === undefined
    ) {
      throw new DesktopBridgeError(
        "至少需要修改一项划词采集设置。",
        "validation_error",
        { field: "settings" },
      );
    }
    if (
      input.minChars !== undefined &&
      (input.minChars < 1 || input.minChars > 200)
    ) {
      throw new DesktopBridgeError(
        "最小字数应在 1 到 200 之间。",
        "validation_error",
        { field: "minChars" },
      );
    }
    if (
      input.autoHideMs !== undefined &&
      (input.autoHideMs < 1500 || input.autoHideMs > 30000)
    ) {
      throw new DesktopBridgeError(
        "自动隐藏时间应在 1500 到 30000 毫秒之间。",
        "validation_error",
        { field: "autoHideMs" },
      );
    }
    let nextHotkey = this.selectionCaptureSettings.hotkey;
    if (input.hotkey !== undefined) {
      const parsed = parseQuickSearchShortcut(input.hotkey);
      if (!parsed.ok) {
        throw new DesktopBridgeError(parsed.error, "validation_error", {
          field: "hotkey",
        });
      }
      nextHotkey = parsed.value.canonical;
    }
    let nextExcluded = this.selectionCaptureSettings.excludedApps;
    if (input.excludedApps !== undefined) {
      const seen = new Set<string>();
      nextExcluded = [];
      for (const raw of input.excludedApps) {
        const clean = raw
          .trim()
          .split(/[/\\]/)
          .pop()
          ?.trim()
          .toLowerCase();
        if (clean && !seen.has(clean)) {
          seen.add(clean);
          nextExcluded.push(clean);
        }
      }
    }
    this.selectionCaptureSettings = {
      ...this.selectionCaptureSettings,
      enabled: input.enabled ?? this.selectionCaptureSettings.enabled,
      triggerMode:
        input.triggerMode ?? this.selectionCaptureSettings.triggerMode,
      hotkey: nextHotkey,
      clipboardFallback:
        input.clipboardFallback ??
        this.selectionCaptureSettings.clipboardFallback,
      ignoreFullscreen:
        input.ignoreFullscreen ??
        this.selectionCaptureSettings.ignoreFullscreen,
      minChars: input.minChars ?? this.selectionCaptureSettings.minChars,
      autoHideMs: input.autoHideMs ?? this.selectionCaptureSettings.autoHideMs,
      excludedApps: nextExcluded,
      skippedInDev: false,
      errorMessage: null,
    };
    return this.getSelectionCaptureSettings();
  }

  async openSelectionAccessibilitySettings(): Promise<void> {
    await this.wait();
    throw new DesktopBridgeError(
      "当前平台不支持打开 macOS 辅助功能设置。",
      "unsupported_operation",
    );
  }

  async getUpdateSettings(): Promise<UpdateSettings> {
    await this.wait();
    return { ...this.updateSettings };
  }

  async updateUpdateSettings(
    input: UpdateSettingsInput,
  ): Promise<UpdateSettings> {
    await this.wait();
    let nextMirror = this.updateSettings.mirrorPrefix;
    if (input.mirrorPrefix !== undefined) {
      const trimmed = input.mirrorPrefix?.trim() ?? "";
      if (!trimmed) {
        nextMirror = null;
      } else {
        if (
          !trimmed.startsWith("https://") ||
          /\s/.test(trimmed) ||
          trimmed.includes("?") ||
          trimmed.includes("#")
        ) {
          throw new DesktopBridgeError(
            "镜像前缀必须使用 https:// 且不能包含空白、查询参数或锚点。",
            "validation_error",
            { field: "mirrorPrefix" },
          );
        }
        nextMirror = trimmed.replace(/\/+$/, "");
      }
    }
    const nextChannel = input.channel ?? this.updateSettings.channel;
    const channelChanged = nextChannel !== this.updateSettings.channel;
    this.updateSettings = {
      ...this.updateSettings,
      channel: nextChannel,
      autoCheck: input.autoCheck ?? this.updateSettings.autoCheck,
      skippedVersion:
        input.skippedVersion !== undefined
          ? input.skippedVersion?.trim() || null
          : this.updateSettings.skippedVersion,
      mirrorPrefix: nextMirror,
    };
    this.updateStatus = {
      ...this.updateStatus,
      channel: this.updateSettings.channel,
      ...(channelChanged
        ? {
            state: "idle" as const,
            downloadedBytes: 0,
            totalBytes: 0,
            release: null,
            errorMessage: null,
          }
        : {}),
    };
    return { ...this.updateSettings };
  }

  async getUpdateStatus(): Promise<UpdateStatus> {
    await this.wait();
    return {
      ...this.updateStatus,
      release: this.updateStatus.release
        ? { ...this.updateStatus.release }
        : null,
    };
  }

  async checkForUpdates(_force = true): Promise<UpdateStatus> {
    await this.wait();
    const nowIso = this.now().toISOString();
    this.updateSettings = {
      ...this.updateSettings,
      lastCheckedAt: nowIso,
    };
    this.updateStatus = {
      ...this.updateStatus,
      channel: this.updateSettings.channel,
      state: "up_to_date",
      lastCheckedAt: nowIso,
      errorMessage: null,
    };
    return this.getUpdateStatus();
  }

  async downloadUpdate(): Promise<UpdateStatus> {
    await this.wait();
    throw new DesktopBridgeError(
      "开发预览模式不支持下载并应用 GitHub 更新包。",
      "unsupported_operation",
    );
  }

  async cancelUpdateDownload(): Promise<UpdateStatus> {
    await this.wait();
    return this.getUpdateStatus();
  }

  async installUpdateAndRestart(): Promise<void> {
    await this.wait();
    throw new DesktopBridgeError(
      "开发预览模式不支持应用内重启更新。",
      "unsupported_operation",
    );
  }

  async openUpdateReleasePage(url: string): Promise<void> {
    await this.wait();
    if (!url.startsWith("https://github.com/belowthetree/inflow/")) {
      throw new DesktopBridgeError(
        "仅支持在浏览器中打开当前仓库的 GitHub Release 页面。",
        "security_violation",
      );
    }
  }

  async getWatchSettings(): Promise<WatchSettings> {
    await this.wait();
    return {
      ...this.watchSettings,
      extraIgnorePatterns: [...this.watchSettings.extraIgnorePatterns],
    };
  }

  async updateWatchSettings(settings: WatchSettings): Promise<WatchSettings> {
    await this.wait();
    if (
      settings.batteryPauseThresholdPercent < 5 ||
      settings.batteryPauseThresholdPercent > 80
    ) {
      throw new DesktopBridgeError(
        "低电量暂停阈值必须在 5%–80% 之间。",
        "validation_error",
        { field: "battery_pause_threshold_percent" },
      );
    }
    if (settings.debounceSeconds < 1 || settings.debounceSeconds > 300) {
      throw new DesktopBridgeError(
        "防抖静默时间必须在 1–300 秒之间。",
        "validation_error",
        { field: "debounce_seconds" },
      );
    }
    this.watchSettings = {
      ...settings,
      extraIgnorePatterns: settings.extraIgnorePatterns
        .map((p) => p.trim())
        .filter(Boolean),
    };
    return this.getWatchSettings();
  }

  async getWatchStatus(): Promise<WatchRuntimeStatus> {
    await this.wait();
    const activeTargets = this.items.filter(
      (item) =>
        (item.source.kind === "file" || item.source.kind === "folder") &&
        this.isMockTargetEnabled(item),
    ).length;
    return {
      running: false,
      enabled: this.watchSettings.enabled,
      powerProfile: "ac",
      onAc: true,
      energySaver: false,
      osHandleCount: 0,
      activeTargets,
      deferredTargets: 0,
      throttledTargets: 0,
      missingTargets: 0,
      cloudPlaceholderTargets: 0,
      truncatedTargets: 0,
    };
  }

  async setItemWatchMode(input: SetItemWatchModeInput): Promise<LibraryItem> {
    await this.wait();
    const mode = input.watchMode.trim().toLowerCase();
    if (mode !== "inherit" && mode !== "enabled" && mode !== "disabled") {
      throw new DesktopBridgeError("未知的监控模式。", "validation_error", {
        field: "watch_mode",
      });
    }
    const index = this.items.findIndex((item) => item.id === input.itemId);
    if (index < 0) {
      throw new DesktopBridgeError("条目不存在或已被删除。", "item_not_found");
    }
    const current = this.items[index];
    if (current.source.kind !== "file" && current.source.kind !== "folder") {
      throw new DesktopBridgeError(
        "只有外部文件或文件夹条目支持变更监控。",
        "validation_error",
        { field: "item_id" },
      );
    }
    const effectiveEnabled =
      this.watchSettings.enabled &&
      (mode === "enabled" ||
        (mode === "inherit" && this.isMockInheritEnabled(current)));
    const updated: LibraryItem = {
      ...current,
      watchStatus: {
        watchMode: mode,
        status: current.watchStatus?.status ?? "active",
        driveKind: current.watchStatus?.driveKind ?? "fixed",
        effectiveEnabled,
        lastSyncedAt: current.watchStatus?.lastSyncedAt,
      },
    };
    this.items[index] = updated;
    return cloneItem(updated);
  }

  async reconcileWatchedNow(): Promise<WatchReconcileResult> {
    await this.wait();
    const checkedTargets = this.items.filter(
      (item) =>
        (item.source.kind === "file" || item.source.kind === "folder") &&
        this.isMockTargetEnabled(item),
    ).length;
    return {
      checkedTargets,
      enqueuedFiles: 0,
      enqueuedFolders: 0,
      unchangedSkipped: checkedTargets,
      missingDetected: 0,
      cloudPlaceholdersSkipped: 0,
      deferredByPower: 0,
    };
  }

  async getWebToolsSettings(): Promise<WebToolsSettings> {
    await this.wait();
    return {
      ...this.webToolsSettings,
      apiKeyConfigured: Boolean(this.webToolsApiKey),
    };
  }

  async updateWebToolsSettings(
    input: UpdateWebToolsSettingsInput,
  ): Promise<WebToolsSettings> {
    await this.wait();
    const clear = Boolean(input.clearApiKey);
    if (clear && input.apiKey !== undefined) {
      throw new DesktopBridgeError(
        "不能同时传递新密钥和清除密钥。",
        "validation_error",
        { field: "api_key" },
      );
    }
    if (input.apiKey !== undefined && !input.apiKey.trim()) {
      throw new DesktopBridgeError(
        "API 密钥不能为空白字符。",
        "validation_error",
        { field: "api_key" },
      );
    }
    let nextBaseUrl = this.webToolsSettings.deepseekBaseUrl;
    if (input.deepseekBaseUrl !== undefined) {
      const trimmed = input.deepseekBaseUrl.trim();
      if (!trimmed) {
        nextBaseUrl = DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl;
      } else {
        if (!trimmed.startsWith("https://")) {
          throw new DesktopBridgeError(
            "DeepSeek 接口地址必须使用 https://。",
            "validation_error",
            { field: "deepseek_base_url" },
          );
        }
        nextBaseUrl = trimmed.replace(/\/+$/, "");
      }
    }
    if (clear) {
      this.webToolsApiKey = null;
    } else if (input.apiKey !== undefined) {
      this.webToolsApiKey = input.apiKey;
    }
    const nextEnabled =
      input.enabled !== undefined
        ? input.enabled
        : input.apiKey !== undefined
          ? true
          : this.webToolsSettings.enabled;
    this.webToolsSettings = {
      enabled: nextEnabled,
      deepseekBaseUrl: nextBaseUrl,
      apiKeyConfigured: Boolean(this.webToolsApiKey),
    };
    return { ...this.webToolsSettings };
  }

  async testWebTools(input: TestWebToolsInput = {}): Promise<TestWebToolsResult> {
    await this.wait();
    const effectiveKey =
      input.apiKey !== undefined ? input.apiKey.trim() : (this.webToolsApiKey ?? "");
    if (!effectiveKey) {
      throw new DesktopBridgeError(
        "请先输入或保存 DeepSeek Web Tools API 密钥。",
        "validation_error",
        { field: "api_key" },
      );
    }
    const base =
      input.deepseekBaseUrl?.trim().replace(/\/+$/, "") ||
      this.webToolsSettings.deepseekBaseUrl;
    if (!base.startsWith("https://")) {
      throw new DesktopBridgeError(
        "DeepSeek 接口地址必须使用 https://。",
        "validation_error",
        { field: "deepseek_base_url" },
      );
    }
    const endpoint = base.endsWith("/v1/tools/fetch")
      ? base
      : base.endsWith("/v1")
        ? `${base}/tools/fetch`
        : `${base}/v1/tools/fetch`;
    const rawTestUrl = input.testUrl?.trim();
    const testedUrl = rawTestUrl
      ? normalizeLooseHttpUrl(rawTestUrl)
      : "https://example.com";
    if (!testedUrl) {
      throw new DesktopBridgeError(
        "请输入有效的 HTTP(S) 网页链接。",
        "invalid_url",
        { field: "url" },
      );
    }
    return {
      ok: true,
      endpoint,
      testedUrl,
      fetchedTitle: "Mock DeepSeek Fetch Preview",
      contentChars: 1280,
      latencyMs: 18,
    };
  }

  async getSubscriptionSettings(): Promise<SubscriptionSettings> {
    await this.wait();
    return { ...this.subscriptionSettings };
  }

  async updateSubscriptionSettings(
    settings: SubscriptionSettings,
  ): Promise<SubscriptionSettings> {
    await this.wait();
    if (
      settings.defaultSecurityLevel === "private" &&
      settings.defaultCloudPolicy === "cloud_allowed"
    ) {
      throw new DesktopBridgeError(
        "private 级别默认策略必须保持 local_only。",
        "validation_error",
        { field: "defaultCloudPolicy" },
      );
    }
    this.subscriptionSettings = { ...settings };
    return { ...this.subscriptionSettings };
  }

  async getSubscriptionRuntimeStatus(): Promise<SubscriptionRuntimeStatus> {
    await this.wait();
    const enabledCount = this.subscriptions.filter(
      (s) => s.enabled && s.status === "active",
    ).length;
    return {
      running: true,
      enabled: this.subscriptionSettings.enabled,
      pausedByPower: false,
      activeSyncs: 0,
      totalSubscriptions: this.subscriptions.length,
      enabledSubscriptions: enabledCount,
      nextDueAt: this.subscriptions[0]?.nextSyncAt,
    };
  }

  async listSubscriptions(): Promise<SubscriptionDto[]> {
    await this.wait();
    return this.subscriptions.map((sub) => ({ ...sub }));
  }

  async discoverFeeds(input: DiscoverFeedsInput): Promise<DiscoveredFeedDto[]> {
    await this.wait();
    const raw = input.url.trim();
    let parsed: URL;
    try {
      parsed = new URL(raw);
    } catch {
      throw new DesktopBridgeError("请输入有效的 HTTP/HTTPS 地址。", "invalid_url", {
        field: "url",
      });
    }
    if (!["http:", "https:"].includes(parsed.protocol)) {
      throw new DesktopBridgeError("只支持 HTTP/HTTPS 订阅地址。", "security_violation", {
        field: "url",
      });
    }
    if (!input.allowPrivateNetwork && /^(127\.0\.0\.1|localhost|0\.0\.0\.0)$/i.test(parsed.hostname)) {
      throw new DesktopBridgeError("已拦截私网或本机回环地址。", "security_violation", {
        field: "url",
      });
    }
    const base = `${parsed.protocol}//${parsed.host}`;
    return [
      {
        feedUrl: raw.endsWith(".xml") || raw.endsWith(".json") ? raw : `${base}/feed.xml`,
        kind: raw.endsWith(".json") ? "json_feed" : "rss_atom",
        title: `${parsed.hostname} Updates`,
        siteUrl: base,
        sampleEntries: [
          {
            title: "Latest Architecture Dispatch",
            url: `${base}/posts/latest`,
            publishedAt: new Date().toISOString(),
          },
        ],
      },
    ];
  }

  async testSubscriptionConnection(
    input: TestSubscriptionInput,
  ): Promise<TestSubscriptionResult> {
    await this.wait();
    if (input.kind === "email_imap") {
      const emailCfg = input.emailConfig;
      const host = emailCfg?.host.trim() ?? "";
      if (!host) {
        throw new DesktopBridgeError("请填写 IMAP 服务器主机。", "validation_error", {
          field: "host",
        });
      }
      const cred = input.credential;
      if (
        !cred ||
        cred.kind !== "imap_password" ||
        !cred.username.trim() ||
        !cred.password
      ) {
        throw new DesktopBridgeError(
          "请填写邮箱账号与授权码后再测试连接。",
          "validation_error",
          { field: "credential" },
        );
      }
      return {
        ok: true,
        resolvedTitle: `${host}:${emailCfg?.port ?? 993}`,
        resolvedKind: "email_imap",
        sampleCount: 3,
        mailboxes: ["INBOX", "Newsletters", "Tech Digest"],
        latencyMs: 18,
      };
    }
    if (input.kind === "local_maildir") {
      const rootPath = input.localMaildirConfig?.rootPath.trim() ?? "";
      if (!rootPath) {
        throw new DesktopBridgeError("请填写本地邮件目录路径。", "validation_error", {
          field: "rootPath",
        });
      }
      const baseName = rootPath.split(/[/\\]/).filter(Boolean).pop() ?? "Maildir";
      return {
        ok: true,
        resolvedTitle: baseName,
        resolvedKind: "local_maildir",
        sampleCount: 4,
        mailboxes: ["INBOX", "Newsletters"],
        latencyMs: 9,
      };
    }
    if (input.kind === "web_page") {
      let parsed: URL;
      try {
        parsed = new URL((input.webPageConfig?.url ?? "").trim());
      } catch {
        throw new DesktopBridgeError("监控网页 URL 无效。", "invalid_url", {
          field: "url",
        });
      }
      return {
        ok: true,
        resolvedTitle: `${parsed.hostname} Watch`,
        resolvedKind: "web_page",
        sampleCount: 1,
        mailboxes: [],
        latencyMs: 22,
      };
    }
    let parsed: URL;
    try {
      parsed = new URL((input.config?.url ?? "").trim());
    } catch {
      throw new DesktopBridgeError("订阅源地址无效。", "invalid_url", {
        field: "url",
      });
    }
    return {
      ok: true,
      resolvedTitle: `${parsed.hostname} Feed`,
      resolvedKind: input.kind,
      sampleCount: 3,
      mailboxes: [],
      latencyMs: 21,
    };
  }

  async createSubscription(
    input: CreateSubscriptionInput,
  ): Promise<SubscriptionDto> {
    await this.wait();
    const name = input.name.trim();
    if (!name) {
      throw new DesktopBridgeError("订阅名称不能为空。", "validation_error", {
        field: "name",
      });
    }
    const securityLevel =
      input.securityLevel ?? this.subscriptionSettings.defaultSecurityLevel;
    const cloudPolicy =
      input.cloudPolicy ??
      (securityLevel === "private"
        ? "local_only"
        : this.subscriptionSettings.defaultCloudPolicy);
    if (securityLevel === "private" && cloudPolicy === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private 级订阅条目必须保持 local_only。",
        "validation_error",
        { field: "cloudPolicy" },
      );
    }
    const now = new Date().toISOString();
    const id = this.nextId();
    const enabled = input.enabled ?? true;
    const hasCred = Boolean(input.credential);
    if (hasCred) {
      this.subscriptionCredentials.add(id);
    }
    if (input.kind === "email_imap") {
      if (!input.emailConfig?.host.trim()) {
        throw new DesktopBridgeError("请填写 IMAP 服务器主机。", "validation_error", {
          field: "host",
        });
      }
    } else if (input.kind === "web_page") {
      if (!input.webPageConfig?.url.trim()) {
        throw new DesktopBridgeError("监控网页 URL 无效。", "invalid_url", {
          field: "url",
        });
      }
    } else if (input.kind === "local_maildir") {
      if (!input.localMaildirConfig?.rootPath.trim()) {
        throw new DesktopBridgeError("请填写本地邮件目录路径。", "validation_error", {
          field: "rootPath",
        });
      }
    } else if (!input.config?.url.trim()) {
      throw new DesktopBridgeError("订阅源地址无效。", "invalid_url", {
        field: "url",
      });
    }
    const created: SubscriptionDto = {
      id,
      kind: input.kind,
      name,
      enabled,
      status: enabled ? "active" : "paused",
      config: input.config ? { ...input.config } : undefined,
      emailConfig: input.emailConfig
        ? {
            ...input.emailConfig,
            mailboxes: [...input.emailConfig.mailboxes],
          }
        : undefined,
      webPageConfig: input.webPageConfig
        ? {
            ...input.webPageConfig,
            excludeSelectors: [...input.webPageConfig.excludeSelectors],
          }
        : undefined,
      localMaildirConfig: input.localMaildirConfig
        ? { ...input.localMaildirConfig }
        : undefined,
      credentialConfigured: hasCred,
      pollIntervalSec:
        input.pollIntervalSec ??
        (input.kind === "email_imap" || input.kind === "local_maildir"
          ? 600
          : input.kind === "web_page"
            ? 3600
            : this.subscriptionSettings.defaultPollIntervalSec),
      securityLevel,
      cloudPolicy,
      defaultCategory: input.defaultCategory,
      defaultTags: [...(input.defaultTags ?? [])],
      autoPipelineMode:
        input.autoPipelineMode ?? this.subscriptionSettings.defaultAutoPipelineMode,
      maxItemsPerSync:
        input.maxItemsPerSync ?? this.subscriptionSettings.defaultMaxItemsPerSync,
      ingestedCount: 0,
      nextSyncAt: enabled ? now : undefined,
      consecutiveFailures: 0,
      createdAt: now,
      updatedAt: now,
    };
    this.subscriptions.unshift(created);
    this.subscriptionRuns.set(id, []);
    this.subscriptionExclusiveItems.set(id, new Set());
    if (input.syncImmediately && enabled) {
      const synced = await this.syncSubscriptionNow(id);
      return synced.subscription;
    }
    return { ...created };
  }

  async updateSubscription(
    input: UpdateSubscriptionInput,
  ): Promise<SubscriptionDto> {
    await this.wait();
    const idx = this.subscriptions.findIndex((s) => s.id === input.id);
    if (idx < 0) {
      throw new DesktopBridgeError("订阅不存在。", "subscription_not_found");
    }
    const current = this.subscriptions[idx];
    const nextSec = input.securityLevel ?? current.securityLevel;
    const nextCloud =
      input.cloudPolicy ??
      (input.securityLevel === "private" ? "local_only" : current.cloudPolicy);
    if (nextSec === "private" && nextCloud === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private 级订阅条目必须保持 local_only。",
        "validation_error",
        { field: "cloudPolicy" },
      );
    }
    if (input.clearCredential) {
      this.subscriptionCredentials.delete(current.id);
    } else if (input.credential) {
      this.subscriptionCredentials.add(current.id);
    }
    const enabled = input.enabled ?? current.enabled;
    const updated: SubscriptionDto = {
      ...current,
      name: input.name !== undefined ? input.name.trim() : current.name,
      enabled,
      status: enabled ? "active" : "paused",
      config: input.config ? { ...input.config } : current.config,
      emailConfig: input.emailConfig
        ? {
            ...input.emailConfig,
            mailboxes: [...input.emailConfig.mailboxes],
          }
        : current.emailConfig,
      webPageConfig: input.webPageConfig
        ? {
            ...input.webPageConfig,
            excludeSelectors: [...input.webPageConfig.excludeSelectors],
          }
        : current.webPageConfig,
      localMaildirConfig: input.localMaildirConfig
        ? { ...input.localMaildirConfig }
        : current.localMaildirConfig,
      credentialConfigured: this.subscriptionCredentials.has(current.id),
      pollIntervalSec: input.pollIntervalSec ?? current.pollIntervalSec,
      securityLevel: nextSec,
      cloudPolicy: nextCloud,
      defaultCategory: input.clearDefaultCategory
        ? undefined
        : input.defaultCategory !== undefined
          ? input.defaultCategory
          : current.defaultCategory,
      defaultTags: input.defaultTags ?? current.defaultTags,
      autoPipelineMode: input.autoPipelineMode ?? current.autoPipelineMode,
      maxItemsPerSync: input.maxItemsPerSync ?? current.maxItemsPerSync,
      updatedAt: new Date().toISOString(),
    };
    this.subscriptions[idx] = updated;
    return { ...updated };
  }

  async deleteSubscription(
    input: DeleteSubscriptionInput,
  ): Promise<DeleteSubscriptionResult> {
    await this.wait();
    const idx = this.subscriptions.findIndex((s) => s.id === input.id);
    if (idx < 0) {
      throw new DesktopBridgeError("订阅不存在。", "subscription_not_found");
    }
    const exclusiveSet =
      this.subscriptionExclusiveItems.get(input.id) ?? new Set<string>();
    let deletedExclusiveItems = 0;
    if (input.deleteIngestedItems && exclusiveSet.size > 0) {
      const before = this.items.length;
      this.items = this.items.filter((item) => !exclusiveSet.has(item.id));
      deletedExclusiveItems = before - this.items.length;
    }
    this.subscriptions.splice(idx, 1);
    this.subscriptionRuns.delete(input.id);
    this.subscriptionExclusiveItems.delete(input.id);
    this.subscriptionCredentials.delete(input.id);
    return {
      id: input.id,
      deletedExclusiveItems,
      retainedSharedItems: 0,
    };
  }

  async syncSubscriptionNow(id: string): Promise<SubscriptionSyncResult> {
    await this.wait();
    const idx = this.subscriptions.findIndex((s) => s.id === id);
    if (idx < 0) {
      throw new DesktopBridgeError("订阅不存在。", "subscription_not_found");
    }
    const sub = this.subscriptions[idx];
    const now = new Date().toISOString();
    const itemId = this.nextId();
    const isEmail = sub.kind === "email_imap" || sub.kind === "local_maildir";
    const isWebPage = sub.kind === "web_page";
    const feedUrl =
      sub.webPageConfig?.url ?? sub.config?.url ?? "https://example.invalid/feed";
    const itemLocator = isEmail
      ? `email:${sub.id}:INBOX:1:<${itemId}@mock.inflow.local>`
      : `${feedUrl.replace(/\/+$/, "")}#${itemId}`;
    const existingShared = this.items.some(
      (it) => it.source.location === itemLocator && !it.deletedAt,
    );
    let ingestedCount = 0;
    let dedupedCount = 0;
    if (existingShared) {
      dedupedCount = 1;
    } else {
      ingestedCount = 1;
      const mailAttachmentPolicy =
        sub.kind === "email_imap"
          ? sub.emailConfig?.attachmentPolicy
          : sub.localMaildirConfig?.attachmentPolicy;
      const mailboxName =
        sub.kind === "email_imap"
          ? (sub.emailConfig?.mailboxes[0] ?? "INBOX")
          : "INBOX";
      const newItem: LibraryItem = isEmail
        ? {
            id: itemId,
            primaryType: "email",
            title: `${sub.name} — 周报精选邮件`,
            content: `# ${sub.name} 本周来信\n\n已拦截远程追踪像素；以下为纯文本摘要正文。`,
            summary: `来自邮件订阅 ${sub.name} 的最新邮件摘要。`,
            securityLevel: sub.securityLevel,
            cloudPolicy: sub.cloudPolicy,
            category: sub.defaultCategory ?? "邮件",
            format: "markdown",
            tags: [...sub.defaultTags],
            source: {
              kind: "text",
              label: sub.name,
              labelKind: "subscription_email",
            },
            emailMeta: {
              from: "digest@newsletter.example",
              to: ["reader@example.com"],
              cc: [],
              date: now,
              mailbox: mailboxName,
              messageId: `<${itemId}@mock.inflow.local>`,
              subscriptionName: sub.name,
              attachments: [
                {
                  filename: "digest-notes.pdf",
                  mimeType: "application/pdf",
                  sizeBytes: 128_000,
                  skippedReason:
                    mailAttachmentPolicy === "save_documents"
                      ? undefined
                      : "policy_ignore",
                },
              ],
            },
            hasSecret: false,
            saveMode: "inline",
            createdAt: now,
            updatedAt: now,
            revision: 1,
          }
        : {
            id: itemId,
            primaryType: "webpage",
            title: isWebPage ? `${sub.name} — 页面变更监测` : `${sub.name} — 新文章摘要`,
            content: isWebPage
              ? `### 变更摘要 (+2 / -1)\n\n来自 ${sub.name} (${feedUrl}) 的网页监控快照。`
              : `来自 ${sub.name} (${feedUrl}) 的示例订阅文章摘要。`,
            summary: `来自 ${sub.name} 的自动收入摘要。`,
            securityLevel: sub.securityLevel,
            cloudPolicy: sub.cloudPolicy,
            category: sub.defaultCategory ?? "资讯",
            format: "markdown",
            tags: [...sub.defaultTags],
            source: {
              kind: "url",
              label: sub.name,
              labelKind: isWebPage ? "subscription_webpage" : "subscription_feed",
              location: itemLocator,
            },
            hasSecret: false,
            saveMode: "inline",
            createdAt: now,
            updatedAt: now,
            revision: 1,
          };
      this.items.unshift(newItem);
      const set = this.subscriptionExclusiveItems.get(id) ?? new Set<string>();
      set.add(itemId);
      this.subscriptionExclusiveItems.set(id, set);
    }

    const run: SubscriptionRunDto = {
      id: this.nextId(),
      subscriptionId: id,
      trigger: "manual",
      status: "succeeded",
      fetchedCount: 1,
      ingestedCount,
      dedupedCount,
      filteredCount: 0,
      startedAt: now,
      finishedAt: now,
      durationMs: 18,
    };
    const runs = this.subscriptionRuns.get(id) ?? [];
    runs.unshift(run);
    this.subscriptionRuns.set(id, runs.slice(0, 50));

    const updated: SubscriptionDto = {
      ...sub,
      status: "active",
      ingestedCount: sub.ingestedCount + ingestedCount,
      lastSyncedAt: now,
      consecutiveFailures: 0,
      latestRun: run,
      updatedAt: now,
    };
    this.subscriptions[idx] = updated;
    return {
      subscription: { ...updated },
      run,
      enqueuedJobs: ingestedCount,
    };
  }

  async syncAllSubscriptions(): Promise<SyncAllSubscriptionsResult> {
    await this.wait();
    const active = this.subscriptions.filter(
      (s) => s.enabled && s.status === "active",
    );
    const results: SubscriptionSyncResult[] = [];
    let totalIngested = 0;
    for (const sub of active) {
      const res = await this.syncSubscriptionNow(sub.id);
      results.push(res);
      totalIngested += res.run.ingestedCount;
    }
    return {
      results,
      totalIngested,
      failedCount: 0,
    };
  }

  async listSubscriptionRuns(
    input: ListSubscriptionRunsInput,
  ): Promise<SubscriptionRunDto[]> {
    await this.wait();
    const runs = this.subscriptionRuns.get(input.subscriptionId);
    if (!runs) {
      throw new DesktopBridgeError("订阅不存在。", "subscription_not_found");
    }
    const offset = input.offset ?? 0;
    const limit = input.limit ?? 20;
    return runs.slice(offset, offset + limit);
  }

  async importOpml(input: ImportOpmlInput): Promise<ImportOpmlResult> {
    await this.wait();
    const matches = [
      ...input.opmlXml.matchAll(/<outline\b([^>]*?)\/?>/gi),
    ];
    const existingUrls = new Set(
      this.subscriptions
        .map((s) => s.config?.url?.toLowerCase())
        .filter((u): u is string => Boolean(u)),
    );
    const createdIds: string[] = [];
    let skippedDuplicateCount = 0;

    for (const match of matches) {
      const attrs = match[1];
      const xmlUrl = attrs.match(/\bxmlUrl\s*=\s*"([^"]+)"/i)?.[1]?.trim();
      if (!xmlUrl) continue;
      if (existingUrls.has(xmlUrl.toLowerCase())) {
        skippedDuplicateCount += 1;
        continue;
      }
      existingUrls.add(xmlUrl.toLowerCase());
      const title =
        attrs.match(/\btitle\s*=\s*"([^"]+)"/i)?.[1]?.trim() ||
        attrs.match(/\btext\s*=\s*"([^"]+)"/i)?.[1]?.trim() ||
        xmlUrl;
      const created = await this.createSubscription({
        kind: "rss_atom",
        name: title,
        config: {
          url: xmlUrl,
          contentMode: input.defaultContentMode ?? "feed_content",
          allowPrivateNetwork: input.allowPrivateNetwork,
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
        pollIntervalSec: input.pollIntervalSec,
        securityLevel: input.securityLevel,
        cloudPolicy: input.cloudPolicy,
        autoPipelineMode: input.autoPipelineMode,
        defaultTags: [],
      });
      createdIds.push(created.id);
    }

    return {
      createdCount: createdIds.length,
      skippedDuplicateCount,
      createdIds,
    };
  }

  async exportOpml(): Promise<ExportOpmlResult> {
    await this.wait();
    const esc = (raw: string) =>
      raw
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;");
    const feedSubs = this.subscriptions.filter(
      (sub) => sub.kind !== "email_imap" && Boolean(sub.config?.url),
    );
    const lines = feedSubs.map(
      (sub) =>
        `    <outline type="rss" text="${esc(sub.name)}" title="${esc(sub.name)}" xmlUrl="${esc(sub.config!.url)}" />`,
    );
    const opmlXml = [
      '<?xml version="1.0" encoding="UTF-8"?>',
      '<opml version="2.0">',
      "  <head><title>inflow Subscriptions</title></head>",
      "  <body>",
      ...lines,
      "  </body>",
      "</opml>",
    ].join("\n");
    return {
      opmlXml,
      exportedCount: feedSubs.length,
    };
  }

  async listSubscriptionDigests(): Promise<SubscriptionDigestDto[]> {
    await this.wait();
    return this.subscriptionDigests.map((digest) => ({
      ...digest,
      scopeSubscriptionIds: [...digest.scopeSubscriptionIds],
      outputTags: [...digest.outputTags],
    }));
  }

  async createSubscriptionDigest(
    input: CreateSubscriptionDigestInput,
  ): Promise<SubscriptionDigestDto> {
    await this.wait();
    const name = input.name.trim();
    if (!name) {
      throw new DesktopBridgeError("简报名称不能为空。", "validation_error", {
        field: "name",
      });
    }
    const securityLevel = input.securityLevel ?? "normal";
    if (securityLevel === "secret") {
      throw new DesktopBridgeError(
        "订阅简报不支持 secret 密级。",
        "secret_not_supported",
        { field: "securityLevel" },
      );
    }
    const cloudPolicy =
      input.cloudPolicy ??
      (securityLevel === "private" ? "local_only" : "cloud_allowed");
    if (securityLevel === "private" && cloudPolicy === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private 级订阅简报必须保持 local_only。",
        "validation_error",
        { field: "cloudPolicy" },
      );
    }
    if (
      input.scopeKind === "subscriptions" &&
      input.scopeSubscriptionIds.length === 0
    ) {
      throw new DesktopBridgeError(
        "请至少选择一个目标订阅。",
        "validation_error",
        { field: "scopeSubscriptionIds" },
      );
    }
    if (
      (input.scopeKind === "category" || input.scopeKind === "tag") &&
      !input.scopeValue?.trim()
    ) {
      throw new DesktopBridgeError(
        "请填写目标分类或标签。",
        "validation_error",
        { field: "scopeValue" },
      );
    }
    const now = this.now();
    const nowIso = now.toISOString();
    const enabled = input.enabled ?? true;
    const scheduleHour = Math.min(23, Math.max(0, input.scheduleHour ?? 9));
    const scheduleMinute = Math.min(59, Math.max(0, input.scheduleMinute ?? 0));
    const scheduleWeekday = Math.min(7, Math.max(1, input.scheduleWeekday ?? 1));
    const tzOffsetMinutes = input.tzOffsetMinutes ?? 480;
    const nextRunAt = enabled
      ? computeMockDigestNextRun(
          input.cadence,
          scheduleHour,
          scheduleMinute,
          scheduleWeekday,
          tzOffsetMinutes,
          now,
        )
      : undefined;
    const id = this.nextId();
    const created: SubscriptionDigestDto = {
      id,
      name,
      enabled,
      scopeKind: input.scopeKind,
      scopeSubscriptionIds: [...input.scopeSubscriptionIds],
      scopeValue: input.scopeValue?.trim() || undefined,
      cadence: input.cadence,
      scheduleHour,
      scheduleMinute,
      scheduleWeekday,
      tzOffsetMinutes,
      maxSourceItems: Math.min(100, Math.max(1, input.maxSourceItems ?? 30)),
      skipWhenEmpty: input.skipWhenEmpty ?? true,
      customPrompt: input.customPrompt?.trim() || undefined,
      securityLevel,
      cloudPolicy,
      outputCategory: input.outputCategory?.trim() || undefined,
      outputTags: [...input.outputTags],
      nextRunAt,
      createdAt: nowIso,
      updatedAt: nowIso,
    };
    this.subscriptionDigests.unshift(created);
    this.subscriptionDigestRuns.set(id, []);
    this.subscriptionDigestItems.set(id, new Set());
    if (input.runImmediately && enabled) {
      try {
        const res = await this.runSubscriptionDigestNow({ digestId: id });
        return res.digest;
      } catch (err) {
        const message =
          err instanceof Error && err.message ? err.message : "立即生成简报失败。";
        const code = err instanceof DesktopBridgeError ? err.code : "internal_error";
        const failedAt = this.now().toISOString();
        const failRun: SubscriptionDigestRunDto = {
          id: this.nextId(),
          digestId: id,
          trigger: "manual",
          status: "failed",
          generationMode: "local_extractive",
          windowStartAt: failedAt,
          windowEndAt: failedAt,
          sourceItemCount: 0,
          citedItemCount: 0,
          excludedPrivateCount: 0,
          errorCode: code,
          errorMessage: message,
          startedAt: failedAt,
          finishedAt: failedAt,
          durationMs: 1,
        };
        const runs = this.subscriptionDigestRuns.get(id) ?? [];
        runs.unshift(failRun);
        this.subscriptionDigestRuns.set(id, runs.slice(0, 50));
        const idx = this.subscriptionDigests.findIndex((d) => d.id === id);
        if (idx >= 0) {
          const updated: SubscriptionDigestDto = {
            ...this.subscriptionDigests[idx],
            lastRunAt: failedAt,
            lastErrorCode: code,
            lastErrorMessage: message,
            latestRun: failRun,
            updatedAt: failedAt,
          };
          this.subscriptionDigests[idx] = updated;
          return {
            ...updated,
            scopeSubscriptionIds: [...updated.scopeSubscriptionIds],
            outputTags: [...updated.outputTags],
          };
        }
      }
    }
    return {
      ...created,
      scopeSubscriptionIds: [...created.scopeSubscriptionIds],
      outputTags: [...created.outputTags],
    };
  }

  async updateSubscriptionDigest(
    input: UpdateSubscriptionDigestInput,
  ): Promise<SubscriptionDigestDto> {
    await this.wait();
    const idx = this.subscriptionDigests.findIndex((d) => d.id === input.id);
    if (idx < 0) {
      throw new DesktopBridgeError("订阅简报不存在。", "subscription_not_found");
    }
    const current = this.subscriptionDigests[idx];
    const nextSec = input.securityLevel ?? current.securityLevel;
    if (nextSec === "secret") {
      throw new DesktopBridgeError(
        "订阅简报不支持 secret 密级。",
        "secret_not_supported",
        { field: "securityLevel" },
      );
    }
    const nextCloud =
      input.cloudPolicy ??
      (input.securityLevel === "private" ? "local_only" : current.cloudPolicy);
    if (nextSec === "private" && nextCloud === "cloud_allowed") {
      throw new DesktopBridgeError(
        "private 级订阅简报必须保持 local_only。",
        "validation_error",
        { field: "cloudPolicy" },
      );
    }
    const now = this.now();
    const enabled = input.enabled ?? current.enabled;
    const cadence = input.cadence ?? current.cadence;
    const scheduleHour = input.scheduleHour ?? current.scheduleHour;
    const scheduleMinute = input.scheduleMinute ?? current.scheduleMinute;
    const scheduleWeekday = input.scheduleWeekday ?? current.scheduleWeekday;
    const tzOffsetMinutes = input.tzOffsetMinutes ?? current.tzOffsetMinutes;
    const updated: SubscriptionDigestDto = {
      ...current,
      name: input.name !== undefined ? input.name.trim() : current.name,
      enabled,
      scopeKind: input.scopeKind ?? current.scopeKind,
      scopeSubscriptionIds:
        input.scopeSubscriptionIds !== undefined
          ? [...input.scopeSubscriptionIds]
          : [...current.scopeSubscriptionIds],
      scopeValue: input.clearScopeValue
        ? undefined
        : input.scopeValue !== undefined
          ? input.scopeValue.trim() || undefined
          : current.scopeValue,
      cadence,
      scheduleHour,
      scheduleMinute,
      scheduleWeekday,
      tzOffsetMinutes,
      maxSourceItems: input.maxSourceItems ?? current.maxSourceItems,
      skipWhenEmpty: input.skipWhenEmpty ?? current.skipWhenEmpty,
      customPrompt: input.clearCustomPrompt
        ? undefined
        : input.customPrompt !== undefined
          ? input.customPrompt.trim() || undefined
          : current.customPrompt,
      securityLevel: nextSec,
      cloudPolicy: nextCloud,
      outputCategory: input.clearOutputCategory
        ? undefined
        : input.outputCategory !== undefined
          ? input.outputCategory.trim() || undefined
          : current.outputCategory,
      outputTags:
        input.outputTags !== undefined
          ? [...input.outputTags]
          : [...current.outputTags],
      nextRunAt: enabled
        ? computeMockDigestNextRun(
            cadence,
            scheduleHour,
            scheduleMinute,
            scheduleWeekday,
            tzOffsetMinutes,
            now,
          )
        : undefined,
      updatedAt: now.toISOString(),
    };
    this.subscriptionDigests[idx] = updated;
    return {
      ...updated,
      scopeSubscriptionIds: [...updated.scopeSubscriptionIds],
      outputTags: [...updated.outputTags],
    };
  }

  async deleteSubscriptionDigest(
    input: DeleteSubscriptionDigestInput,
  ): Promise<DeleteSubscriptionDigestResult> {
    await this.wait();
    const idx = this.subscriptionDigests.findIndex((d) => d.id === input.id);
    if (idx < 0) {
      throw new DesktopBridgeError("订阅简报不存在。", "subscription_not_found");
    }
    const generated =
      this.subscriptionDigestItems.get(input.id) ?? new Set<string>();
    let deletedDigestItems = 0;
    if (input.deleteGeneratedItems && generated.size > 0) {
      const before = this.items.length;
      this.items = this.items.filter((item) => !generated.has(item.id));
      deletedDigestItems = before - this.items.length;
    }
    this.subscriptionDigests.splice(idx, 1);
    this.subscriptionDigestRuns.delete(input.id);
    this.subscriptionDigestItems.delete(input.id);
    return {
      id: input.id,
      deletedDigestItems,
    };
  }

  async runSubscriptionDigestNow(
    input: RunSubscriptionDigestInput,
  ): Promise<SubscriptionDigestRunResult> {
    await this.wait();
    const idx = this.subscriptionDigests.findIndex((d) => d.id === input.digestId);
    if (idx < 0) {
      throw new DesktopBridgeError("订阅简报不存在。", "subscription_not_found");
    }
    const digest = this.subscriptionDigests[idx];
    const now = this.now();
    const nowIso = now.toISOString();
    const lookbackHours =
      input.lookbackHours ?? (digest.cadence === "daily" ? 24 : 168);
    const windowStartIso = new Date(
      now.getTime() - lookbackHours * 3_600_000,
    ).toISOString();

    const scopedSubs = this.subscriptions.filter((sub) => {
      if (digest.scopeKind === "all") return true;
      if (digest.scopeKind === "subscriptions") {
        return digest.scopeSubscriptionIds.includes(sub.id);
      }
      const target = (digest.scopeValue ?? "").trim().toLowerCase();
      if (!target) return false;
      if (digest.scopeKind === "category") {
        return (sub.defaultCategory ?? "").trim().toLowerCase() === target;
      }
      return sub.defaultTags.some(
        (tag) => tag.trim().toLowerCase() === target,
      );
    });

    const subById = new Map(scopedSubs.map((s) => [s.id, s]));
    const candidates: Array<{ item: LibraryItem; sub: SubscriptionDto }> = [];
    const seenItems = new Set<string>();
    for (const sub of scopedSubs) {
      const ids = this.subscriptionExclusiveItems.get(sub.id);
      if (!ids) continue;
      for (const itemId of ids) {
        if (seenItems.has(itemId)) continue;
        const found = this.items.find(
          (it) =>
            it.id === itemId && !it.deletedAt && it.securityLevel !== "secret",
        );
        if (found) {
          seenItems.add(itemId);
          candidates.push({ item: found, sub: subById.get(sub.id)! });
        }
      }
    }
    const selected = candidates.slice(0, digest.maxSourceItems);

    const runId = this.nextId();
    if (selected.length === 0 && digest.skipWhenEmpty) {
      const run: SubscriptionDigestRunDto = {
        id: runId,
        digestId: digest.id,
        trigger: "manual",
        status: "skipped_empty",
        generationMode: "local_extractive",
        windowStartAt: windowStartIso,
        windowEndAt: nowIso,
        sourceItemCount: 0,
        citedItemCount: 0,
        excludedPrivateCount: 0,
        startedAt: nowIso,
        finishedAt: nowIso,
        durationMs: 12,
      };
      const runs = this.subscriptionDigestRuns.get(digest.id) ?? [];
      runs.unshift(run);
      this.subscriptionDigestRuns.set(digest.id, runs.slice(0, 50));
      const updated: SubscriptionDigestDto = {
        ...digest,
        lastRunAt: nowIso,
        latestRun: run,
        updatedAt: nowIso,
      };
      this.subscriptionDigests[idx] = updated;
      return { digest: updated, run, enqueuedJobs: 0 };
    }

    const digestItemId = this.nextId();
    const citations: SubscriptionDigestCitationDto[] = selected.map(
      ({ item, sub }, pos) => ({
        index: pos + 1,
        itemId: item.id,
        title: item.title,
        subscriptionId: sub.id,
        subscriptionName: sub.name,
        sourceUrl: item.source.location,
        publishedAt: item.createdAt,
        cited: true,
      }),
    );

    const bullets = citations
      .map(
        (c) =>
          `- [${c.index}] **${c.title}** — [${c.subscriptionName}](inflow://item/${c.itemId})`,
      )
      .join("\n");
    const lines = [
      "## 概览",
      "",
      `本周期共汇总 **${citations.length}** 条订阅更新：`,
    ];
    if (digest.customPrompt) {
      lines.push(`- 关注重点：${digest.customPrompt}`);
    }
    lines.push("", bullets || "_本周期暂无新增条目。_");
    const content = lines.join("\n");

    const digestMeta: SubscriptionDigestMetaDto = {
      digestId: digest.id,
      digestName: digest.name,
      runId,
      cadence: digest.cadence,
      generationMode: "local_extractive",
      windowStartAt: windowStartIso,
      windowEndAt: nowIso,
      sourceItemCount: citations.length,
      citedItemCount: citations.length,
      excludedPrivateCount: 0,
      citations,
    };

    const newItem: LibraryItem = {
      id: digestItemId,
      title: `${digest.name} — ${nowIso.slice(0, 10)}`,
      primaryType: "note",
      content,
      summary: `来自定期简报 ${digest.name}，涵盖 ${citations.length} 条引用。`,
      tags: [...digest.outputTags],
      category: digest.outputCategory ?? "笔记",
      format: "markdown",
      source: {
        kind: "text",
        label: digest.name,
        labelKind: "subscription_digest",
      },
      securityLevel: digest.securityLevel,
      cloudPolicy: digest.cloudPolicy,
      hasSecret: false,
      saveMode: "inline",
      digestMeta,
      createdAt: nowIso,
      updatedAt: nowIso,
      revision: 1,
    };
    this.items.unshift(newItem);
    const tracked =
      this.subscriptionDigestItems.get(digest.id) ?? new Set<string>();
    tracked.add(digestItemId);
    this.subscriptionDigestItems.set(digest.id, tracked);

    const run: SubscriptionDigestRunDto = {
      id: runId,
      digestId: digest.id,
      trigger: "manual",
      status: "succeeded",
      generationMode: "local_extractive",
      windowStartAt: windowStartIso,
      windowEndAt: nowIso,
      sourceItemCount: citations.length,
      citedItemCount: citations.length,
      excludedPrivateCount: 0,
      digestItemId,
      startedAt: nowIso,
      finishedAt: nowIso,
      durationMs: 24,
    };
    const runs = this.subscriptionDigestRuns.get(digest.id) ?? [];
    runs.unshift(run);
    this.subscriptionDigestRuns.set(digest.id, runs.slice(0, 50));

    const updated: SubscriptionDigestDto = {
      ...digest,
      lastRunAt: nowIso,
      lastWindowEndAt: nowIso,
      lastDigestItemId: digestItemId,
      latestRun: run,
      updatedAt: nowIso,
    };
    this.subscriptionDigests[idx] = updated;
    return {
      digest: updated,
      run,
      digestItemId,
      enqueuedJobs: 1,
    };
  }

  async listSubscriptionDigestRuns(
    input: ListSubscriptionDigestRunsInput,
  ): Promise<SubscriptionDigestRunDto[]> {
    await this.wait();
    const runs = this.subscriptionDigestRuns.get(input.digestId);
    if (!runs) {
      throw new DesktopBridgeError("订阅简报不存在。", "subscription_not_found");
    }
    const offset = input.offset ?? 0;
    const limit = input.limit ?? 20;
    return runs.slice(offset, offset + limit);
  }

  private isMockInheritEnabled(item: LibraryItem): boolean {
    if (item.source.kind === "folder") {
      return this.watchSettings.watchFolders;
    }
    if (item.source.kind === "file") {
      return item.saveMode === "reference"
        ? this.watchSettings.watchReferenceFiles
        : this.watchSettings.watchManagedFiles;
    }
    return false;
  }

  private isMockTargetEnabled(item: LibraryItem): boolean {
    if (!this.watchSettings.enabled) {
      return false;
    }
    const mode = item.watchStatus?.watchMode ?? "inherit";
    if (mode === "disabled") return false;
    if (mode === "enabled") return true;
    return this.isMockInheritEnabled(item);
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
    .toLocaleLowerCase(getLocale());
  return haystack.includes(token);
}

/**
 * 混合检索的匹配字段：标题/正文/标签/分类统一小写后做子串判断。
 *
 * 与 `searchItems` 的 `matchesToken` 分开，是因为混合检索把分类也算进命中面，
 * 而列表搜索保持旧的“标题/正文/标签”语义不变。
 */
function matchesHybridToken(item: LibraryItem, token: string): boolean {
  const haystack = [
    item.title,
    item.content,
    item.tags.join(" "),
    item.category ?? "",
  ]
    .join("\n")
    .toLocaleLowerCase(getLocale());
  return haystack.includes(token);
}

/**
 * 把一个内存条目投影成混合检索命中。
 *
 * Mock 没有真实的文档/分块层：`documentId` 用条目 id、`chunkId` 用
 * `item.id#0` 这样的稳定占位值，只用于对齐字段，不代表核心的 chunk 编号。
 * `sourceLocator` 只取真实定位串；没有定位串时为 null，不拿展示文案冒充定位。
 */
function hybridHit(item: LibraryItem): HybridSearchHit {
  return {
    itemId: item.id,
    documentId: item.id,
    chunkId: `${item.id}#0`,
    title: item.title,
    primaryType: item.primaryType,
    category: item.category ?? null,
    tags: [...item.tags],
    snippet: item.content.slice(0, MOCK_SNIPPET_LENGTH),
    ...(item.summary ? { summary: item.summary } : {}),
    score: MOCK_HIT_SCORE,
    updatedAt: item.updatedAt,
    sourceLocator: item.source.location ?? null,
    cloudPolicy: item.cloudPolicy,
    securityLevel: item.securityLevel,
    ...(item.format ? { format: item.format } : {}),
    sourceKind: item.source.kind,
    ...(item.source.kind === "url" && item.source.location
      ? { sourceUrl: item.source.location }
      : {}),
    ...(item.source.kind === "folder" && item.source.location
      ? { sourceLocation: item.source.location }
      : {}),
    hasSecret: item.hasSecret,
    ftsRank: 1,
    ...(item.assetPreview ? { assetPreview: { ...item.assetPreview } } : {}),
    ...(item.folderSummary
      ? { folderSummary: structuredClone(item.folderSummary) }
      : {}),
    ...(!item.hasSecret &&
    item.securityLevel !== "secret" &&
    item.linkedWebpages &&
    item.linkedWebpages.length > 0
      ? { linkedWebpages: structuredClone(item.linkedWebpages) }
      : {}),
  };
}

function cloneSearchFilters(
  filters?: SearchHistoryFilters,
): SearchHistoryFilters {
  if (!filters) {
    return {};
  }
  return {
    ...(filters.category ? { category: filters.category } : {}),
    ...(filters.tags && filters.tags.length > 0 ? { tags: [...filters.tags] } : {}),
    ...(filters.format ? { format: filters.format } : {}),
    ...(filters.updatedAfter ? { updatedAfter: filters.updatedAfter } : {}),
    ...(filters.updatedBefore ? { updatedBefore: filters.updatedBefore } : {}),
  };
}

function cloneSearchHistory(entry: SearchHistoryEntry): SearchHistoryEntry {
  return {
    ...entry,
    filters: cloneSearchFilters(entry.filters),
  };
}

function buildMockPresentation(
  question: string,
  matches: LibraryItem[],
  liveIds: Set<string>,
): Record<string, unknown> | undefined {
  if (matches.length === 0) {
    return undefined;
  }
  const newCount = matches.filter((item) => !liveIds.has(item.id)).length;
  const categoryCount = new Set(matches.map((item) => item.category ?? "未分类")).size;
  const itemsById: Record<string, Record<string, unknown>> = {};
  for (const item of matches) {
    itemsById[item.id] = {
      itemId: item.id,
      title: item.title,
      primaryType: item.primaryType,
      format: item.format ?? null,
      category: item.category ?? null,
      tags: [...item.tags],
      sourceKind: item.source.kind,
      sourceLocation: item.source.location ?? item.source.label ?? null,
      sourceUrl: item.source.kind === "url" ? (item.source.location ?? null) : null,
      hasSecret: item.hasSecret,
      cloudPolicy: item.cloudPolicy,
      securityLevel: item.securityLevel,
      updatedAt: item.updatedAt,
      assetPreview: item.assetPreview ?? null,
      linkedWebpages:
        !item.hasSecret &&
        item.securityLevel !== "secret" &&
        item.linkedWebpages &&
        item.linkedWebpages.length > 0
          ? structuredClone(item.linkedWebpages)
          : null,
    };
  }

  const sections: Array<Record<string, unknown>> = [
    {
      id: "sec-mock-summary",
      kind: "highlights",
      title: "检索摘要",
      bullets: [
        `推荐条目：${matches.length} 条`,
        `新增补充：${newCount} 条（${newCount > 0 ? "实时检索未直接命中" : "基于当前检索结果提炼"}）`,
        `覆盖分类：${categoryCount} 类`,
      ],
    },
    {
      id: "sec-mock-cards",
      kind: "cards",
      title: "Agent 推荐与拓展关联",
      displayHint: "auto",
      items: matches.map((item) => ({
        itemId: item.id,
        reason: liveIds.has(item.id)
          ? "key_hit：与查询高度相关，建议结合上下文核对细节。"
          : "在实时列表之外发现的关联条目。",
        displayHint: "auto",
        highlights: [item.content.slice(0, 140)].filter(Boolean),
      })),
    },
  ];

  if (matches.length >= 2) {
    sections.push({
      id: "sec-mock-compare",
      kind: "compare",
      title: "条目维度对比",
      compareFields: ["分类", "格式", "标签"],
      items: matches.map((item) => ({
        itemId: item.id,
        cells: [
          item.category ?? "未分类",
          item.format ?? item.primaryType,
          item.tags.join(" / ") || "—",
        ],
      })),
    });
  }

  const followups = [
    {
      label: "对比核心差异",
      query: `对比 ${question} 相关条目的核心差异`,
      intent: "compare",
    },
    {
      label: "梳理关键脉络",
      query: `梳理 ${question} 的关键要点与时间线`,
      intent: "expand",
    },
    {
      label: "整理待办清单",
      query: `整理 ${question} 的待办检查清单`,
      intent: "refine",
    },
  ];

  return {
    schemaVersion: 2,
    title: `关于「${question}」的深度推荐`,
    summary: `结合本地检索命中与关联上下文，整理了 ${matches.length} 条相关条目。`,
    layoutHint: "auto",
    sections,
    followups,
    itemsById,
  };
}

/**
 * 从内存条目派生某个实体种类的 label → 条目数。
 *
 * 空白 label 跳过；同一条目重复出现的同一个 label 只计一次。
 */
function entityLabelCounts(
  items: LibraryItem[],
  kind: "category" | "tag",
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const item of items) {
    const labels = kind === "category" ? [item.category ?? ""] : item.tags;
    const seen = new Set<string>();
    for (const raw of labels) {
      const label = raw.trim();
      if (!label || seen.has(label)) {
        continue;
      }
      seen.add(label);
      counts.set(label, (counts.get(label) ?? 0) + 1);
    }
  }
  return counts;
}

/** 把纠错请求里的 wire 策略字符串收窄成 generated 的 `CloudPolicy`。 */
function wireCloudPolicy(raw: string): CloudPolicy {
  if (raw === "local_only" || raw === "cloud_allowed") {
    return raw;
  }
  throw new DesktopBridgeError("未知的内容云端策略。", "validation_error");
}

/** label 用码位序比较（与存储层 `ORDER BY name` 一致），不用拼音序。 */
function compareLabels(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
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

/**
 * 两个内存条目的共享分类；与存储原文一致（区分大小写），没有则为 null。
 *
 * 对应 `relation_build` 的规则边：同分类是最基础的关联信号。
 */
function sharedCategory(left: LibraryItem, right: LibraryItem): string | null {
  const category = left.category?.trim();
  if (!category) {
    return null;
  }
  return right.category === category ? category : null;
}

/**
 * 两个内存条目的共享标签：忽略大小写、去重，证据保留左侧条目的写法。
 *
 * 与核心 `relation_build` 的证据语义一致——匹配不区分大小写，但报告的是条目
 * 自己的标签文本，不把比较时的小写形态写回结果。
 */
function sharedTags(left: LibraryItem, right: LibraryItem): string[] {
  const rightKeys = new Set(
    right.tags.map((tag) => tag.toLocaleLowerCase(getLocale())),
  );
  const shared: string[] = [];
  const seen = new Set<string>();
  for (const tag of left.tags) {
    const key = tag.toLocaleLowerCase(getLocale());
    if (!rightKeys.has(key) || seen.has(key)) {
      continue;
    }
    seen.add(key);
    shared.push(tag);
  }
  return shared;
}

function cloneItem(item: LibraryItem): LibraryItem {
  return {
    ...item,
    tags: [...item.tags],
    source: { ...item.source },
    ...(item.watchStatus ? { watchStatus: { ...item.watchStatus } } : {}),
    ...(item.linkedWebpages
      ? { linkedWebpages: structuredClone(item.linkedWebpages) }
      : {}),
  };
}

/**
 * 分类计数：跳过空类别，按 `count DESC, name ASC` 排序。
 *
 * 名称比较用码位序（与存储层的 `ORDER BY name` 一致），而不是 `localeCompare`
 * 的拼音序，避免 Mock 与核心的次序不同。已删除条目不在 `items` 里，因此
 * 天然不计入。
 */
function categoryCounts(items: LibraryItem[]): CategorySummary[] {
  const counts = new Map<string, number>();
  for (const item of items) {
    const name = item.category?.trim();
    if (!name) {
      continue;
    }
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  return [...counts.entries()]
    .map(([name, count]) => ({ name, count }))
    .sort(
      (left, right) =>
        right.count - left.count ||
        (left.name < right.name ? -1 : left.name > right.name ? 1 : 0),
    );
}

/** 最近更新在前；同一时间戳用 id 兜底，保证分页顺序稳定。 */
function sortNarratives(narratives: NarrativeSummary[]): NarrativeSummary[] {
  return [...narratives].sort(
    (left, right) =>
      right.updatedAt.localeCompare(left.updatedAt) ||
      left.id.localeCompare(right.id),
  );
}

/** 叙事深拷贝：成员数组不与调用方共享。 */
function cloneNarrative(narrative: NarrativeSummary): NarrativeSummary {
  return { ...narrative, itemIds: [...narrative.itemIds] };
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
      title: "欢迎使用信息流",
      primaryType: "note",
      content:
        "先保存，再理解。\n\n这里是桌面端的开发预览，所有内容都来自内存 Mock。后续接入本地核心后，文本、文件与链接会统一进入信息库，并可检索、分类和关联。\n\n可以试着在左侧收入一段文字，或搜索“悬浮球”。",
      tags: ["入门", "信息管家"],
      category: "信息管理",
      format: "markdown",
      source: { kind: "text", label: "系统示例" },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      hasSecret: false,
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
      category: "架构设计",
      format: "html",
      source: {
        kind: "url",
        label: "docs/information-butler-design.md",
        location: "https://example.invalid/inflow/design",
      },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      hasSecret: false,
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
      category: "信息管理",
      format: "text",
      source: { kind: "text", label: "设计文档摘录" },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      hasSecret: false,
      saveMode: "inline",
      createdAt: minutesAgo(1440),
      updatedAt: minutesAgo(1440),
      revision: 1,
    },
  ];
}

/**
 * 演示叙事：显式内存数据，成员只引用 `buildSeedItems` 里的条目。
 *
 * 与真实核心一致地“最近更新在前”，但不做真实聚合、不调用模型；
 * `seed=false` 时不创建任何叙事，`listNarratives` 因此返回空数组。
 */
function buildSeedNarratives(now: Date): NarrativeSummary[] {
  const minutesAgo = (minutes: number) =>
    new Date(now.getTime() - minutes * 60_000).toISOString();

  return [
    {
      id: "mock-narrative-desktop-architecture",
      title: "桌面壳与信息管家的架构取舍",
      purposeKey: "architecture_review",
      purpose: "用于讨论桌面壳、桥接层与本地核心的职责边界。",
      summary:
        "Tauri 只负责窗口与系统集成，数据统一经 DesktopBridge 进入同一个应用服务；界面层不直接实现业务逻辑。",
      status: "active",
      origin: "pipeline",
      algorithmVersion: 1,
      revision: 2,
      itemIds: ["mock-seed-tauri", "mock-seed-welcome"],
      createdAt: minutesAgo(360),
      updatedAt: minutesAgo(60),
    },
    {
      id: "mock-narrative-capture-flow",
      title: "信息收入的固定流程",
      purposeKey: "capture_checklist",
      purpose: "用于复盘收入流程与入库后的派生步骤。",
      summary:
        "收到内容先建条目，原文与派生数据分离；收入只负责持久化与入队，解析失败不丢条目。",
      status: "active",
      origin: "pipeline",
      algorithmVersion: 1,
      revision: 1,
      itemIds: ["mock-seed-checklist", "mock-seed-welcome"],
      createdAt: minutesAgo(1500),
      updatedAt: minutesAgo(1440),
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

function computeMockDigestNextRun(
  cadence: SubscriptionDigestDto["cadence"],
  hour: number,
  minute: number,
  weekdayIso: number,
  tzOffsetMinutes: number,
  now: Date,
): string {
  const offsetMs = tzOffsetMinutes * 60_000;
  const localMs = now.getTime() + offsetMs;
  const localDate = new Date(localMs);
  localDate.setUTCHours(hour, minute, 0, 0);
  if (cadence === "weekly") {
    const currentIso = localDate.getUTCDay() === 0 ? 7 : localDate.getUTCDay();
    const diff = (weekdayIso - currentIso + 7) % 7;
    localDate.setUTCDate(localDate.getUTCDate() + diff);
  }
  if (localDate.getTime() <= localMs) {
    localDate.setUTCDate(localDate.getUTCDate() + (cadence === "daily" ? 1 : 7));
  }
  return new Date(localDate.getTime() - offsetMs).toISOString();
}