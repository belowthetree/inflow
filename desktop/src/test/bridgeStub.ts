import { vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MOCK_PIPELINE_STAGE_DEFINITIONS } from "../bridge/MockDesktopBridge";
import type { PipelineSettingsView } from "../bridge/types";
import type { StorageSettings } from "../bridge/types";
import type {
  EmbeddingPage,
  EmbeddingRebuildProgress,
  EmbeddingVectorStatus,
  LocaleSettingsView,
  MemorySettingsView,
  SelectionCaptureSettings,
  SelectionTriggerMode,
} from "../bridge/types";
import {
  DEFAULT_MODEL_SETTINGS,
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
  DEFAULT_SELECTION_EXCLUDED_APPS,
  DEFAULT_SELECTION_HOTKEY,
  DEFAULT_SUBSCRIPTION_SETTINGS,
  DEFAULT_UPDATE_SETTINGS,
  DEFAULT_WATCH_RUNTIME_STATUS,
  DEFAULT_WATCH_SETTINGS,
  DEFAULT_WEB_TOOLS_SETTINGS,
  DEFAULT_WHISPER_MODEL_STATUS,
} from "../bridge/types";

const MANAGED_MODEL_STATUS = {
  ...DEFAULT_WHISPER_MODEL_STATUS,
  configured: true,
  model: {
    name: "ggml-small.bin",
    sizeBytes: 487_601_967,
    origin: "managed" as const,
  },
};

export const TEST_STORAGE_SETTINGS: StorageSettings = {
  dataDir: "C:\\InfoWorldData",
  defaultDataDir: "C:\\Users\\test\\.infoworld",
  configuredDataDir: "C:\\InfoWorldData",
  source: "settings",
  canUpdate: true,
  restartRequired: false,
};

