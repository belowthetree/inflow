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
  CategorySummary,
  DeleteItemResult,
  DesktopBridgeInfo,
  EmbeddingDownloadCancelResult,
  EmbeddingDownloadProgress,
  EmbeddingModelsStatus,
  EmbeddingPage,
  EmbeddingRebuildProgress,
  EmbeddingSettingsInput,
  EmbeddingVectorStatus,
  JobCounts,
  JobDetails,
  JobStatus,
  LibraryItem,
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderKeyInput,
  ModelProvidersPatch,
  ModelSettings,
  NarrativeSummary,
  ParsingSettings,
  ParsingStatus,
  PipelineModelInput,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
  SearchItemsResult,
  StorageSettings,
  WhisperDownloadCancelResult,
  WhisperDownloadProgress,
  WhisperModelStatus,
} from "./types";

/**
 * 桌面端唯一允许的数据入口。
 *
 * 约定：
 * - 入参/返回类型全部来自 ts-rs 生成物（`../bridge/generated`），与对应
 *   Tauri command 的 wire 形状一致；只有列表/历史的分页参数以方法参数表达；
 * - 所有方法异步，失败时抛出 DesktopBridgeError；
 * - 不在桥接层做缓存或持久化（持久化属于本地核心服务）；
 * - 界面层不得假设 Mock 数据会被保存。
 */
