import { invoke } from "@tauri-apps/api/core";
import { t } from "../i18n";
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
  CoreCommandErrorPayload,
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
  EmbeddingModelsStatus,
  EmbeddingPage,
  EmbeddingRebuildProgress,
  EmbeddingSettingsInput,
  EmbeddingVectorStatus,
  EntitySearchInput,
  EntitySearchResult,
  ExportOpmlResult,
  FolderEntryPageDto,
  FolderSnapshotView,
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
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderKeyInput,
  ModelProvidersPatch,
  ModelSettings,
  NarrativeSummary,
  OpenItemLocationInput,
  OpenItemUrlInput,
  ParsingSettings,
  ParsingStatus,
  PipelineModelInput,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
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
  SearchHistoryPage,
  SearchItemsResult,
  SelectionCaptureSettings,
  SelectionCaptureSettingsInput,
  SetItemWatchModeInput,
  StorageSettings,
  SubscriptionDigestDto,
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

/**
 * Tauri IPC 桥接：直接连接进程内嵌入式 Rust 核心（`inflow-core`）。
 *
 * 全部 68 个数据命令（收入、列表/搜索/分类计数/叙事分页与详情、关联条目、
 * 混合检索与实体语义检索、搜索历史抽屉、条目纠错、任务中心与任务详情、Agent 问答/流式/历史、
 * 记忆设置/一次性确认/条目浏览与反馈、模型设置与密钥、存储/解析/流水线设置、
 * whisper 模型下载/取消/导入）都在
 * `spawn_blocking` 上调用同一个 `Arc<IwCore>`；Rust 侧返回 generated 里的
 * ts-rs DTO，前端不再经过手写 snake→camel 映射。默认后台 Worker 在桌面启动
 * 时拉起、退出时先停止 Agent 运行再停止 Worker；不启动 Python sidecar，也不
 * 读取命名管道。命令失败时 Tauri 原样返回核心的 `IwError`，桥接层保留
 * `code`，界面据此区分校验失败、核心不可用与真实执行失败，不会看到伪造的
 * 持久化成功。
 */
