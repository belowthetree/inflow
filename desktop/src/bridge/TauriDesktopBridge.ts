import { invoke } from "@tauri-apps/api/core";
import { DesktopBridgeError, describeError } from "./DesktopBridge";
import type { DesktopBridge, DesktopBridgeErrorCode } from "./DesktopBridge";
import type {
  AgentAskInput,
  AgentAskResult,
  AgentCancelResult,
  AgentRunPage,
  AgentRunStarted,
  AgentSessionDetail,
  AgentSessionList,
  AgentStartInput,
  BackgroundJob,
  CaptureFileResult,
  CaptureTextInput,
  CaptureTextResult,
  CoreCommandErrorPayload,
  DesktopBridgeInfo,
  JobCounts,
  JobStatus,
  LibraryItem,
  ModelListInput,
  ModelListResult,
  ModelProbeInput,
  ModelProbeResult,
  ModelProviderInput,
  ModelProviderKeyPatch,
  ModelSettings,
  ParsingSettings,
  ParsingStatus,
  SearchItemsInput,
  SearchItemsResult,
  StorageSettings,
} from "./types";

const CORE_ERROR_CODES: Record<string, DesktopBridgeErrorCode> = {
  invalid_input: "invalid_input",
  ipc_error: "ipc_error",
  core_unavailable: "core_unavailable",
  not_found: "not_found",
  unauthorized: "unauthorized",
  core_error: "core_error",
};

/**
 * Tauri IPC 桥接：真实连接本机 InfoWorld 核心。
 *
 * Rust 侧（src-tauri/src/bridge.rs + core/**）负责读取连接文件、校验令牌、
 * 通过 Windows 命名管道发送 JSON-RPC，并把核心蛇形字段映射为这里的
 * 驼峰 DTO。连接失败、令牌失效或核心返回错误时一律抛错，界面不会看到
 * 伪造的持久化成功。
 */
export class TauriDesktopBridge implements DesktopBridge {
  readonly info: DesktopBridgeInfo = {
    runtime: "tauri",
    bridgeName: "TauriDesktopBridge",
    storage: "local-core",
    persistence: true,
    description:
      "通过 Windows 命名管道连接本机 InfoWorld 核心；数据由核心持久化。无法连接核心时操作会明确报错，不会伪装保存成功。",
  };

  async agentAsk(input: AgentAskInput): Promise<AgentAskResult> {
    return this.call<AgentAskResult>("agent_ask", { input });
  }

  async agentStart(input: AgentStartInput): Promise<AgentRunStarted> {
    return this.call<AgentRunStarted>("agent_start", { input });
  }

  async agentEvents(runId: string, cursor: number): Promise<AgentRunPage> {
    return this.call<AgentRunPage>("agent_events", { runId, cursor });
  }

  async agentCancel(runId: string): Promise<AgentCancelResult> {
    return this.call<AgentCancelResult>("agent_cancel", { runId });
  }

  async listAgentSessions(
    options: { limit?: number; offset?: number } = {},
  ): Promise<AgentSessionList> {
    return this.call<AgentSessionList>("list_agent_sessions", {
      limit: options.limit ?? 30,
      offset: options.offset ?? 0,
    });
  }

  async getAgentSession(sessionId: string): Promise<AgentSessionDetail> {
    return this.call<AgentSessionDetail>("get_agent_session", { sessionId });
  }

  async getModelSettings(): Promise<ModelSettings> {
    return this.call<ModelSettings>("get_model_settings");
  }

  async saveModelProviders(
    providers: ModelProviderInput[],
    activeProvider: string,
  ): Promise<ModelSettings> {
    return this.call<ModelSettings>("save_model_providers", {
      settings: { providers, activeProvider },
    });
  }

  async updateModelProviderKey(
    providerId: string,
    patch: ModelProviderKeyPatch,
  ): Promise<ModelSettings> {
    // 不在桥接层读取、拼接或记录 apiKey；仅按只写契约转发补丁。
    return this.call<ModelSettings>("update_model_provider_key", {
      settings: { providerId, ...patch },
    });
  }

  async listModels(input: ModelListInput): Promise<ModelListResult> {
    // 草稿 API Key 只进入 Rust 命令参数，不进入任何读取状态或日志。
    return this.call<ModelListResult>("list_models", { input });
  }

  async testModel(input: ModelProbeInput): Promise<ModelProbeResult> {
    return this.call<ModelProbeResult>("test_model", { input });
  }

  async getStorageSettings(): Promise<StorageSettings> {
    return this.call<StorageSettings>("get_storage_settings");
  }

  async updateStorageSettings(dataDir: string): Promise<StorageSettings> {
    return this.call<StorageSettings>("update_storage_settings", { dataDir });
  }

  async captureText(input: CaptureTextInput): Promise<CaptureTextResult> {
    return this.call<CaptureTextResult>("capture_text", { input });
  }

  async captureFile(path: string): Promise<CaptureFileResult> {
    return this.call<CaptureFileResult>("capture_file", { path });
  }

  async searchItems(input: SearchItemsInput = {}): Promise<SearchItemsResult> {
    return this.call<SearchItemsResult>("search_items", {
      query: input.query ?? "",
      limit: input.limit ?? null,
    });
  }

  async getItem(id: string): Promise<LibraryItem | null> {
    return this.call<LibraryItem | null>("get_item", { id });
  }

  async listJobs(options: { status?: JobStatus; limit?: number } = {}) {
    return this.call<BackgroundJob[]>("list_jobs", {
      status: options.status ?? null,
      limit: options.limit ?? null,
    });
  }

  async jobCounts(): Promise<JobCounts> {
    return this.call<JobCounts>("job_counts");
  }

  async retryJob(jobId: string): Promise<BackgroundJob> {
    return this.call<BackgroundJob>("retry_job", { jobId });
  }

  async cancelJob(jobId: string): Promise<BackgroundJob> {
    return this.call<BackgroundJob>("cancel_job", { jobId });
  }

  async getParsingSettings(): Promise<ParsingSettings> {
    return this.call<ParsingSettings>("get_parsing_settings");
  }

  async updateParsingSettings(
    settings: Partial<ParsingSettings>,
  ): Promise<ParsingSettings> {
    const current = await this.getParsingSettings();
    return this.call<ParsingSettings>("update_parsing_settings", {
      settings: { ...current, ...settings },
    });
  }

  async parsingStatus(): Promise<ParsingStatus> {
    return this.call<ParsingStatus>("parsing_status");
  }

  async pickFiles(): Promise<string[]> {
    return this.call<string[]>("pick_files");
  }

  async openMainWindow(): Promise<void> {
    await this.call<void>("open_main_window");
  }

  private async call<T>(
    command: string,
    args: Record<string, unknown> = {},
  ): Promise<T> {
    try {
      return await invoke<T>(command, args);
    } catch (error) {
      throw mapInvokeError(error, command);
    }
  }
}

function isCoreCommandErrorPayload(
  value: unknown,
): value is CoreCommandErrorPayload {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.code === "string" && typeof candidate.message === "string"
  );
}

function mapInvokeError(
  error: unknown,
  command: string,
): DesktopBridgeError {
  if (isCoreCommandErrorPayload(error)) {
    const code = CORE_ERROR_CODES[error.code] ?? "core_error";
    return new DesktopBridgeError(
      error.message.trim() || `桌面核心请求失败：${command}`,
      code,
    );
  }

  return new DesktopBridgeError(
    describeError(error, `桌面核心请求失败：${command}`),
    "core_unavailable",
  );
}