export interface DesktopBridge {
  readonly info: DesktopBridgeInfo;
  /** 在当前信息库上运行只读 Agent；会话历史持久化由核心审计负责。 */
  agentAsk(input: AgentAskInput): Promise<AgentAskResult>;
  /** 启动一次流式运行，立即返回 runId。 */
  agentStart(input: AgentStartInput): Promise<AgentRunStarted>;
  /** 读取 runId 在 cursor 之后的新增事件；不等待模型。 */
  agentEvents(runId: string, cursor: number): Promise<AgentRunPage>;
  /** 请求停止一次运行；已结束返回 cancelled=false。 */
  agentCancel(runId: string): Promise<AgentCancelResult>;
  /** 读取最近的历史会话（按更新时间倒序）。 */
  listAgentSessions(options?: {
    limit?: number;
    offset?: number;
  }): Promise<AgentSessionList>;
  /** 读取一个历史会话的完整消息；未知会话抛错。 */
  getAgentSession(sessionId: string): Promise<AgentSessionDetail>;
  getModelSettings(): Promise<ModelSettings>;
  /** 保存提供商列表与活动提供商；密钥不经过这个方法。 */
  saveModelProviders(settings: ModelProvidersPatch): Promise<ModelSettings>;
  /** apiKey 仅写入；读取返回值永远不会包含秘密。 */
  updateModelProviderKey(settings: ModelProviderKeyInput): Promise<ModelSettings>;
  /**
   * 向提供商查询模型列表；请求使用未保存的草稿配置，
   * 不会持久化任何设置或凭据。
   */
  listModels(input: ModelListInput): Promise<ModelList>;
  /**
   * 用当前草稿配置发送一次极小的聊天请求，验证密钥、套餐与模型是否可用。
   * 成功返回模型回复；失败抛出包含提供商真实错误信息的异常。
   */
  testModel(input: ModelProbeInput): Promise<ModelProbe>;
  getStorageSettings(): Promise<StorageSettings>;
  updateStorageSettings(dataDir: string): Promise<StorageSettings>;
  captureText(input: CaptureTextInput): Promise<CaptureTextResult>;
  /**
   * 收入用户通过原生拖放/选择器显式选中的单个本机文件。
   * `path` 必须是绝对路径；桥接层不提供目录、通配符或远程路径能力。
   */
  captureFile(path: string): Promise<CaptureFileResult>;
  /**
   * 列表/搜索的分页参数；空查询按核心列表语义返回最新条目。
   *
   * `category` 是附加过滤：省略（或 `undefined`）保持旧的全局列表/搜索行为，
   * 显式传值则由核心在存储查询/检索阶段只返回该分类的条目。空白分类值由
   * 核心拒绝为 `validation_error`，桥接层不自行猜测或修正。
   */
  searchItems(input?: {
    query?: string;
    limit?: number;
    category?: string;
  }): Promise<SearchItemsResult>;
  /**
   * 每个仍有可见条目的分类及其真实计数（`count DESC, name ASC`）。
   * 只读取索引：不解析正文、不触发分类或模型。
   */
  listCategories(): Promise<CategorySummary[]>;
  /**
   * 一页叙事摘要（最近更新在前）；`limit` 缺省 50、`offset` 缺省 0，
   * 越界取值由核心返回 `validation_error` 而不是静默截断。
   */
  listNarratives(options?: {
    limit?: number;
    offset?: number;
  }): Promise<NarrativeSummary[]>;
  getItem(id: string): Promise<LibraryItem | null>;
  /**
   * 软删除一个条目：条目从列表/搜索/详情隐藏，派生关联与叙事成员由核心清理。
   * 未知或已删除条目抛 `item_not_found`，非法 id 抛 `validation_error`。
   */
  deleteItem(itemId: string): Promise<DeleteItemResult>;
  /** 任务中心：按状态列出后台解析任务，附带条目标题。 */
  listJobs(options?: {
    status?: JobStatus;
    limit?: number;
  }): Promise<BackgroundJob[]>;
  /** 任务中心：各状态精确计数，用于标题栏徽标。 */
  jobCounts(): Promise<JobCounts>;
  retryJob(jobId: string): Promise<BackgroundJob>;
  cancelJob(jobId: string): Promise<BackgroundJob>;
  /**
   * 一张任务卡片的详情：job 基本状态加可选流水线投影（阶段结果与日志）。
   * 非流水线任务的 `pipeline` 为 null；未知任务抛 `job_not_found`。
   */
  getJobDetails(jobId: string): Promise<JobDetails>;
  /**
   * 一个条目所属的全部叙事摘要（最近更新在前）；未知条目返回空数组。
   * 只读取索引，不重建叙事、不调用模型。
   */
  narrativesForItem(itemId: string): Promise<NarrativeSummary[]>;
  getParsingSettings(): Promise<ParsingSettings>;
  /** 完整的九字段草稿；核心负责校验并返回保存后的设置。 */
  updateParsingSettings(settings: ParsingSettings): Promise<ParsingSettings>;
  parsingStatus(): Promise<ParsingStatus>;
  /**
   * 流水线全局开关与三个内建工序设置；`definitions` 只描述控件类型、
   * 默认值与边界，界面据此渲染而不复制核心业务默认值。
   */
  getPipelineSettings(): Promise<PipelineSettingsView>;
  /**
   * 用完整草稿替换流水线设置并返回核心规范化后的视图。
   * 版本/工序/选项或取值非法时抛 `validation_error`，不部分保存。
   */
  updatePipelineSettings(settings: PipelineSettings): Promise<PipelineSettingsView>;
  /**
   * 流水线专用模型的可选项与已保存选择。选项来自已保存的提供商模型池；
   * `selected` 只在仍精确匹配一个选项时返回，否则为 null（跟随活动模型）。
   */
  getPipelineModel(): Promise<PipelineModelSettings>;
  /**
   * 保存或清除流水线专用模型；只影响分类与叙事，不改变 Agent/问答的活动
   * 模型。两个字段都为 null/空表示清除，半空或未知 provider/model 抛错。
   */
  updatePipelineModel(input: PipelineModelInput): Promise<PipelineModelSettings>;
  /**
   * whisper.cpp 模型与 ASR 可用性（只含文件名/大小/可用性，不含本机路径）。
   * 核心负责校验、下载、导入与写入 ASR 设置，界面不直接读写文件。
   */
  getWhisperModelStatus(): Promise<WhisperModelStatus>;
  /**
   * 下载固定目录中的一个模型并启用；固定 URL + SHA1、临时文件与原子改名
   * 都在核心完成。下载期间可调用 cancelWhisperModelDownload 取消。
   */
  downloadWhisperModel(profileId: string): Promise<WhisperModelStatus>;
  cancelWhisperModelDownload(): Promise<WhisperDownloadCancelResult>;
  /** 单次下载的进度轮询；没有进行中的下载时 active=false。 */
  whisperModelDownloadProgress(): Promise<WhisperDownloadProgress>;
  /** 把用户选择的本机 ggml 文件复制到受管模型目录并启用。 */
  importWhisperModel(path: string): Promise<WhisperModelStatus>;
  /** 校验并选中一个已存在的本机 ggml 文件（不复制）。 */
  setWhisperModelPath(path: string): Promise<WhisperModelStatus>;
  /**
   * 向量检索设置页：embedding 设置、内置 ONNX 模型目录与安装状态、
   * 当前向量代际状态一次读取。读取不触发下载或重建。
   */
  getEmbeddingPage(): Promise<EmbeddingPage>;
  /**
   * 保存 embedding 设置，不重建索引。选择内置模型时该模型必须已下载；
   * 成功后界面应提示用户重建向量。
   */
  saveEmbeddingSettings(input: EmbeddingSettingsInput): Promise<EmbeddingPage>;
  /**
   * 下载一个内置模型（阻塞到完成）；下载期间轮询
   * `embeddingModelDownloadProgress`，取消经 `cancelEmbeddingModelDownload`。
   */
  downloadEmbeddingModel(modelId: string): Promise<EmbeddingModelsStatus>;
  cancelEmbeddingModelDownload(): Promise<EmbeddingDownloadCancelResult>;
  /** 单次内置模型下载的进度；没有进行中的下载时 active=false。 */
  embeddingModelDownloadProgress(): Promise<EmbeddingDownloadProgress>;
  /** 删除一个未使用的内置模型目录。 */
  deleteEmbeddingModel(modelId: string): Promise<EmbeddingModelsStatus>;
  /** 重新校验已安装模型的 SHA-256；不匹配返回 false。 */
  verifyEmbeddingModel(modelId: string): Promise<boolean>;
  /** 当前向量代际的 typed 状态（与 rag_status.vector_index 同源）。 */
  getVectorStatus(): Promise<EmbeddingVectorStatus>;
  /** 全量重建向量代际（阻塞，可能很久）；失败原样抛核心错误。 */
  rebuildVectorIndex(): Promise<EmbeddingVectorStatus>;
  /** 重建期间轮询的 chunk 级进度；没有进行中的重建时 active=false。 */
  getVectorRebuildProgress(): Promise<EmbeddingRebuildProgress>;
  /**
   * 打开本机多选文件对话框，返回用户显式选择的绝对路径。
   * 取消选择返回空数组；浏览器 Mock 返回空数组。
   */
  pickFiles(): Promise<string[]>;
  /** 从悬浮球唤起主窗口；Mock 下由宿主注入回调。 */
  openMainWindow(): Promise<void>;
}

