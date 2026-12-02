import { vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MOCK_PIPELINE_STAGE_DEFINITIONS } from "../bridge/MockDesktopBridge";
import type { PipelineSettingsView } from "../bridge/types";
import type { StorageSettings } from "../bridge/types";
import {
  DEFAULT_MODEL_SETTINGS,
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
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

/**
 * 测试用流水线设置视图：三个内置工序与 Mock/核心同名同序。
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
    captureFile: vi.fn<DesktopBridge["captureFile"]>(),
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
    getItem: vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(null),
    deleteItem: vi
      .fn<DesktopBridge["deleteItem"]>()
      .mockImplementation(async (itemId) => ({ itemId })),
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
    pickFiles: vi.fn<DesktopBridge["pickFiles"]>().mockResolvedValue([]),
    openMainWindow: vi.fn<DesktopBridge["openMainWindow"]>(),
  };
  return { ...defaults, ...overrides };
}