export class TauriDesktopBridge implements DesktopBridge {
  readonly info: DesktopBridgeInfo = {
    runtime: "tauri",
    bridgeName: "TauriDesktopBridge",
    storage: "local-core",
    persistence: true,
    get description() {
      return t("mock.tauriBridgeDesc");
    },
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

  async listSearchHistory(
    options: { query?: string; limit?: number; offset?: number } = {},
  ): Promise<SearchHistoryPage> {
    return this.call<SearchHistoryPage>("list_search_history", {
      query: options.query ?? null,
      limit: options.limit ?? null,
      offset: options.offset ?? null,
    });
  }

  async recordSearchHistory(
    input: RecordSearchHistoryInput,
  ): Promise<SearchHistoryEntry> {
    return this.call<SearchHistoryEntry>("record_search_history", { input });
  }

  async pinSearchHistory(
    input: PinSearchHistoryInput,
  ): Promise<SearchHistoryEntry> {
    return this.call<SearchHistoryEntry>("pin_search_history", { input });
  }

  async deleteSearchHistory(id: string): Promise<DeleteSearchHistoryResult> {
    return this.call<DeleteSearchHistoryResult>("delete_search_history", { id });
  }

  async clearSearchHistory(
    input?: ClearSearchHistoryInput,
  ): Promise<ClearSearchHistoryResult> {
    return this.call<ClearSearchHistoryResult>("clear_search_history", {
      input: input ?? null,
    });
  }

  async getMemorySettings(): Promise<MemorySettingsView> {
    // 只读投影：保留期/哈希等内部策略留在核心，桥接不补默认值。
    return this.call<MemorySettingsView>("get_memory_settings");
  }

  async updateMemorySettings(
    input: MemorySettingsInput,
  ): Promise<MemorySettingsView> {
    // 部分补丁原样转发：空补丁 / 非法取值的 validation_error 由核心给出。
    return this.call<MemorySettingsView>("update_memory_settings", { input });
  }

  async memoryRequestConfirmation(
    input: MemoryConfirmationInput,
  ): Promise<MemoryConfirmationResult> {
    // 一次性令牌只出现在这个返回值里：桥接不缓存、不记录、不持久化。
    return this.call<MemoryConfirmationResult>(
      "memory_request_confirmation",
      { input },
    );
  }

  async memoryClearBehaviorHistory(
    input: MemoryClearBehaviorHistoryInput,
  ): Promise<MemoryClearBehaviorHistoryResult> {
    // 令牌只进入 Rust 命令参数；消费、计数与审计都在核心的单事务里完成。
    return this.call<MemoryClearBehaviorHistoryResult>(
      "memory_clear_behavior_history",
      { input },
    );
  }

  async memoryFind(
    options: { limit?: number; cursor?: string } = {},
  ): Promise<MemoryEntryPage> {
    // 缺省用 null 让核心套用它自己的 20 / 1–100 校验；游标原样透传。
    return this.call<MemoryEntryPage>("memory_find", {
      limit: options.limit ?? null,
      cursor: options.cursor ?? null,
    });
  }

  async memoryRead(
    reference: string,
    offset?: number,
  ): Promise<MemoryEntryDetail> {
    // 引用原样转发：版本绑定、内容分页与 current 都由核心决定。缺省 offset
    // 时不传该字段，核心按 0 处理并沿用同一套分页。
    const args: Record<string, unknown> = { reference };
    if (offset !== undefined) {
      args.offset = offset;
    }
    return this.call<MemoryEntryDetail>("memory_read", args);
  }

  async memoryFeedback(
    input: MemoryFeedbackInput,
  ): Promise<MemoryEntrySummary> {
    // 版本守卫在核心：memory_revision_conflict / memory_not_found 原样透传。
    return this.call<MemoryEntrySummary>("memory_feedback", { input });
  }

  async getModelSettings(): Promise<ModelSettings> {
    return this.call<ModelSettings>("get_model_settings");
  }

  async saveModelProviders(
    settings: ModelProvidersPatch,
  ): Promise<ModelSettings> {
    return this.call<ModelSettings>("save_model_providers", { settings });
  }

  async updateModelProviderKey(
    settings: ModelProviderKeyInput,
  ): Promise<ModelSettings> {
    // 不在桥接层读取、拼接或记录 apiKey；只写补丁原样转发给核心。
    return this.call<ModelSettings>("update_model_provider_key", { settings });
  }

  async listModels(input: ModelListInput): Promise<ModelList> {
    // 草稿 API Key 只进入 Rust 命令参数，不进入任何读取状态或日志。
    return this.call<ModelList>("list_models", { input });
  }

  async testModel(input: ModelProbeInput): Promise<ModelProbe> {
    return this.call<ModelProbe>("test_model", { input });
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

  async captureUrl(input: CaptureUrlInput): Promise<CaptureUrlResult> {
    return this.call<CaptureUrlResult>("capture_url", { input });
  }

  async captureFile(path: string): Promise<CaptureFileResult> {
    return this.call<CaptureFileResult>("capture_file", { path });
  }

  async captureSecret(
    input: CaptureSecretInput,
  ): Promise<CaptureSecretResult> {
    // 描述与密钥原样转发：封存、缺省 private + local_only 与校验都在核心，
    // 返回值只有描述条目，明文不经过这条路径。
    return this.call<CaptureSecretResult>("capture_secret", { input });
  }

  async updateSecret(input: UpdateSecretInput): Promise<LibraryItem> {
    // 只透传给出的字段与 expectedRevision：revision_conflict / item_not_found
    // / validation_error(field=patch) 都由核心在写入路径上给出并原样保留。
    return this.call<LibraryItem>("update_secret", { input });
  }

  async revealSecret(itemId: string): Promise<RevealSecretResult> {
    // 唯一返回明文的命令：桥接层不缓存、不记录，失败时把 secret_store_error
    // 与 details.reason 原样抛给界面，不在这里改写原因。
    return this.call<RevealSecretResult>("reveal_secret", { itemId });
  }

  async searchItems(
    input: {
      query?: string;
      limit?: number;
      category?: string;
      tags?: string[];
    } = {},
  ): Promise<SearchItemsResult> {
    // 省略 category/tags 时保持旧的 { query, limit } 参数形状；只有显式给出
    // 的过滤条件才多传一个字段，空白取值与非法标签由核心给出并原样透传。
    const args: Record<string, unknown> = {
      query: input.query ?? "",
      limit: input.limit ?? null,
    };
    if (input.category !== undefined) {
      args.category = input.category;
    }
    if (input.tags !== undefined) {
      args.tags = input.tags;
    }
    return this.call<SearchItemsResult>("search_items", args);
  }

  async listCategories(): Promise<CategorySummary[]> {
    // 计数与排序都由核心在同一次快照里给出，桥接层不再聚合或重排。
    return this.call<CategorySummary[]>("list_categories");
  }

  async listNarratives(
    options: { limit?: number; offset?: number } = {},
  ): Promise<NarrativeSummary[]> {
    // 缺省用 null 让核心套用它自己的默认值（50/0）与 1–200 校验。
    return this.call<NarrativeSummary[]>("list_narratives", {
      limit: options.limit ?? null,
      offset: options.offset ?? null,
    });
  }

  async getItem(id: string): Promise<LibraryItem | null> {
    return this.call<LibraryItem | null>("get_item", { id });
  }

  async searchHybrid(input: HybridSearchInput): Promise<HybridSearchResult> {
    // 请求原样转发：limit 缺省/1–100、mode 与时间戳校验、降级报告都归核心。
    return this.call<HybridSearchResult>("search_hybrid", { input });
  }

  async semanticEntitySearch(
    input: EntitySearchInput,
  ): Promise<EntitySearchResult> {
    // kind/limit 校验与 embedding_unavailable 都由核心给出并原样透传。
    return this.call<EntitySearchResult>("semantic_entity_search", { input });
  }

  async deleteItem(itemId: string): Promise<DeleteItemResult> {
    // 只透传条目 id：未知/已删除条目的 item_not_found 与非法 id 的
    // validation_error 都由核心给出并原样保留，桥接层不伪造删除成功。
    return this.call<DeleteItemResult>("delete_item", { itemId });
  }

  async reanalyzeItem(itemId: string): Promise<ReanalyzeItemResult> {
    // 只透传条目 id：按类型入队解析/目录重扫/流水线及活跃任务复用都在核心。
    return this.call<ReanalyzeItemResult>("reanalyze_item", { itemId });
  }

  async updateItem(input: UpdateItemInput): Promise<LibraryItem> {
    // 只透传白名单补丁与 expectedRevision：revision_conflict / item_not_found
    // 由核心在写入路径上给出，桥接层不读旧值也不伪造写后状态。
    return this.call<LibraryItem>("update_item", { input });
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

  async deleteJob(jobId: string): Promise<DeleteJobResult> {
    return this.call<DeleteJobResult>("delete_job", { jobId });
  }

  async clearJobs(): Promise<ClearJobsResult> {
    return this.call<ClearJobsResult>("clear_jobs");
  }

  async getJobDetails(jobId: string): Promise<JobDetails> {
    // 只透传任务 id：`job_not_found` / `validation_error` 由核心给出并原样保留。
    return this.call<JobDetails>("get_job_details", { jobId });
  }

  async narrativesForItem(itemId: string): Promise<NarrativeSummary[]> {
    // 只透传条目 id：malformed id 的 validation_error 与未知条目的空列表都由核心决定。
    return this.call<NarrativeSummary[]>("narratives_for_item", { itemId });
  }

  async relationsForItem(itemId: string): Promise<ItemRelationSummary[]> {
    // 只透传条目 id：排序、对端标题与 evidence 投影都在核心的一次快照里完成。
    return this.call<ItemRelationSummary[]>("relations_for_item", { itemId });
  }

  async getParsingSettings(): Promise<ParsingSettings> {
    return this.call<ParsingSettings>("get_parsing_settings");
  }

  async updateParsingSettings(
    settings: ParsingSettings,
  ): Promise<ParsingSettings> {
    // 完整九字段草稿与 Tauri command 一致；合并/校验都归核心，桥接不读取旧值。
    return this.call<ParsingSettings>("update_parsing_settings", { settings });
  }

  async parsingStatus(): Promise<ParsingStatus> {
    return this.call<ParsingStatus>("parsing_status");
  }

  async getPipelineSettings(): Promise<PipelineSettingsView> {
    // definitions（控件类型/默认值/边界）也由核心返回，桥接不补工序清单。
    return this.call<PipelineSettingsView>("get_pipeline_settings");
  }

  async updatePipelineSettings(
    settings: PipelineSettings,
  ): Promise<PipelineSettingsView> {
    // 完整草稿原样转发；校验与规范化归核心，失败时保留 validation_error。
    return this.call<PipelineSettingsView>("update_pipeline_settings", {
      settings,
    });
  }

  async getPipelineModel(): Promise<PipelineModelSettings> {
    // 选项与已保存选择都由核心读取并过滤，桥接不补默认值或模型目录。
    return this.call<PipelineModelSettings>("get_pipeline_model");
  }

  async updatePipelineModel(
    input: PipelineModelInput,
  ): Promise<PipelineModelSettings> {
    // 半空/未知选择的 validation_error 原样透传，不在这里猜测可用模型。
    return this.call<PipelineModelSettings>("update_pipeline_model", { input });
  }

  async getWhisperModelStatus(): Promise<WhisperModelStatus> {
    return this.call<WhisperModelStatus>("get_whisper_model_status");
  }

  async downloadWhisperModel(profileId: string): Promise<WhisperModelStatus> {
    // 只传固定档案 id；URL、临时文件与 SHA1 校验都在核心。
    return this.call<WhisperModelStatus>("download_whisper_model", {
      profileId,
    });
  }

  async cancelWhisperModelDownload(): Promise<WhisperDownloadCancelResult> {
    return this.call<WhisperDownloadCancelResult>(
      "cancel_whisper_model_download",
    );
  }

  async whisperModelDownloadProgress(): Promise<WhisperDownloadProgress> {
    return this.call<WhisperDownloadProgress>(
      "whisper_model_download_progress",
    );
  }

  async importWhisperModel(path: string): Promise<WhisperModelStatus> {
    return this.call<WhisperModelStatus>("import_whisper_model", { path });
  }

  async setWhisperModelPath(path: string): Promise<WhisperModelStatus> {
    return this.call<WhisperModelStatus>("set_whisper_model_path", { path });
  }

  async getEmbeddingPage(): Promise<EmbeddingPage> {
    return this.call<EmbeddingPage>("get_embedding_page");
  }

  async saveEmbeddingSettings(
    input: EmbeddingSettingsInput,
  ): Promise<EmbeddingPage> {
    return this.call<EmbeddingPage>("save_embedding_settings", { input });
  }

  async downloadEmbeddingModel(
    modelId: string,
  ): Promise<EmbeddingModelsStatus> {
    return this.call<EmbeddingModelsStatus>("download_embedding_model", {
      modelId,
    });
  }

  async cancelEmbeddingModelDownload(): Promise<EmbeddingDownloadCancelResult> {
    return this.call<EmbeddingDownloadCancelResult>(
      "cancel_embedding_model_download",
    );
  }

  async embeddingModelDownloadProgress(): Promise<EmbeddingDownloadProgress> {
    return this.call<EmbeddingDownloadProgress>(
      "embedding_model_download_progress",
    );
  }

  async deleteEmbeddingModel(
    modelId: string,
  ): Promise<EmbeddingModelsStatus> {
    return this.call<EmbeddingModelsStatus>("delete_embedding_model", {
      modelId,
    });
  }

  async verifyEmbeddingModel(modelId: string): Promise<boolean> {
    return this.call<boolean>("verify_embedding_model", { modelId });
  }

  async getVectorStatus(): Promise<EmbeddingVectorStatus> {
    return this.call<EmbeddingVectorStatus>("get_vector_status");
  }

  async rebuildVectorIndex(): Promise<EmbeddingVectorStatus> {
    // 阻塞命令：大库重建可能很久；界面负责在等待期间禁用按钮。
    return this.call<EmbeddingVectorStatus>("rebuild_vector_index");
  }

  async getVectorRebuildProgress(): Promise<EmbeddingRebuildProgress> {
    return this.call<EmbeddingRebuildProgress>(
      "get_vector_rebuild_progress",
    );
  }

  async pickFiles(): Promise<string[]> {
    return this.call<string[]>("pick_files");
  }

  async pickFolder(): Promise<string | null> {
    return this.call<string | null>("pick_folder");
  }

  async capturePath(path: string): Promise<CapturePathResult> {
    return this.call<CapturePathResult>("capture_path", { path });
  }

  async captureFolder(path: string): Promise<CaptureFolderResult> {
    return this.call<CaptureFolderResult>("capture_folder", { path });
  }

  async getFolderSnapshot(itemId: string): Promise<FolderSnapshotView> {
    return this.call<FolderSnapshotView>("get_folder_snapshot", { itemId });
  }

  async listFolderEntries(
    input: ListFolderEntriesInput,
  ): Promise<FolderEntryPageDto> {
    return this.call<FolderEntryPageDto>("list_folder_entries", { input });
  }

  async rescanFolder(itemId: string): Promise<RescanFolderResult> {
    return this.call<RescanFolderResult>("rescan_folder", { itemId });
  }

  async relocateFolder(
    input: RelocateFolderInput,
  ): Promise<RescanFolderResult> {
    return this.call<RescanFolderResult>("relocate_folder", { input });
  }

  async promoteFolderFile(
    input: PromoteFolderFileInput,
  ): Promise<PromoteFolderFileResult> {
    return this.call<PromoteFolderFileResult>("promote_folder_file", {
      input,
    });
  }

  async openItemLocation(input: OpenItemLocationInput): Promise<void> {
    await this.call<void>("open_item_location", { input });
  }

  async openItemWithDefaultApp(input: OpenItemLocationInput): Promise<void> {
    await this.call<void>("open_item_with_default_app", { input });
  }

  async revealItemInFileManager(input: OpenItemLocationInput): Promise<void> {
    await this.call<void>("reveal_item_in_file_manager", { input });
  }

  async openItemUrl(input: OpenItemUrlInput): Promise<void> {
    await this.call<void>("open_item_url", { input });
  }

  async openMainWindow(): Promise<void> {
    await this.call<void>("open_main_window");
  }

  async dismissCaptureOverlay(): Promise<void> {
    await this.call<void>("dismiss_capture_overlay");
  }

  async setCaptureOverlayHover(hovered: boolean, seq?: number): Promise<void> {
    await this.call<void>("set_capture_overlay_hover", {
      hovered,
      ...(seq !== undefined ? { seq } : {}),
    });
  }

  async openCapturedItemInMain(itemId?: string | null): Promise<void> {
    await this.call<void>("open_captured_item_in_main", {
      itemId: itemId ?? null,
    });
  }

  async hideQuickSearch(): Promise<void> {
    await this.call<void>("hide_quick_search");
  }

  async resizeQuickSearch(height: number): Promise<void> {
    await this.call<void>("resize_quick_search", { height });
  }

  async handoffQuickSearchToMain(input: QuickSearchHandoff): Promise<void> {
    await this.call<void>("handoff_quick_search_to_main", { input });
  }

  async getQuickSearchSettings(): Promise<QuickSearchSettings> {
    return this.call<QuickSearchSettings>("get_quick_search_settings");
  }

  async updateQuickSearchSettings(
    input: QuickSearchSettingsInput,
  ): Promise<QuickSearchSettings> {
    return this.call<QuickSearchSettings>("update_quick_search_settings", {
      input,
    });
  }

  async getAutostartSettings(): Promise<AutostartSettings> {
    return this.call<AutostartSettings>("get_autostart_settings");
  }

  async updateAutostartSettings(
    input: AutostartSettingsInput,
  ): Promise<AutostartSettings> {
    return this.call<AutostartSettings>("update_autostart_settings", {
      input,
    });
  }

  async getLocaleSettings(): Promise<LocaleSettingsView> {
    return this.call<LocaleSettingsView>("get_locale_settings");
  }

  async updateLocaleSettings(
    input: LocaleSettingsInput,
  ): Promise<LocaleSettingsView> {
    return this.call<LocaleSettingsView>("update_locale_settings", {
      input,
    });
  }

  async getContextMenuSettings(): Promise<ContextMenuSettings> {
    return this.call<ContextMenuSettings>("get_context_menu_settings");
  }

  async updateContextMenuSettings(
    input: ContextMenuSettingsInput,
  ): Promise<ContextMenuSettings> {
    return this.call<ContextMenuSettings>("update_context_menu_settings", {
      input,
    });
  }

  async getBrowserBridgeSettings(): Promise<BrowserBridgeSettings> {
    return this.call<BrowserBridgeSettings>("get_browser_bridge_settings");
  }

  async updateBrowserBridgeSettings(
    input: BrowserBridgeSettingsInput,
  ): Promise<BrowserBridgeSettings> {
    return this.call<BrowserBridgeSettings>("update_browser_bridge_settings", {
      input,
    });
  }

  async openBrowserExtensionFolder(): Promise<void> {
    await this.call<void>("open_browser_extension_folder");
  }

  async confirmSelectionCapture(
    token: number,
    cloudPolicy?: CloudPolicy,
  ): Promise<CaptureTextResult> {
    return this.call<CaptureTextResult>(
      "confirm_selection_capture",
      cloudPolicy !== undefined ? { token, cloudPolicy } : { token },
    );
  }

  async excludeSelectionApp(
    processName: string,
  ): Promise<SelectionCaptureSettings> {
    return this.call<SelectionCaptureSettings>("exclude_selection_app", {
      processName,
    });
  }

  async getSelectionCaptureSettings(): Promise<SelectionCaptureSettings> {
    return this.call<SelectionCaptureSettings>(
      "get_selection_capture_settings",
    );
  }

  async updateSelectionCaptureSettings(
    input: SelectionCaptureSettingsInput,
  ): Promise<SelectionCaptureSettings> {
    return this.call<SelectionCaptureSettings>(
      "update_selection_capture_settings",
      { input },
    );
  }

  async openSelectionAccessibilitySettings(): Promise<void> {
    await this.call<void>("open_selection_accessibility_settings");
  }

  async getWatchSettings(): Promise<WatchSettings> {
    return this.call<WatchSettings>("get_watch_settings");
  }

  async updateWatchSettings(settings: WatchSettings): Promise<WatchSettings> {
    return this.call<WatchSettings>("update_watch_settings", { settings });
  }

  async getWatchStatus(): Promise<WatchRuntimeStatus> {
    return this.call<WatchRuntimeStatus>("get_watch_status");
  }

  async setItemWatchMode(input: SetItemWatchModeInput): Promise<LibraryItem> {
    return this.call<LibraryItem>("set_item_watch_mode", { input });
  }

  async reconcileWatchedNow(): Promise<WatchReconcileResult> {
    return this.call<WatchReconcileResult>("reconcile_watched_now");
  }

  async getWebToolsSettings(): Promise<WebToolsSettings> {
    return this.call<WebToolsSettings>("get_web_tools_settings");
  }

  async updateWebToolsSettings(
    input: UpdateWebToolsSettingsInput,
  ): Promise<WebToolsSettings> {
    return this.call<WebToolsSettings>("update_web_tools_settings", { input });
  }

  async testWebTools(input?: TestWebToolsInput): Promise<TestWebToolsResult> {
    return this.call<TestWebToolsResult>("test_web_tools", {
      input: input ?? {},
    });
  }

  async getSubscriptionSettings(): Promise<SubscriptionSettings> {
    return this.call<SubscriptionSettings>("get_subscription_settings");
  }

  async updateSubscriptionSettings(
    settings: SubscriptionSettings,
  ): Promise<SubscriptionSettings> {
    return this.call<SubscriptionSettings>("update_subscription_settings", {
      settings,
    });
  }

  async getSubscriptionRuntimeStatus(): Promise<SubscriptionRuntimeStatus> {
    return this.call<SubscriptionRuntimeStatus>(
      "get_subscription_runtime_status",
    );
  }

  async listSubscriptions(): Promise<SubscriptionDto[]> {
    return this.call<SubscriptionDto[]>("list_subscriptions");
  }

  async discoverFeeds(input: DiscoverFeedsInput): Promise<DiscoveredFeedDto[]> {
    return this.call<DiscoveredFeedDto[]>("discover_feeds", { input });
  }

  async testSubscriptionConnection(
    input: TestSubscriptionInput,
  ): Promise<TestSubscriptionResult> {
    return this.call<TestSubscriptionResult>("test_subscription_connection", {
      input,
    });
  }

  async createSubscription(
    input: CreateSubscriptionInput,
  ): Promise<SubscriptionDto> {
    return this.call<SubscriptionDto>("create_subscription", { input });
  }

  async updateSubscription(
    input: UpdateSubscriptionInput,
  ): Promise<SubscriptionDto> {
    return this.call<SubscriptionDto>("update_subscription", { input });
  }

  async deleteSubscription(
    input: DeleteSubscriptionInput,
  ): Promise<DeleteSubscriptionResult> {
    return this.call<DeleteSubscriptionResult>("delete_subscription", {
      input,
    });
  }

  async syncSubscriptionNow(id: string): Promise<SubscriptionSyncResult> {
    return this.call<SubscriptionSyncResult>("sync_subscription_now", { id });
  }

  async syncAllSubscriptions(): Promise<SyncAllSubscriptionsResult> {
    return this.call<SyncAllSubscriptionsResult>("sync_all_subscriptions");
  }

  async listSubscriptionRuns(
    input: ListSubscriptionRunsInput,
  ): Promise<SubscriptionRunDto[]> {
    return this.call<SubscriptionRunDto[]>("list_subscription_runs", { input });
  }

  async importOpml(input: ImportOpmlInput): Promise<ImportOpmlResult> {
    return this.call<ImportOpmlResult>("import_opml", { input });
  }

  async exportOpml(): Promise<ExportOpmlResult> {
    return this.call<ExportOpmlResult>("export_opml");
  }

  async listSubscriptionDigests(): Promise<SubscriptionDigestDto[]> {
    return this.call<SubscriptionDigestDto[]>("list_subscription_digests");
  }

  async createSubscriptionDigest(
    input: CreateSubscriptionDigestInput,
  ): Promise<SubscriptionDigestDto> {
    return this.call<SubscriptionDigestDto>("create_subscription_digest", {
      input,
    });
  }

  async updateSubscriptionDigest(
    input: UpdateSubscriptionDigestInput,
  ): Promise<SubscriptionDigestDto> {
    return this.call<SubscriptionDigestDto>("update_subscription_digest", {
      input,
    });
  }

  async deleteSubscriptionDigest(
    input: DeleteSubscriptionDigestInput,
  ): Promise<DeleteSubscriptionDigestResult> {
    return this.call<DeleteSubscriptionDigestResult>(
      "delete_subscription_digest",
      { input },
    );
  }

  async runSubscriptionDigestNow(
    input: RunSubscriptionDigestInput,
  ): Promise<SubscriptionDigestRunResult> {
    return this.call<SubscriptionDigestRunResult>("run_subscription_digest_now", {
      input,
    });
  }

  async listSubscriptionDigestRuns(
    input: ListSubscriptionDigestRunsInput,
  ): Promise<SubscriptionDigestRunDto[]> {
    return this.call<SubscriptionDigestRunDto[]>(
      "list_subscription_digest_runs",
      { input },
    );
  }

  async getUpdateSettings(): Promise<UpdateSettings> {
    return this.call<UpdateSettings>("get_update_settings");
  }

  async updateUpdateSettings(
    input: UpdateSettingsInput,
  ): Promise<UpdateSettings> {
    return this.call<UpdateSettings>("update_update_settings", { input });
  }

  async getUpdateStatus(): Promise<UpdateStatus> {
    return this.call<UpdateStatus>("get_update_status");
  }

  async checkForUpdates(force?: boolean): Promise<UpdateStatus> {
    return this.call<UpdateStatus>("check_for_updates", {
      force: force ?? true,
    });
  }

  async downloadUpdate(): Promise<UpdateStatus> {
    return this.call<UpdateStatus>("download_update");
  }

  async cancelUpdateDownload(): Promise<UpdateStatus> {
    return this.call<UpdateStatus>("cancel_update_download");
  }

  async installUpdateAndRestart(): Promise<void> {
    await this.call<void>("install_update_and_restart");
  }

  async openUpdateReleasePage(url: string): Promise<void> {
    await this.call<void>("open_update_release_page", { url });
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
      error.message.trim() || t("error.coreRequestFailed", { command }),
      code,
      error.details,
    );
  }

  return new DesktopBridgeError(
    describeError(error, t("error.coreRequestFailed", { command })),
    "core_unavailable",
  );
}