export const TEST_EMBEDDING_VECTOR: EmbeddingVectorStatus = {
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

export const TEST_EMBEDDING_PAGE: EmbeddingPage = {
  settings: {
    provider: "builtin_onnx",
    model: "bge-small-zh-v1.5",
    dimensions: 512,
    baseUrl: "",
    apiKeyEnv: "",
    device: "auto",
  },
  models: {
    activeModel: "bge-small-zh-v1.5",
    downloading: false,
    models: [
      {
        id: "bge-small-zh-v1.5",
        name: "BGE Small 中文",
        description: "体积最小、速度最快的中文模型。",
        dimensions: 512,
        maxTokens: 512,
        languages: "中文",
        license: "MIT",
        licenseUrl: "https://huggingface.co/BAAI/bge-small-zh-v1.5",
        downloadBytes: 24_343_727,
        installed: true,
        selected: true,
        installedAt: "2026-12-02T12:00:00Z",
      },
      {
        id: "bge-m3",
        name: "BGE-M3 多语",
        description: "支持 8192 上下文的多语模型。",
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
        description: "最小的英文模型。",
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
    ],
  },
  vector: TEST_EMBEDDING_VECTOR,
  // 测试桥接不执行真实推理：与浏览器预览的 Mock 桥接保持一致，尚未加载会话。
  runtime: {
    requestedDevice: "auto",
    activeDevice: null,
    fallbackReason: null,
  },
};

export const TEST_EMBEDDING_REBUILD_PROGRESS: EmbeddingRebuildProgress = {
  active: false,
  completedChunks: 0,
  totalChunks: 0,
};

/** 默认记忆设置：与核心默认值一致（采集开、查询文本关、候选关）。 */
export const TEST_MEMORY_SETTINGS: MemorySettingsView = {
  demandCollectionEnabled: true,
  storeQueryText: false,
  sessionPreferenceCandidates: false,
  settingsRevision: 1,
  defaults: true,
};

/**
 * 测试用流水线设置视图：四个内置工序与 Mock/核心同名同序。
 *
 * 每次调用都返回深拷贝，避免测试之间共享阶段对象或选项表。
 */
export function testPipelineSettingsView(): PipelineSettingsView {
  return {
    settings: {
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
    },
    definitions: MOCK_PIPELINE_STAGE_DEFINITIONS.map((definition) => ({
      ...definition,
      options: definition.options.map((option) => ({ ...option })),
    })),
  };
}

/** 完整的 DesktopBridge 测试桩，新增契约只需在这里补一次默认值。 */
export function createBridgeStub(
  overrides: Partial<DesktopBridge> = {},
): DesktopBridge {
  const defaults: DesktopBridge = {
    info: {
      runtime: "mock",
      bridgeName: "TestBridge",
      storage: "memory",
      persistence: false,
      description: "测试内存桥接，不会写入磁盘",
    },
    agentAsk: vi.fn<DesktopBridge["agentAsk"]>().mockResolvedValue({
      sessionId: "test-session",
      mode: "mock",
      status: "answered",
      answer: "测试回答",
      steps: 1,
      citations: [],
    }),
    agentStart: vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-test", sessionId: "test-session" }),
    agentEvents: vi.fn<DesktopBridge["agentEvents"]>().mockResolvedValue({
      runId: "run-test",
      cursor: 0,
      events: [{ type: "text", text: "测试回答" }],
      done: true,
      result: {
        sessionId: "test-session",
        mode: "mock",
        status: "answered",
        answer: "测试回答",
        steps: 1,
        citations: [],
      },
    }),
    agentCancel: vi
      .fn<DesktopBridge["agentCancel"]>()
      .mockResolvedValue({ cancelled: true }),
    listAgentSessions: vi
      .fn<DesktopBridge["listAgentSessions"]>()
      .mockResolvedValue({ sessions: [], total: 0 }),
    getAgentSession: vi
      .fn<DesktopBridge["getAgentSession"]>()
      .mockRejectedValue(new Error("会话不存在。")),
    listSearchHistory: vi
      .fn<DesktopBridge["listSearchHistory"]>()
      .mockResolvedValue({ entries: [], total: 0 }),
    recordSearchHistory: vi
      .fn<DesktopBridge["recordSearchHistory"]>()
      .mockImplementation(async (input) => ({
        id: "hist-test",
        query: input.query,
        kind: "instant_click",
        searchMode: input.searchMode ?? "hybrid",
        filters: input.filters ?? {},
        sessionId: null,
        clickedItemId: input.clickedItemId ?? null,
        resultCount: input.resultCount ?? 0,
        pinned: false,
        createdAt: "2026-01-02T03:04:05.000Z",
        updatedAt: "2026-01-02T03:04:05.000Z",
      })),
    pinSearchHistory: vi
      .fn<DesktopBridge["pinSearchHistory"]>()
      .mockImplementation(async (input) => ({
        id: input.id,
        query: "测试查询",
        kind: "agent",
        searchMode: "hybrid",
        filters: {},
        sessionId: null,
        clickedItemId: null,
        resultCount: 0,
        pinned: input.pinned,
        createdAt: "2026-01-02T03:04:05.000Z",
        updatedAt: "2026-01-02T03:04:05.000Z",
      })),
    deleteSearchHistory: vi
      .fn<DesktopBridge["deleteSearchHistory"]>()
      .mockImplementation(async (id) => ({ deletedId: id })),
    clearSearchHistory: vi
      .fn<DesktopBridge["clearSearchHistory"]>()
      .mockResolvedValue({ clearedCount: 0 }),
    // 记忆相关的默认空值：需要数据的测试自己覆盖这些桩。
    getMemorySettings: vi
      .fn<DesktopBridge["getMemorySettings"]>()
      .mockResolvedValue({ ...TEST_MEMORY_SETTINGS }),
    updateMemorySettings: vi
      .fn<DesktopBridge["updateMemorySettings"]>()
      .mockImplementation(async (input) => ({
        demandCollectionEnabled:
          input.demandCollectionEnabled ??
          TEST_MEMORY_SETTINGS.demandCollectionEnabled,
        storeQueryText:
          input.storeQueryText ?? TEST_MEMORY_SETTINGS.storeQueryText,
        sessionPreferenceCandidates:
          input.sessionPreferenceCandidates ??
          TEST_MEMORY_SETTINGS.sessionPreferenceCandidates,
        settingsRevision: TEST_MEMORY_SETTINGS.settingsRevision + 1,
        defaults: false,
      })),
    memoryRequestConfirmation: vi
      .fn<DesktopBridge["memoryRequestConfirmation"]>()
      .mockImplementation(async (input) => ({
        token: "test-confirmation-token",
        operation: input.operation,
      })),
    memoryClearBehaviorHistory: vi
      .fn<DesktopBridge["memoryClearBehaviorHistory"]>()
      .mockResolvedValue({
        clearedEvents: 0,
        clearedDerivedDemands: 0,
        keptEntries: 0,
        occurredAt: "2026-01-02T03:04:05.000Z",
      }),
    memoryFind: vi
      .fn<DesktopBridge["memoryFind"]>()
      .mockImplementation(async (options = {}) => ({
        entries: [],
        count: 0,
        limit: options.limit ?? 20,
        cursor: null,
      })),
    memoryRead: vi
      .fn<DesktopBridge["memoryRead"]>()
      .mockRejectedValue(
        new DesktopBridgeError("测试桥接没有记忆条目。", "memory_invalid_ref"),
      ),
    memoryFeedback: vi
      .fn<DesktopBridge["memoryFeedback"]>()
      .mockImplementation(async (input) => ({
        entryId: input.entryId,
        kind: "preference",
        status: input.action === "reject" ? "rejected" : "active",
        origin: "user",
        isDerived: false,
        pinned: input.action === "pin",
        userConfirmed: input.action !== "reject",
        intent: null,
        evidenceState: "supported",
        revision: input.expectedRevision + 1,
        updatedAt: "2026-01-02T03:04:05.000Z",
        ref: `iwmem1.test-${input.expectedRevision + 1}`,
      })),
    getModelSettings: vi
      .fn<DesktopBridge["getModelSettings"]>()
      .mockResolvedValue({ ...DEFAULT_MODEL_SETTINGS }),
    saveModelProviders: vi
      .fn<DesktopBridge["saveModelProviders"]>()
      .mockImplementation(async (settings) => ({
        activeProvider: settings.activeProvider,
        available: false,
        providers: settings.providers.map((provider) => ({
          ...provider,
          enabledModels: [...provider.enabledModels],
          // 缺省档位与核心一致：旧调用方不带字段时回落默认。
          reasoningEffort: provider.reasoningEffort ?? "auto",
          visionEnabled: provider.visionEnabled ?? true,
          apiKeyConfigured: false,
          apiKeySource: "none" as const,
          available: false,
        })),
      })),
    updateModelProviderKey: vi
      .fn<DesktopBridge["updateModelProviderKey"]>()
      .mockResolvedValue({ ...DEFAULT_MODEL_SETTINGS }),
    listModels: vi.fn<DesktopBridge["listModels"]>().mockResolvedValue({
      provider: "opencode_go",
      models: ["glm-5.1", "glm-4.6"],
    }),
    testModel: vi.fn<DesktopBridge["testModel"]>().mockResolvedValue({
      provider: "opencode_go",
      model: "glm-5.1",
      reply: "pong",
    }),
    getStorageSettings: vi
      .fn<DesktopBridge["getStorageSettings"]>()
      .mockResolvedValue({ ...TEST_STORAGE_SETTINGS }),
    updateStorageSettings: vi
      .fn<DesktopBridge["updateStorageSettings"]>()
      .mockImplementation(async (dataDir) => ({
        ...TEST_STORAGE_SETTINGS,
        configuredDataDir: dataDir,
        restartRequired: true,
      })),
    captureText: vi.fn<DesktopBridge["captureText"]>(),
    captureUrl: vi
      .fn<DesktopBridge["captureUrl"]>()
      .mockImplementation(async (input) => ({
        item: {
          id: "url-item",
          title: input.title ?? input.url,
          primaryType: "webpage",
          content: "",
          tags: [],
          source: {
            kind: "url",
            label: "example.com",
            location: input.url,
          },
          securityLevel: input.securityLevel ?? "normal",
          cloudPolicy:
            input.cloudPolicy ??
            (input.securityLevel === "private"
              ? "local_only"
              : "cloud_allowed"),
          hasSecret: false,
          saveMode: "inline",
          createdAt: "2026-01-02T03:04:05.000Z",
          updatedAt: "2026-01-02T03:04:05.000Z",
          revision: 1,
        },
        jobId: input.enqueueFetch ? "job-fetch-1" : null,
      })),
    captureFile: vi.fn<DesktopBridge["captureFile"]>(),
    captureSecret: vi
      .fn<DesktopBridge["captureSecret"]>()
      .mockImplementation(async (input) => ({
        item: {
          id: "secret-item",
          title: input.title ?? "密码条目",
          primaryType: "note",
          content: input.description,
          tags: [],
          source: { kind: "text", label: "测试桥接" },
          securityLevel: input.securityLevel ?? "private",
          cloudPolicy: "local_only",
          hasSecret: true,
          saveMode: "inline",
          createdAt: "2026-01-02T03:04:05.000Z",
          updatedAt: "2026-01-02T03:04:05.000Z",
          revision: 1,
        },
        jobId: null,
      })),
    updateSecret: vi
      .fn<DesktopBridge["updateSecret"]>()
      .mockImplementation(async (input) => ({
        id: input.itemId,
        title: "密码条目",
        primaryType: "note",
        content: input.description ?? "原描述",
        tags: [],
        source: { kind: "text", label: "测试桥接" },
        securityLevel: "private",
        cloudPolicy: "local_only",
        hasSecret: true,
        saveMode: "inline",
        createdAt: "2026-01-02T03:04:05.000Z",
        updatedAt: "2026-01-02T03:04:05.000Z",
        revision:
          input.expectedRevision + (input.description === undefined ? 0 : 1),
      })),
    revealSecret: vi
      .fn<DesktopBridge["revealSecret"]>()
      .mockRejectedValue(
        new DesktopBridgeError(
          "这个条目没有保存密码。",
          "secret_store_error",
          { reason: "no_secret" },
        ),
      ),
    searchItems: vi.fn<DesktopBridge["searchItems"]>().mockResolvedValue({
      items: [],
      total: 0,
      query: "",
    }),
    // 新增集合读取的默认空值：需要数据的测试自己覆盖这两个桩。
    listCategories: vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue([]),
    listNarratives: vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue([]),
    // 新增检索/纠错的默认空值：需要数据的测试自己覆盖这三个桩。
    searchHybrid: vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockImplementation(async (input) => ({
        query: input.query,
        mode: input.mode ?? "hybrid",
        count: 0,
        degraded: false,
        degradedReason: null,
        hits: [],
      })),
    semanticEntitySearch: vi
      .fn<DesktopBridge["semanticEntitySearch"]>()
      .mockImplementation(async (input) => ({
        query: input.query,
        kind: input.kind,
        providerId: "mock",
        model: "mock-lexical",
        dimensions: 0,
        total: 0,
        hits: [],
      })),
    getItem: vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(null),
    deleteItem: vi
      .fn<DesktopBridge["deleteItem"]>()
      .mockImplementation(async (itemId) => ({ itemId })),
    updateItem: vi
      .fn<DesktopBridge["updateItem"]>()
      .mockImplementation(async (input) => ({
        id: input.itemId,
        title: input.title ?? "测试条目",
        primaryType: "note",
        content: "测试正文",
        tags: [...(input.tags ?? [])],
        category: input.category,
        source: { kind: "text", label: "测试桥接" },
        securityLevel: "normal",
        cloudPolicy:
          input.cloudPolicy === "cloud_allowed" ? "cloud_allowed" : "local_only",
        hasSecret: false,
        saveMode: "inline",
        createdAt: "2026-01-02T03:04:05.000Z",
        updatedAt: "2026-01-02T03:04:05.000Z",
        revision: input.expectedRevision + 1,
      })),
    listJobs: vi.fn<DesktopBridge["listJobs"]>().mockResolvedValue([]),
    jobCounts: vi.fn<DesktopBridge["jobCounts"]>().mockResolvedValue({
      queued: 0,
      running: 0,
      retry_wait: 0,
      succeeded: 0,
      failed: 0,
      cancelled: 0,
    }),
    retryJob: vi.fn<DesktopBridge["retryJob"]>(),
    cancelJob: vi.fn<DesktopBridge["cancelJob"]>(),
    deleteJob: vi
      .fn<DesktopBridge["deleteJob"]>()
      .mockImplementation(async (jobId) => ({ jobId })),
    clearJobs: vi
      .fn<DesktopBridge["clearJobs"]>()
      .mockResolvedValue({ clearedCount: 0 }),
    getJobDetails: vi
      .fn<DesktopBridge["getJobDetails"]>()
      .mockRejectedValue(
        new DesktopBridgeError(
          "测试桥接没有后台任务，因此没有任务详情。",
          "not_found",
        ),
      ),
    getParsingSettings: vi
      .fn<DesktopBridge["getParsingSettings"]>()
      .mockResolvedValue({ ...DEFAULT_PARSING_SETTINGS }),
    updateParsingSettings: vi
      .fn<DesktopBridge["updateParsingSettings"]>()
      .mockImplementation(async (settings) => ({
        ...DEFAULT_PARSING_SETTINGS,
        ...settings,
      })),
    parsingStatus: vi
      .fn<DesktopBridge["parsingStatus"]>()
      .mockResolvedValue(DEFAULT_PARSING_STATUS),
    getPipelineSettings: vi
      .fn<DesktopBridge["getPipelineSettings"]>()
      .mockImplementation(async () => testPipelineSettingsView()),
    updatePipelineSettings: vi
      .fn<DesktopBridge["updatePipelineSettings"]>()
      .mockImplementation(async (settings) => ({
        settings: {
          version: settings.version,
          enabled: settings.enabled,
          stages: settings.stages.map((stage) => ({
            id: stage.id,
            enabled: stage.enabled,
            options: { ...stage.options },
          })),
        },
        definitions: testPipelineSettingsView().definitions,
      })),
    narrativesForItem: vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue([]),
    relationsForItem: vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue([]),
    getPipelineModel: vi
      .fn<DesktopBridge["getPipelineModel"]>()
      .mockResolvedValue({ options: [], selected: null }),
    updatePipelineModel: vi
      .fn<DesktopBridge["updatePipelineModel"]>()
      .mockResolvedValue({ options: [], selected: null }),
    getWhisperModelStatus: vi
      .fn<DesktopBridge["getWhisperModelStatus"]>()
      .mockResolvedValue({ ...DEFAULT_WHISPER_MODEL_STATUS }),
    downloadWhisperModel: vi
      .fn<DesktopBridge["downloadWhisperModel"]>()
      .mockResolvedValue({ ...MANAGED_MODEL_STATUS }),
    cancelWhisperModelDownload: vi
      .fn<DesktopBridge["cancelWhisperModelDownload"]>()
      .mockResolvedValue({ cancelled: false }),
    whisperModelDownloadProgress: vi
      .fn<DesktopBridge["whisperModelDownloadProgress"]>()
      .mockResolvedValue({
        active: false,
        profileId: "",
        downloadedBytes: 0,
        totalBytes: 0,
      }),
    importWhisperModel: vi
      .fn<DesktopBridge["importWhisperModel"]>()
      .mockResolvedValue({ ...MANAGED_MODEL_STATUS }),
    setWhisperModelPath: vi
      .fn<DesktopBridge["setWhisperModelPath"]>()
      .mockResolvedValue({ ...MANAGED_MODEL_STATUS }),
    getEmbeddingPage: vi
      .fn<DesktopBridge["getEmbeddingPage"]>()
      .mockImplementation(async () => structuredClone(TEST_EMBEDDING_PAGE)),
    saveEmbeddingSettings: vi
      .fn<DesktopBridge["saveEmbeddingSettings"]>()
      .mockImplementation(async (input) => {
        const page = structuredClone(TEST_EMBEDDING_PAGE);
        page.settings = {
          provider: input.provider,
          model: input.model ?? page.settings.model,
          dimensions: input.dimensions ?? page.settings.dimensions,
          baseUrl: input.baseUrl ?? "",
          apiKeyEnv: input.apiKeyEnv ?? "",
          device: input.device ?? page.settings.device,
        };
        page.runtime = {
          ...page.runtime,
          requestedDevice: page.settings.device,
        };
        return page;
      }),
    downloadEmbeddingModel: vi
      .fn<DesktopBridge["downloadEmbeddingModel"]>()
      .mockRejectedValue(
        new DesktopBridgeError(
          "测试桥接不支持下载模型。",
          "unsupported_operation",
        ),
      ),
    cancelEmbeddingModelDownload: vi
      .fn<DesktopBridge["cancelEmbeddingModelDownload"]>()
      .mockResolvedValue({ cancelled: false }),
    embeddingModelDownloadProgress: vi
      .fn<DesktopBridge["embeddingModelDownloadProgress"]>()
      .mockResolvedValue({
        active: false,
        modelId: "",
        downloadedBytes: 0,
        totalBytes: 0,
        file: "",
        filesDone: 0,
        filesTotal: 0,
      }),
    deleteEmbeddingModel: vi
      .fn<DesktopBridge["deleteEmbeddingModel"]>()
      .mockImplementation(
        async () => structuredClone(TEST_EMBEDDING_PAGE.models),
      ),
    verifyEmbeddingModel: vi
      .fn<DesktopBridge["verifyEmbeddingModel"]>()
      .mockResolvedValue(true),
    getVectorStatus: vi
      .fn<DesktopBridge["getVectorStatus"]>()
      .mockImplementation(async () => structuredClone(TEST_EMBEDDING_VECTOR)),
    rebuildVectorIndex: vi
      .fn<DesktopBridge["rebuildVectorIndex"]>()
      .mockImplementation(async () => structuredClone(TEST_EMBEDDING_VECTOR)),
    getVectorRebuildProgress: vi
      .fn<DesktopBridge["getVectorRebuildProgress"]>()
      .mockResolvedValue({ ...TEST_EMBEDDING_REBUILD_PROGRESS }),
    pickFiles: vi.fn<DesktopBridge["pickFiles"]>().mockResolvedValue([]),
    pickFolder: vi.fn<DesktopBridge["pickFolder"]>().mockResolvedValue(null),
    capturePath: vi.fn<DesktopBridge["capturePath"]>(),
    captureFolder: vi.fn<DesktopBridge["captureFolder"]>(),
    getFolderSnapshot: vi
      .fn<DesktopBridge["getFolderSnapshot"]>()
      .mockImplementation(async (itemId) => ({
        itemId,
        rootPath: "E:\\Demo",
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
      })),
    listFolderEntries: vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue({ snapshotId: "", entries: [], total: 0 }),
    rescanFolder: vi.fn<DesktopBridge["rescanFolder"]>(),
    reanalyzeItem: vi
      .fn<DesktopBridge["reanalyzeItem"]>()
      .mockImplementation(async (itemId) => ({
        item: {
          id: itemId,
          title: "测试条目",
          primaryType: "note",
          content: "",
          tags: [],
          source: { kind: "text", label: "手动输入" },
          securityLevel: "normal",
          cloudPolicy: "local_only",
          hasSecret: false,
          saveMode: "inline",
          createdAt: "2026-12-08T00:00:00Z",
          updatedAt: "2026-12-08T00:00:00Z",
          revision: 1,
        },
        jobId: "job-reanalyze-1",
        jobType: "process_pipeline",
        alreadyActive: false,
      })),
    relocateFolder: vi.fn<DesktopBridge["relocateFolder"]>(),
    promoteFolderFile: vi.fn<DesktopBridge["promoteFolderFile"]>(),
    openItemLocation: vi
      .fn<DesktopBridge["openItemLocation"]>()
      .mockResolvedValue(undefined),
    openItemWithDefaultApp: vi
      .fn<DesktopBridge["openItemWithDefaultApp"]>()
      .mockResolvedValue(undefined),
    revealItemInFileManager: vi
      .fn<DesktopBridge["revealItemInFileManager"]>()
      .mockResolvedValue(undefined),
    openItemUrl: vi
      .fn<DesktopBridge["openItemUrl"]>()
      .mockResolvedValue(undefined),
    openMainWindow: vi.fn<DesktopBridge["openMainWindow"]>(),
    dismissCaptureOverlay: vi
      .fn<DesktopBridge["dismissCaptureOverlay"]>()
      .mockResolvedValue(undefined),
    setCaptureOverlayHover: vi
      .fn<DesktopBridge["setCaptureOverlayHover"]>()
      .mockResolvedValue(undefined),
    openCapturedItemInMain: vi
      .fn<DesktopBridge["openCapturedItemInMain"]>()
      .mockResolvedValue(undefined),
    hideQuickSearch: vi
      .fn<DesktopBridge["hideQuickSearch"]>()
      .mockResolvedValue(undefined),
    resizeQuickSearch: vi
      .fn<DesktopBridge["resizeQuickSearch"]>()
      .mockResolvedValue(undefined),
    handoffQuickSearchToMain: vi
      .fn<DesktopBridge["handoffQuickSearchToMain"]>()
      .mockResolvedValue(undefined),
    getQuickSearchSettings: vi
      .fn<DesktopBridge["getQuickSearchSettings"]>()
      .mockResolvedValue({
        enabled: true,
        shortcut: "Alt+Space",
        hideOnBlur: true,
        registered: true,
        conflictMessage: null,
        defaultShortcut: "Alt+Space",
      }),
    updateQuickSearchSettings: vi
      .fn<DesktopBridge["updateQuickSearchSettings"]>()
      .mockImplementation(async (input) => ({
        enabled: input.enabled ?? true,
        shortcut: input.shortcut ?? "Alt+Space",
        hideOnBlur: input.hideOnBlur ?? true,
        registered: input.enabled ?? true,
        conflictMessage: null,
        defaultShortcut: "Alt+Space",
      })),
    getAutostartSettings: vi
      .fn<DesktopBridge["getAutostartSettings"]>()
      .mockResolvedValue({
        enabled: true,
        registered: true,
        supported: true,
        errorMessage: null,
      }),
    updateAutostartSettings: vi
      .fn<DesktopBridge["updateAutostartSettings"]>()
      .mockImplementation(async (input) => ({
        enabled: input.enabled,
        registered: input.enabled,
        supported: true,
        errorMessage: null,
      })),
    ...(() => {
      let current: LocaleSettingsView = {
        preference: "system",
        resolved: "zh-CN",
        systemLocale: "zh-CN",
        aiOutputLanguage: "follow_content",
      };
      return {
        getLocaleSettings: vi
          .fn<DesktopBridge["getLocaleSettings"]>()
          .mockImplementation(async () => ({ ...current })),
        updateLocaleSettings: vi
          .fn<DesktopBridge["updateLocaleSettings"]>()
          .mockImplementation(async (input) => {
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
            const nextPref = input.preference ?? current.preference;
            current = {
              ...current,
              preference: nextPref,
              resolved: nextPref === "system" ? current.systemLocale : nextPref,
              aiOutputLanguage:
                input.aiOutputLanguage ?? current.aiOutputLanguage,
            };
            return { ...current };
          }),
      };
    })(),
    getContextMenuSettings: vi
      .fn<DesktopBridge["getContextMenuSettings"]>()
      .mockResolvedValue({
        enabled: true,
        includeBackground: true,
        registered: true,
        backgroundRegistered: true,
        supported: true,
        skippedInDev: false,
        errorMessage: null,
      }),
    updateContextMenuSettings: (() => {
      let current = {
        enabled: true,
        includeBackground: true,
      };
      return vi
        .fn<DesktopBridge["updateContextMenuSettings"]>()
        .mockImplementation(async (input) => {
          const nextEnabled = input.enabled ?? current.enabled;
          const nextIncludeBackground =
            input.includeBackground ?? current.includeBackground;
          current = {
            enabled: nextEnabled,
            includeBackground: nextIncludeBackground,
          };
          return {
            enabled: nextEnabled,
            includeBackground: nextIncludeBackground,
            registered: nextEnabled,
            backgroundRegistered: nextEnabled && nextIncludeBackground,
            supported: true,
            skippedInDev: false,
            errorMessage: null,
          };
        });
    })(),
    getBrowserBridgeSettings: vi
      .fn<DesktopBridge["getBrowserBridgeSettings"]>()
      .mockResolvedValue({
        enabled: true,
        registered: true,
        supported: true,
        cliAvailable: true,
        extensionDirAvailable: true,
        builtinExtensionId: "aighemglggbcphhpfhmagdcjmmlfgdkn",
        customExtensionIds: [],
        skippedInDev: false,
        errorMessage: null,
      }),
    updateBrowserBridgeSettings: (() => {
      let current = {
        enabled: true,
        customExtensionIds: [] as string[],
      };
      return vi
        .fn<DesktopBridge["updateBrowserBridgeSettings"]>()
        .mockImplementation(async (input) => {
          const nextEnabled = input.enabled ?? current.enabled;
          const nextCustomIds =
            input.customExtensionIds !== undefined
              ? [...input.customExtensionIds]
              : current.customExtensionIds;
          current = {
            enabled: nextEnabled,
            customExtensionIds: nextCustomIds,
          };
          return {
            enabled: nextEnabled,
            registered: nextEnabled,
            supported: true,
            cliAvailable: true,
            extensionDirAvailable: true,
            builtinExtensionId: "aighemglggbcphhpfhmagdcjmmlfgdkn",
            customExtensionIds: [...nextCustomIds],
            skippedInDev: false,
            errorMessage: null,
          };
        });
    })(),
    openBrowserExtensionFolder: vi
      .fn<DesktopBridge["openBrowserExtensionFolder"]>()
      .mockResolvedValue(undefined),
    confirmSelectionCapture: vi
      .fn<DesktopBridge["confirmSelectionCapture"]>()
      .mockImplementation(async (_token, cloudPolicy) => ({
        item: {
          id: "item-sel-1",
          title: "划词摘录",
          primaryType: "note",
          content: "划词摘录",
          tags: [],
          source: { kind: "text", label: "划词添加" },
          securityLevel: "normal",
          cloudPolicy: cloudPolicy ?? "cloud_allowed",
          hasSecret: false,
          saveMode: "inline",
          createdAt: "2026-01-02T03:04:05.000Z",
          updatedAt: "2026-01-02T03:04:05.000Z",
          revision: 1,
        },
        jobId: null,
      })),
    ...(() => {
      let current: {
        enabled: boolean;
        triggerMode: SelectionTriggerMode;
        hotkey: string;
        clipboardFallback: boolean;
        ignoreFullscreen: boolean;
        minChars: number;
        autoHideMs: number;
        excludedApps: string[];
      } = {
        enabled: true,
        triggerMode: "auto",
        hotkey: DEFAULT_SELECTION_HOTKEY,
        clipboardFallback: true,
        ignoreFullscreen: true,
        minChars: 1,
        autoHideMs: 5000,
        excludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
      };
      const snapshot = (): SelectionCaptureSettings => ({
        enabled: current.enabled,
        triggerMode: current.triggerMode,
        hotkey: current.hotkey,
        defaultHotkey: DEFAULT_SELECTION_HOTKEY,
        hotkeyRegistered: current.enabled,
        hotkeyConflictMessage: null,
        clipboardFallback: current.clipboardFallback,
        ignoreFullscreen: current.ignoreFullscreen,
        minChars: current.minChars,
        autoHideMs: current.autoHideMs,
        excludedApps: [...current.excludedApps],
        defaultExcludedApps: [...DEFAULT_SELECTION_EXCLUDED_APPS],
        supported: true,
        active: current.enabled,
        skippedInDev: false,
        accessibilityRequired: false,
        accessibilityGranted: true,
        errorMessage: null,
      });
      return {
        getSelectionCaptureSettings: vi
          .fn<DesktopBridge["getSelectionCaptureSettings"]>()
          .mockImplementation(async () => snapshot()),
        updateSelectionCaptureSettings: vi
          .fn<DesktopBridge["updateSelectionCaptureSettings"]>()
          .mockImplementation(async (input) => {
            current = {
              enabled: input.enabled ?? current.enabled,
              triggerMode: input.triggerMode ?? current.triggerMode,
              hotkey: input.hotkey ?? current.hotkey,
              clipboardFallback:
                input.clipboardFallback ?? current.clipboardFallback,
              ignoreFullscreen:
                input.ignoreFullscreen ?? current.ignoreFullscreen,
              minChars: input.minChars ?? current.minChars,
              autoHideMs: input.autoHideMs ?? current.autoHideMs,
              excludedApps:
                input.excludedApps !== undefined
                  ? [...input.excludedApps]
                  : current.excludedApps,
            };
            return snapshot();
          }),
        openSelectionAccessibilitySettings: vi
          .fn<DesktopBridge["openSelectionAccessibilitySettings"]>()
          .mockResolvedValue(undefined),
        excludeSelectionApp: vi
          .fn<DesktopBridge["excludeSelectionApp"]>()
          .mockImplementation(async (processName) => {
            const clean = processName
              .trim()
              .split(/[/\\]/)
              .pop()
              ?.trim()
              .toLowerCase();
            if (clean && !current.excludedApps.includes(clean)) {
              current = {
                ...current,
                excludedApps: [...current.excludedApps, clean],
              };
            }
            return snapshot();
          }),
      };
    })(),
    getWatchSettings: vi
      .fn<DesktopBridge["getWatchSettings"]>()
      .mockResolvedValue({ ...DEFAULT_WATCH_SETTINGS }),
    updateWatchSettings: vi
      .fn<DesktopBridge["updateWatchSettings"]>()
      .mockImplementation(async (settings) => ({
        ...settings,
        extraIgnorePatterns: [...settings.extraIgnorePatterns],
      })),
    getWatchStatus: vi
      .fn<DesktopBridge["getWatchStatus"]>()
      .mockResolvedValue({ ...DEFAULT_WATCH_RUNTIME_STATUS }),
    setItemWatchMode: vi
      .fn<DesktopBridge["setItemWatchMode"]>()
      .mockImplementation(async (input) => ({
        id: input.itemId,
        title: "测试条目",
        primaryType: "document",
        content: "测试正文",
        tags: [],
        source: { kind: "file", label: "demo.md", location: "E:\\demo.md" },
        securityLevel: "normal",
        cloudPolicy: "local_only",
        hasSecret: false,
        saveMode: "reference",
        watchStatus: {
          watchMode: input.watchMode,
          status: "active",
          driveKind: "fixed",
          effectiveEnabled: input.watchMode !== "disabled",
        },
        createdAt: "2026-01-02T03:04:05.000Z",
        updatedAt: "2026-01-02T03:04:05.000Z",
        revision: 1,
      })),
    reconcileWatchedNow: vi
      .fn<DesktopBridge["reconcileWatchedNow"]>()
      .mockResolvedValue({
        checkedTargets: 0,
        enqueuedFiles: 0,
        enqueuedFolders: 0,
        unchangedSkipped: 0,
        missingDetected: 0,
        cloudPlaceholdersSkipped: 0,
        deferredByPower: 0,
      }),
    getWebToolsSettings: vi
      .fn<DesktopBridge["getWebToolsSettings"]>()
      .mockResolvedValue({ ...DEFAULT_WEB_TOOLS_SETTINGS }),
    updateWebToolsSettings: vi
      .fn<DesktopBridge["updateWebToolsSettings"]>()
      .mockImplementation(async (input) => ({
        enabled:
          input.enabled ??
          (input.apiKey ? true : DEFAULT_WEB_TOOLS_SETTINGS.enabled),
        deepseekBaseUrl:
          input.deepseekBaseUrl?.trim() ||
          DEFAULT_WEB_TOOLS_SETTINGS.deepseekBaseUrl,
        apiKeyConfigured: Boolean(input.apiKey) && !input.clearApiKey,
      })),
    testWebTools: vi.fn<DesktopBridge["testWebTools"]>().mockResolvedValue({
      ok: true,
      endpoint: "https://api.deepseek.com/v1/tools/fetch",
      testedUrl: "https://example.com",
      fetchedTitle: "Example Domain",
      contentChars: 512,
      latencyMs: 24,
    }),
    getSubscriptionSettings: vi
      .fn<DesktopBridge["getSubscriptionSettings"]>()
      .mockResolvedValue({ ...DEFAULT_SUBSCRIPTION_SETTINGS }),
    updateSubscriptionSettings: vi
      .fn<DesktopBridge["updateSubscriptionSettings"]>()
      .mockImplementation(async (settings) => ({ ...settings })),
    getSubscriptionRuntimeStatus: vi
      .fn<DesktopBridge["getSubscriptionRuntimeStatus"]>()
      .mockResolvedValue({
        running: false,
        enabled: true,
        pausedByPower: false,
        activeSyncs: 0,
        totalSubscriptions: 0,
        enabledSubscriptions: 0,
      }),
    listSubscriptions: vi
      .fn<DesktopBridge["listSubscriptions"]>()
      .mockResolvedValue([]),
    discoverFeeds: vi
      .fn<DesktopBridge["discoverFeeds"]>()
      .mockResolvedValue([]),
    testSubscriptionConnection: vi
      .fn<DesktopBridge["testSubscriptionConnection"]>()
      .mockResolvedValue({
        ok: true,
        resolvedTitle: "Stub Feed",
        resolvedKind: "rss_atom",
        sampleCount: 3,
        mailboxes: [],
        latencyMs: 12,
      }),
    createSubscription: vi
      .fn<DesktopBridge["createSubscription"]>()
      .mockImplementation(async (input) => ({
        id: "sub-stub-1",
        kind: input.kind,
        name: input.name,
        enabled: input.enabled ?? true,
        status: (input.enabled ?? true) ? "active" : "paused",
        config: input.config,
        emailConfig: input.emailConfig,
        credentialConfigured: Boolean(input.credential),
        pollIntervalSec: input.pollIntervalSec ?? 1800,
        securityLevel: input.securityLevel ?? "normal",
        cloudPolicy:
          input.cloudPolicy ??
          ((input.securityLevel ?? "normal") === "private"
            ? "local_only"
            : "cloud_allowed"),
        defaultCategory: input.defaultCategory,
        defaultTags: input.defaultTags ?? [],
        autoPipelineMode: input.autoPipelineMode ?? "follow_global",
        maxItemsPerSync: input.maxItemsPerSync ?? 20,
        ingestedCount: 0,
        consecutiveFailures: 0,
        createdAt: "2026-04-01T00:00:00.000Z",
        updatedAt: "2026-04-01T00:00:00.000Z",
      })),
    updateSubscription: vi
      .fn<DesktopBridge["updateSubscription"]>()
      .mockImplementation(async (input) => ({
        id: input.id,
        kind: "rss_atom",
        name: input.name ?? "Stub Feed",
        enabled: input.enabled ?? true,
        status: (input.enabled ?? true) ? "active" : "paused",
        config: input.emailConfig ? undefined : (input.config ?? {
          url: "https://example.com/rss.xml",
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
        }),
        emailConfig: input.emailConfig,
        credentialConfigured: false,
        pollIntervalSec: input.pollIntervalSec ?? 1800,
        securityLevel: input.securityLevel ?? "normal",
        cloudPolicy: input.cloudPolicy ?? "cloud_allowed",
        defaultCategory: input.defaultCategory,
        defaultTags: input.defaultTags ?? [],
        autoPipelineMode: input.autoPipelineMode ?? "follow_global",
        maxItemsPerSync: input.maxItemsPerSync ?? 20,
        ingestedCount: 0,
        consecutiveFailures: 0,
        createdAt: "2026-04-01T00:00:00.000Z",
        updatedAt: "2026-04-01T00:00:00.000Z",
      })),
    deleteSubscription: vi
      .fn<DesktopBridge["deleteSubscription"]>()
      .mockImplementation(async (input) => ({
        id: input.id,
        deletedExclusiveItems: 0,
        retainedSharedItems: 0,
      })),
    syncSubscriptionNow: vi
      .fn<DesktopBridge["syncSubscriptionNow"]>()
      .mockImplementation(async (id) => ({
        subscription: {
          id,
          kind: "rss_atom",
          name: "Stub Feed",
          enabled: true,
          status: "active",
          config: {
            url: "https://example.com/rss.xml",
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
          credentialConfigured: false,
          pollIntervalSec: 1800,
          securityLevel: "normal",
          cloudPolicy: "cloud_allowed",
          defaultTags: [],
          autoPipelineMode: "follow_global",
          maxItemsPerSync: 20,
          ingestedCount: 0,
          consecutiveFailures: 0,
          createdAt: "2026-04-01T00:00:00.000Z",
          updatedAt: "2026-04-01T00:00:00.000Z",
        },
        run: {
          id: "run-stub-1",
          subscriptionId: id,
          trigger: "manual",
          status: "succeeded",
          fetchedCount: 0,
          ingestedCount: 0,
          dedupedCount: 0,
          filteredCount: 0,
          startedAt: "2026-04-01T00:00:00.000Z",
          finishedAt: "2026-04-01T00:00:00.000Z",
          durationMs: 10,
        },
        enqueuedJobs: 0,
      })),
    syncAllSubscriptions: vi
      .fn<DesktopBridge["syncAllSubscriptions"]>()
      .mockResolvedValue({
        results: [],
        totalIngested: 0,
        failedCount: 0,
      }),
    listSubscriptionRuns: vi
      .fn<DesktopBridge["listSubscriptionRuns"]>()
      .mockResolvedValue([]),
    importOpml: vi.fn<DesktopBridge["importOpml"]>().mockResolvedValue({
      createdCount: 0,
      skippedDuplicateCount: 0,
      createdIds: [],
    }),
    exportOpml: vi.fn<DesktopBridge["exportOpml"]>().mockResolvedValue({
      opmlXml: '<?xml version="1.0" encoding="UTF-8"?><opml version="2.0"><body/></opml>',
      exportedCount: 0,
    }),
    listSubscriptionDigests: vi
      .fn<DesktopBridge["listSubscriptionDigests"]>()
      .mockResolvedValue([]),
    createSubscriptionDigest: vi
      .fn<DesktopBridge["createSubscriptionDigest"]>()
      .mockRejectedValue(
        new DesktopBridgeError("未实现", "validation_error"),
      ),
    updateSubscriptionDigest: vi
      .fn<DesktopBridge["updateSubscriptionDigest"]>()
      .mockRejectedValue(
        new DesktopBridgeError("未实现", "validation_error"),
      ),
    deleteSubscriptionDigest: vi
      .fn<DesktopBridge["deleteSubscriptionDigest"]>()
      .mockResolvedValue({ id: "digest-1", deletedDigestItems: 0 }),
    runSubscriptionDigestNow: vi
      .fn<DesktopBridge["runSubscriptionDigestNow"]>()
      .mockRejectedValue(
        new DesktopBridgeError("未实现", "validation_error"),
      ),
    listSubscriptionDigestRuns: vi
      .fn<DesktopBridge["listSubscriptionDigestRuns"]>()
      .mockResolvedValue([]),
    getUpdateSettings: vi
      .fn<DesktopBridge["getUpdateSettings"]>()
      .mockResolvedValue({ ...DEFAULT_UPDATE_SETTINGS }),
    updateUpdateSettings: vi
      .fn<DesktopBridge["updateUpdateSettings"]>()
      .mockImplementation(async (input) => ({
        ...DEFAULT_UPDATE_SETTINGS,
        channel: input.channel ?? DEFAULT_UPDATE_SETTINGS.channel,
        autoCheck: input.autoCheck ?? DEFAULT_UPDATE_SETTINGS.autoCheck,
        skippedVersion:
          input.skippedVersion !== undefined
            ? input.skippedVersion
            : DEFAULT_UPDATE_SETTINGS.skippedVersion,
        mirrorPrefix:
          input.mirrorPrefix !== undefined
            ? input.mirrorPrefix
            : DEFAULT_UPDATE_SETTINGS.mirrorPrefix,
      })),
    getUpdateStatus: vi
      .fn<DesktopBridge["getUpdateStatus"]>()
      .mockResolvedValue({
        currentVersion: "0.1.5",
        installKind: "dev",
        channel: "stable",
        state: "idle",
        downloadedBytes: 0,
        totalBytes: 0,
        release: null,
        lastCheckedAt: null,
        errorMessage: null,
      }),
    checkForUpdates: vi
      .fn<DesktopBridge["checkForUpdates"]>()
      .mockResolvedValue({
        currentVersion: "0.1.5",
        installKind: "dev",
        channel: "stable",
        state: "up_to_date",
        downloadedBytes: 0,
        totalBytes: 0,
        release: null,
        lastCheckedAt: "2026-12-14T08:00:00Z",
        errorMessage: null,
      }),
    downloadUpdate: vi
      .fn<DesktopBridge["downloadUpdate"]>()
      .mockResolvedValue({
        currentVersion: "0.1.5",
        installKind: "dev",
        channel: "stable",
        state: "downloading",
        downloadedBytes: 0,
        totalBytes: 0,
        release: null,
        lastCheckedAt: "2026-12-14T08:00:00Z",
        errorMessage: null,
      }),
    cancelUpdateDownload: vi
      .fn<DesktopBridge["cancelUpdateDownload"]>()
      .mockResolvedValue({
        currentVersion: "0.1.5",
        installKind: "dev",
        channel: "stable",
        state: "available",
        downloadedBytes: 0,
        totalBytes: 0,
        release: null,
        lastCheckedAt: "2026-12-14T08:00:00Z",
        errorMessage: null,
      }),
    installUpdateAndRestart: vi
      .fn<DesktopBridge["installUpdateAndRestart"]>()
      .mockResolvedValue(undefined),
    openUpdateReleasePage: vi
      .fn<DesktopBridge["openUpdateReleasePage"]>()
      .mockResolvedValue(undefined),
  };
  return { ...defaults, ...overrides };
}
