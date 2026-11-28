import { invoke } from "@tauri-apps/api/core";
import { DesktopBridgeError, describeError } from "./DesktopBridge";
import type { DesktopBridge } from "./DesktopBridge";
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

/**
 * Tauri IPC 桥接：直接连接进程内嵌入式 Rust 核心（`iw-core`）。
 *
 * 本轮只装配单一 `IwCore`，不再启动 Python sidecar，也不经命名管道：
 * Rust 侧（`src-tauri/src/bridge.rs`）把 `capture_text`/`search_items`/
 * `get_item` 交给同一个 `Arc<IwCore>`，返回值就是 generated 里的 DTO；
 * 未移植的 21 条数据命令统一返回 `unsupported_operation`。
 * 命令失败抛 `IwError`，桥接层原样保留其 `code`，界面据此区分
 * 校验失败、能力未移植与核心不可用，不会看到伪造的持久化成功。
 */
export class TauriDesktopBridge implements DesktopBridge {
  readonly info: DesktopBridgeInfo = {
    runtime: "tauri",
    bridgeName: "TauriDesktopBridge",
    storage: "local-core",
    persistence: true,
    description:
      "由进程内嵌入式 Rust 核心（iw-core）直接写入本机数据目录；本轮只实现文本收入、列表/搜索与条目详情。文件收入、任务、Agent、模型与存储/解析设置尚未移植，相关操作会明确返回 unsupported_operation，不会伪装保存成功。",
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
    // 结构化错误来自核心的 IwError：非空稳定领域码（validation_error、
    // unsupported_operation、secret_not_supported 及后续新增码）原样透传，
    // 绝不折回 core_error，否则界面无法区分“未移植”和“核心失败”。
    // 只有空 code 才回退 core_error；消息仍 trim 并给固定兜底。
    const code = error.code === "" ? "core_error" : error.code;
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