/**
 * 桥接层错误码，承载两类取值：
 *
 * - 桥接自身产生的传输码：`invalid_input | ipc_error | core_unavailable |
 *   not_found | unauthorized | core_error`；
 * - 嵌入式核心（`iw-core` / `iw-domain`）返回的稳定领域码：例如
 *   `validation_error`、`unsupported_operation`、`secret_not_supported`，
 *   以及后续核心新增的稳定码。
 *
 * 核心码必须原样透传，不得折回旧六类传输码：`unsupported_operation`
 * 说明“能力尚未移植”，`core_error` 只表示核心返回了未分类失败，界面
 * 需要据此给出不同文案。因此这里用 `string` 作为稳定领域码的载体，
 * 新增核心码无需改动前端类型；调用方按需收窄判断具体取值。
 */
export type DesktopBridgeErrorCode = string;

export class DesktopBridgeError extends Error {
  readonly code: DesktopBridgeErrorCode;

  constructor(message: string, code: DesktopBridgeErrorCode = "ipc_error") {
    super(message);
    this.name = "DesktopBridgeError";
    this.code = code;
  }
}

/** 把 unknown 异常转换为可直接展示的中文消息。 */
export function describeError(
  error: unknown,
  fallback = "操作失败，请稍后重试。",
): string {
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  if (typeof error === "string" && error.trim()) {
    return error;
  }
  return fallback;
}
