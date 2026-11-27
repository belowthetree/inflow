import { vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { StorageSettings } from "../bridge/types";
import {
  DEFAULT_MODEL_SETTINGS,
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
} from "../bridge/types";

export const TEST_STORAGE_SETTINGS: StorageSettings = {
  dataDir: "C:\\InfoWorldData",
  defaultDataDir: "C:\\Users\\test\\.infoworld",
  configuredDataDir: "C:\\InfoWorldData",
  source: "settings",
  canUpdate: true,
  restartRequired: false,
};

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
      .mockImplementation(async (providers, activeProvider) => ({
        activeProvider,
        available: false,
        providers: providers.map((provider) => ({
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
    getItem: vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(null),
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
    getParsingSettings: vi
      .fn<DesktopBridge["getParsingSettings"]>()
      .mockResolvedValue({ ...DEFAULT_PARSING_SETTINGS }),
    updateParsingSettings: vi
      .fn<DesktopBridge["updateParsingSettings"]>()
      .mockImplementation(async (patch) => ({
        ...DEFAULT_PARSING_SETTINGS,
        ...patch,
      })),
    parsingStatus: vi
      .fn<DesktopBridge["parsingStatus"]>()
      .mockResolvedValue(DEFAULT_PARSING_STATUS),
    pickFiles: vi.fn<DesktopBridge["pickFiles"]>().mockResolvedValue([]),
    openMainWindow: vi.fn<DesktopBridge["openMainWindow"]>(),
  };
  return { ...defaults, ...overrides };
}
