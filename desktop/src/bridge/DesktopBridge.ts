import { describeErrorText, t } from "../i18n";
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
  ContextMenuSettings,
  ContextMenuSettingsInput,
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
  /**
   * 在当前信息库上运行 Agent；会话历史持久化由核心审计负责。
   *
   * `input.confirmedTools` 是逐次写授权：只接受 `info_capture` /
   * `info_update` / `memory_upsert` / `memory_feedback`，缺省或空数组保持只读。
   */
  agentAsk(input: AgentAskInput): Promise<AgentAskResult>;
  /**
   * 启动一次流式运行，立即返回 runId。
   *
   * `input.confirmedTools` 与 `agentAsk` 同义：逐次写授权，按同一白名单校验，
   * 确认了写工具的这一次运行才允许写入，缺省或空数组保持只读。
   */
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
  /** 左侧抽屉搜索历史：置顶优先、按更新时间倒序；支持按关键词过滤。 */
  listSearchHistory(options?: {
    query?: string;
    limit?: number;
    offset?: number;
  }): Promise<SearchHistoryPage>;
  /** 记录一条即时搜索点击（10 分钟内同查询合并）；不写入密码明文。 */
  recordSearchHistory(
    input: RecordSearchHistoryInput,
  ): Promise<SearchHistoryEntry>;
  /** 置顶或取消置顶一条搜索历史。 */
  pinSearchHistory(input: PinSearchHistoryInput): Promise<SearchHistoryEntry>;
  /** 删除单条搜索历史；若独占某个 Agent 会话则级联清理该会话。 */
  deleteSearchHistory(id: string): Promise<DeleteSearchHistoryResult>;
  /** 清空搜索历史；不影响条目库与持久记忆。 */
  clearSearchHistory(
    input?: ClearSearchHistoryInput,
  ): Promise<ClearSearchHistoryResult>;
  /**
   * 记忆设置页：只返回界面可编辑的五个字段（采集开关、查询文本开关、
   * 会话候选开关、设置版本号、是否仍为默认值）。保留期等内部策略留在核心。
   */
  getMemorySettings(): Promise<MemorySettingsView>;
  /**
   * 合并保存记忆设置并返回保存后的视图；缺省字段保持原值。
   *
   * 一个字段都不给抛 `validation_error(field=settings)`，不写任何设置；
   * 未知取值或非法值由核心拒绝。
   */
  updateMemorySettings(
    input: MemorySettingsInput,
  ): Promise<MemorySettingsView>;
  /**
   * 为一次性高风险操作申请确认令牌；`operation` 必须属于记忆层既有白名单，
   * 未知操作抛 `validation_error(field=operation)`。
   *
   * 这是唯一返回未哈希令牌的桥接方法：令牌只用于紧接着的第二步，不缓存、
   * 不落 `localStorage`、不写日志。
   */
  memoryRequestConfirmation(
    input: MemoryConfirmationInput,
  ): Promise<MemoryConfirmationResult>;
  /**
   * 消费一次性令牌并清除行为历史（事件与派生 demand），用户条目保留。
   *
   * 令牌已用/过期/未知抛 `memory_confirmation_required` 且不改变任何数据；
   * 令牌为空抛 `validation_error`。
   */
  memoryClearBehaviorHistory(
    input: MemoryClearBehaviorHistoryInput,
  ): Promise<MemoryClearBehaviorHistoryResult>;
  /**
   * 一页记忆条目（`local` 受众）。`limit` 缺省 20、范围 1–100（越界是
   * `validation_error(field=limit)`）；`cursor` 是上一页返回的不透明游标。
   *
   * 列表只含展示字段：条目标题/正文、subject、哈希与路径都不出核心。
   */
  memoryFind(options?: {
    limit?: number;
    cursor?: string;
  }): Promise<MemoryEntryPage>;
  /**
   * 按条目列表里的 `ref` 读取一个条目（当前或保留的历史版本）。
   *
   * 返回条目摘要、从 `offset` 开始的一页正文（缺省 0）与 `current`
   * （ref 是否仍指向当前版本）。`nextOffset` 为 null 表示正文已读完；非 null
   * 时带上它再读下一页，长正文不会被静默截断。非法引用抛
   * `memory_invalid_ref`，遗忘条目抛 `memory_not_found`。
   */
  memoryRead(reference: string, offset?: number): Promise<MemoryEntryDetail>;
  /**
   * 对条目执行 `confirm` / `reject` / `pin` / `unpin` 并返回更新后的摘要。
   *
   * `expectedRevision` 必须是调用方读到的版本；过期值抛
   * `memory_revision_conflict`（写前拒绝），未知条目抛 `memory_not_found`。
   */
  memoryFeedback(input: MemoryFeedbackInput): Promise<MemoryEntrySummary>;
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
   * 收入网页链接，并在 `enqueueFetch = true`（桌面默认）时入队后台网页抓取、
   * 正文/图片提取与总结管线。
   */
  captureUrl(input: CaptureUrlInput): Promise<CaptureUrlResult>;
  /**
   * 收入用户通过原生拖放/选择器显式选中的单个本机文件。
   * `path` 必须是绝对路径；桥接层不提供目录、通配符或远程路径能力。
   */
  captureFile(path: string): Promise<CaptureFileResult>;
  /** 统一路径收入：自动分流常规文件与本地文件夹（供混合拖放使用）。 */
  capturePath(path: string): Promise<CapturePathResult>;
  /** 收入单个本地文件夹（原址引用模式 + 后台目录分析与语义解读）。 */
  captureFolder(path: string): Promise<CaptureFolderResult>;
  /** 读取文件夹条目的最新快照、结构统计、分析报告、代表性图片预览与路径健康态。 */
  getFolderSnapshot(itemId: string): Promise<FolderSnapshotView>;
  /** 懒加载文件夹目录树节点或按关键词/类型检索已索引目录项。 */
  listFolderEntries(input: ListFolderEntriesInput): Promise<FolderEntryPageDto>;
  /** 触发文件夹条目的增量指纹校验与重新分析。 */
  rescanFolder(itemId: string): Promise<RescanFolderResult>;
  /** 文件夹移动/改名后重新绑定本机路径并保留原条目与关联。 */
  relocateFolder(input: RelocateFolderInput): Promise<RescanFolderResult>;
  /** 将文件夹内单个子文件单独收入信息库并回链。 */
  promoteFolderFile(input: PromoteFolderFileInput): Promise<PromoteFolderFileResult>;
  /** 在系统文件管理器中打开条目目录或高亮定位子文件。 */
  openItemLocation(input: OpenItemLocationInput): Promise<void>;
  /**
   * 用系统默认程序打开条目对应的本机文件（文件夹则在资源管理器中打开）。
   *
   * 路径由核心按数据库内已校验记录解析，桥接层不传任何未校验路径；
   * 浏览器 Mock 下不真正打开任何文件。
   */
  openItemWithDefaultApp(input: OpenItemLocationInput): Promise<void>;
  /**
   * 在本机文件管理器中打开父目录并选中条目本身（文件夹条目也选中它自己）。
   *
   * 与 `openItemLocation` 的区别：文件夹不会在它自己的窗口里打开。
   */
  revealItemInFileManager(input: OpenItemLocationInput): Promise<void>;
  /**
   * 在系统默认浏览器中打开已收入网页条目的原始 HTTP(S) 链接。
   * 链接由核心校验并解析；Mock 下验证链接存在但不会拉起系统浏览器。
   */
  openItemUrl(input: OpenItemUrlInput): Promise<void>;
  /**
   * 列表/搜索的分页参数；空查询按核心列表语义返回最新条目。
   *
   * `category` 是附加过滤：省略（或 `undefined`）保持旧的全局列表/搜索行为，
   * 显式传值则由核心在存储查询/检索阶段只返回该分类的条目。空白分类值由
   * 核心拒绝为 `validation_error`，桥接层不自行猜测或修正。
   *
   * `tags` 是附加的「全部包含」过滤（大小写不敏感）：省略、`undefined` 或
   * 空数组保持上面四条旧路径不变；非空时列表/分类页在桌面侧按标签过滤
   * （`total` 是过滤后的条数），无分类的关键词页在**命令内部**改走混合检索
   * 并在桌面侧按 `itemId` 去重后读回条目。界面要的是带相关度与命中片段的
   * 语义检索时用 `searchHybrid`，不要靠这个命令顺带触发混合检索。
   */
  searchItems(input?: {
    query?: string;
    limit?: number;
    category?: string;
    tags?: string[];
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
  /**
   * 一次混合检索（FTS + 向量）。`limit` 缺省 20、1–100（越界是核心的
   * `validation_error`，桥接层不夹取）；`mode` 为 `hybrid`/`fts`/`vector`；
   * `category` 精确过滤、`tags` 是全部包含的 AND 过滤。
   *
   * `degraded` 明确标出向量通道是否降级，`degradedReason` 给出原因：
   * 降级结果依然是真实答案，不会被伪装成空结果。
   */
  searchHybrid(input: HybridSearchInput): Promise<HybridSearchResult>;
  /**
   * 分类 / 标签 / 叙事实体的语义近邻检索。`kind` 取
   * `category`/`tag`/`narrative`，`limit` 缺省 10、1–100。
   * `total` 是该 kind 下仍在用的实体总数（不受本页裁剪影响）；无可用嵌入时
   * 核心返回 `embedding_unavailable`，空白查询返回 `invalid_query`。
   */
  semanticEntitySearch(input: EntitySearchInput): Promise<EntitySearchResult>;
  getItem(id: string): Promise<LibraryItem | null>;
  /**
   * 软删除一个条目：条目从列表/搜索/详情隐藏，派生关联与叙事成员由核心清理。
   * 未知或已删除条目抛 `item_not_found`，非法 id 抛 `validation_error`。
   */
  deleteItem(itemId: string): Promise<DeleteItemResult>;
  /**
   * 手动触发单个已有条目的重新分析。
   *
   * 文件夹入队 `analyze_folder`（即使磁盘未变也补跑嵌入与流水线），文件入队
   * `parse_document`（重解析并在提交时原子推进修订号），文本/URL/密码描述入队
   * `embed_document` + `process_pipeline`；已有活跃任务时复用并返回 `alreadyActive=true`。
   */
  reanalyzeItem(itemId: string): Promise<ReanalyzeItemResult>;
  /**
   * 纠错一个条目的白名单元数据（标题 / 摘要 / 分类 / 标签 / 云端策略）并返回
   * 写后读回的 `LibraryItem`。
   *
   * 只写 `input` 里出现的字段，缺省字段保持原值；`expectedRevision` 必须是
   * 调用方读到的版本，过期值在写入前就被拒绝为 `revision_conflict`。缺失条目
   * 抛 `item_not_found`，空 patch 或非法 id 抛 `validation_error`。
   */
  updateItem(input: UpdateItemInput): Promise<LibraryItem>;
  /**
   * 收入一个密码：可检索的描述 + 保险箱封存的密钥。
   *
   * 描述走普通文本收入的同一条路径（文档、分块、FTS、向量、流水线），密钥只
   * 进入保险箱行；返回值只有描述条目与 embed 任务 id，明文永远不经过这里。
   * 缺省 `securityLevel=normal`、`cloudPolicy=cloud_allowed`（仅作用于描述，
   * 密码本体绝不上传；若显式传 `securityLevel=private` 则缺省 `local_only`
   * 且拒绝 `cloud_allowed`），`secret` 级别抛 `secret_not_supported`。
   */
  captureSecret(input: CaptureSecretInput): Promise<CaptureSecretResult>;
  /**
   * 换掉一个密码条目的描述和/或密钥，返回写后读回的 `LibraryItem`。
   *
   * 只写给出的字段：改描述会前移 revision 并重新入队，只换密钥不改 revision。
   * 两个字段都缺省抛 `validation_error(field=patch)`，`expectedRevision`
   * 过期在写前抛 `revision_conflict`，缺失条目抛 `item_not_found`。
   */
  updateSecret(input: UpdateSecretInput): Promise<LibraryItem>;
  /**
   * 本地解密一个条目的密钥供用户查看；不写库、不记行为事件、不调用模型。
   *
   * 这是**唯一**返回明文的桥接方法：明文只停留在返回值与调用方内存，不缓存、
   * 不落 `localStorage`、不写日志。条目没有密钥或解密失败时抛
   * `secret_store_error`，`details.reason` 为 `no_secret` / `decrypt_failed` /
   * `key_unavailable`，界面据此给可读文案。
   */
  revealSecret(itemId: string): Promise<RevealSecretResult>;
  /** 任务中心：按状态列出后台解析任务，附带条目标题。 */
  listJobs(options?: {
    status?: JobStatus;
    limit?: number;
  }): Promise<BackgroundJob[]>;
  /** 任务中心：各状态精确计数，用于标题栏徽标。 */
  jobCounts(): Promise<JobCounts>;
  retryJob(jobId: string): Promise<BackgroundJob>;
  cancelJob(jobId: string): Promise<BackgroundJob>;
  /** 删除单条后台任务记录（含关联流水线阶段与日志）；不影响条目库与记忆。 */
  deleteJob(jobId: string): Promise<DeleteJobResult>;
  /** 清空全部后台任务记录；不影响条目库与记忆。 */
  clearJobs(): Promise<ClearJobsResult>;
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
  /**
   * 一个条目在两端任一命中的关联摘要，按 `score DESC, otherItemId ASC` 排序。
   *
   * 只读一次存储快照，不写库、不触发流水线、不调用模型；`otherTitle` 是对端
   * 条目当前标题，对端缺失或已软删除时为 null。非法 id 抛 `validation_error`，
   * 未知（但合法）的条目返回空数组。
   */
  relationsForItem(itemId: string): Promise<ItemRelationSummary[]>;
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
  /** 打开本机文件夹选择对话框；取消返回 null。 */
  pickFolder(): Promise<string | null>;
  /** 从悬浮球唤起主窗口；Mock 下由宿主注入回调。 */
  openMainWindow(): Promise<void>;
  /** 隐藏共享非激活采集浮窗（轻提示或划词操作胶囊）。 */
  dismissCaptureOverlay(): Promise<void>;
  /** 鼠标移入/移出采集浮窗时暂停/恢复自动隐藏计时。 */
  setCaptureOverlayHover(hovered: boolean, seq?: number): Promise<void>;
  /** 从外部采集轻提示点击「查看」：隐藏浮窗、唤起主窗口并定位到对应条目。 */
  openCapturedItemInMain(itemId?: string | null): Promise<void>;
  /** 隐藏全局快速搜索浮窗（按 ESC 或关闭按钮时调用）。 */
  hideQuickSearch(): Promise<void>;
  /** 按内容实测高度动态调整快速搜索浮窗高度，顶部锚点保持不变。 */
  resizeQuickSearch(height: number): Promise<void>;
  /** 显式将快速搜索中的查询、Agent 会话或条目移交至主窗口继续查看。 */
  handoffQuickSearchToMain(input: QuickSearchHandoff): Promise<void>;
  /** 读取全局快速搜索快捷键设置与系统热键当前注册态。 */
  getQuickSearchSettings(): Promise<QuickSearchSettings>;
  /** 校验、热重绑并持久化全局快速搜索设置。 */
  updateQuickSearchSettings(
    input: QuickSearchSettingsInput,
  ): Promise<QuickSearchSettings>;
  /** 读取开机自动启动偏好与系统启动项当前注册状态。 */
  getAutostartSettings(): Promise<AutostartSettings>;
  /** 开启或关闭开机自动启动，并同步系统启动项与本机桌面壳配置。 */
  updateAutostartSettings(
    input: AutostartSettingsInput,
  ): Promise<AutostartSettings>;
  /** 读取本机界面语言偏好（`locale.json`）与当前信息库的 AI 生成语言设置。 */
  getLocaleSettings(): Promise<LocaleSettingsView>;
  /** 更新界面语言偏好和/或 AI 生成语言设置，成功后同步全部窗口并广播 `locale:changed`。 */
  updateLocaleSettings(
    input: LocaleSettingsInput,
  ): Promise<LocaleSettingsView>;
  /** 读取系统资源管理器右键菜单偏好与当前用户注册表注册状态。 */
  getContextMenuSettings(): Promise<ContextMenuSettings>;
  /** 切换或部分更新系统右键菜单设置，并同步当前用户 HKCU 注册表。 */
  updateContextMenuSettings(
    input: ContextMenuSettingsInput,
  ): Promise<ContextMenuSettings>;
  /** 读取浏览器扩展 Native Messaging 宿主注册与扩展目录状态。 */
  getBrowserBridgeSettings(): Promise<BrowserBridgeSettings>;
  /** 校验并更新浏览器扩展桥接设置，同步写入原生宿主清单与 HKCU 注册表。 */
  updateBrowserBridgeSettings(
    input: BrowserBridgeSettingsInput,
  ): Promise<BrowserBridgeSettings>;
  /** 打开随应用分发的 `browser-clipper` 浏览器扩展目录。 */
  openBrowserExtensionFolder(): Promise<void>;
  /** 一次性消费并入库 Rust 内存中的当前划词选区。 */
  confirmSelectionCapture(
    token: number,
    cloudPolicy?: CloudPolicy,
  ): Promise<CaptureTextResult>;
  /** 将指定进程名加入划词采集黑名单并隐藏当前采集浮窗。 */
  excludeSelectionApp(processName: string): Promise<SelectionCaptureSettings>;
  /** 读取全局划词采集偏好、热键注册状态与权限状态。 */
  getSelectionCaptureSettings(): Promise<SelectionCaptureSettings>;
  /** 校验、热更新并持久化全局划词采集设置。 */
  updateSelectionCaptureSettings(
    input: SelectionCaptureSettingsInput,
  ): Promise<SelectionCaptureSettings>;
  /** 在 macOS 上打开「系统设置 → 隐私与安全性 → 辅助功能」（非 macOS 返回不支持）。 */
  openSelectionAccessibilitySettings(): Promise<void>;
  /** 读取外部文件/文件夹监控与节能配置。 */
  getWatchSettings(): Promise<WatchSettings>;
  /** 校验、持久化并热生效外部监控与节能配置。 */
  updateWatchSettings(settings: WatchSettings): Promise<WatchSettings>;
  /** 读取外部监控实时状态（电源档位、OS 监听句柄数、各态目标计数）。 */
  getWatchStatus(): Promise<WatchRuntimeStatus>;
  /** 为单个外部文件或文件夹条目设置独立监控模式（inherit/enabled/disabled）。 */
  setItemWatchMode(input: SetItemWatchModeInput): Promise<LibraryItem>;
  /** 立即对所有已启用监控的外部文件与文件夹执行一次对账检查。 */
  reconcileWatchedNow(): Promise<WatchReconcileResult>;
  /** 读取 DeepSeek 联网工具（fetch）设置；密钥本身从不出核心。 */
  getWebToolsSettings(): Promise<WebToolsSettings>;
  /** 更新 DeepSeek 联网工具（fetch）开关、API 地址与加密密钥。 */
  updateWebToolsSettings(
    input: UpdateWebToolsSettingsInput,
  ): Promise<WebToolsSettings>;
  /** 使用草稿或已保存密钥测试 DeepSeek `POST /v1/tools/fetch` 连通性。 */
  testWebTools(input?: TestWebToolsInput): Promise<TestWebToolsResult>;
  /** 读取外部订阅默认策略与节能调度配置。 */
  getSubscriptionSettings(): Promise<SubscriptionSettings>;
  /** 校验、持久化并热生效外部订阅默认策略与节能调度配置。 */
  updateSubscriptionSettings(
    settings: SubscriptionSettings,
  ): Promise<SubscriptionSettings>;
  /** 读取订阅调度器运行状态与电源暂停信息。 */
  getSubscriptionRuntimeStatus(): Promise<SubscriptionRuntimeStatus>;
  /** 列出全部外部订阅、累计收入数与最近一次同步记录。 */
  listSubscriptions(): Promise<SubscriptionDto[]>;
  /** 从网站链接自动发现或直接解析候选 RSS/Atom/JSON Feed。 */
  discoverFeeds(input: DiscoverFeedsInput): Promise<DiscoveredFeedDto[]>;
  /** 使用表单草稿配置和可选凭据探活外部订阅源。 */
  testSubscriptionConnection(
    input: TestSubscriptionInput,
  ): Promise<TestSubscriptionResult>;
  /** 新建外部订阅并加密保存可选凭据。 */
  createSubscription(input: CreateSubscriptionInput): Promise<SubscriptionDto>;
  /** 更新外部订阅配置、周期、云端策略或凭据。 */
  updateSubscription(input: UpdateSubscriptionInput): Promise<SubscriptionDto>;
  /** 删除订阅（可选同步软删除独占条目，共享与手工条目保留）。 */
  deleteSubscription(
    input: DeleteSubscriptionInput,
  ): Promise<DeleteSubscriptionResult>;
  /** 立即执行一次指定订阅的同步。 */
  syncSubscriptionNow(id: string): Promise<SubscriptionSyncResult>;
  /** 立即对全部已启用且处于活跃状态的订阅执行一次同步。 */
  syncAllSubscriptions(): Promise<SyncAllSubscriptionsResult>;
  /** 分页读取指定订阅的同步执行历史。 */
  listSubscriptionRuns(
    input: ListSubscriptionRunsInput,
  ): Promise<SubscriptionRunDto[]>;
  /** 批量导入 OPML 订阅清单（按规范 URL 去重）。 */
  importOpml(input: ImportOpmlInput): Promise<ImportOpmlResult>;
  /** 导出当前 Feed 订阅为 OPML 2.0 XML。 */
  exportOpml(): Promise<ExportOpmlResult>;
  /** 列出全部 AI 定期订阅简报配置及其最近一次执行记录。 */
  listSubscriptionDigests(): Promise<SubscriptionDigestDto[]>;
  /** 创建并校验一条 AI 定期订阅简报计划。 */
  createSubscriptionDigest(
    input: CreateSubscriptionDigestInput,
  ): Promise<SubscriptionDigestDto>;
  /** 局部更新订阅简报的周期、范围、隐私策略或输出归类配置。 */
  updateSubscriptionDigest(
    input: UpdateSubscriptionDigestInput,
  ): Promise<SubscriptionDigestDto>;
  /** 删除订阅简报计划（可选仅软删除由该简报生成的笔记条目）。 */
  deleteSubscriptionDigest(
    input: DeleteSubscriptionDigestInput,
  ): Promise<DeleteSubscriptionDigestResult>;
  /** 立即生成一期订阅简报（忽略定时与电源暂停，保留隐私边界）。 */
  runSubscriptionDigestNow(
    input: RunSubscriptionDigestInput,
  ): Promise<SubscriptionDigestRunResult>;
  /** 分页读取指定订阅简报的执行历史记录。 */
  listSubscriptionDigestRuns(
    input: ListSubscriptionDigestRunsInput,
  ): Promise<SubscriptionDigestRunDto[]>;
  /** 读取本机应用更新偏好（渠道、自动检查、已忽略版本、镜像前缀）。 */
  getUpdateSettings(): Promise<UpdateSettings>;
  /** 校验并保存本机应用更新偏好。 */
  updateUpdateSettings(input: UpdateSettingsInput): Promise<UpdateSettings>;
  /** 读取当前更新状态机快照与下载字节进度。 */
  getUpdateStatus(): Promise<UpdateStatus>;
  /** 检查 GitHub 上是否有新的已验签版本。 */
  checkForUpdates(force?: boolean): Promise<UpdateStatus>;
  /** 开始下载当前可用版本并校验 SHA-256（便携版同时完成解压 staging）。 */
  downloadUpdate(): Promise<UpdateStatus>;
  /** 取消正在进行的更新包下载。 */
  cancelUpdateDownload(): Promise<UpdateStatus>;
  /** 拉起分离式安装引导器并优雅退出当前实例完成替换与重启。 */
  installUpdateAndRestart(): Promise<void>;
  /** 在系统默认浏览器中打开受信任的 GitHub Release 页面。 */
  openUpdateReleasePage(url: string): Promise<void>;
}

/**
 * 桥接层错误码，承载两类取值：
 *
 * - 桥接自身产生的传输码：`invalid_input | ipc_error | core_unavailable |
 *   not_found | unauthorized | core_error`；
 * - 嵌入式核心（`inflow-core` / `inflow-domain`）返回的稳定领域码：例如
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
  /**
   * 核心 `IwError.details` 的原样载体（例如 `secret_store_error` 的
   * `{ reason: "no_secret" }`）；桥接自身产生的错误没有 details。
   *
   * 只用于让界面按稳定原因给文案，不得写入日志或持久化。
   */
  readonly details?: unknown;

  constructor(
    message: string,
    code: DesktopBridgeErrorCode = "ipc_error",
    details?: unknown,
  ) {
    super(message);
    this.name = "DesktopBridgeError";
    this.code = code;
    this.details = details;
  }
}

/** 把 unknown 异常转换为可直接展示的本地化错误消息。 */
export function describeError(
  error: unknown,
  fallback = t("common.operationFailed"),
): string {
  return describeErrorText(error, fallback);
}
