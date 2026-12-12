# 信息流桌面契约（Tauri command / 生成类型 / 错误映射）

> 状态：**当前契约（2026-12-12）**。96 个 command = 86 个数据 + 10 个纯窗口/桌面壳；在既有搜索优先、受控本机资产预览、3D 模型视觉快照、文件夹原址分析、快速搜索浮窗、外部文件/文件夹监控与节能、手动重新分析、记忆/密码/向量闭环及后台任务单条删除/清空基础上，新增桌面壳开机自动启动读写命令（`get_autostart_settings`、`update_autostart_settings`）。
> 代码位置：`desktop/src-tauri/src/{lib.rs,commands/**}`、`crates/inflow-core/src/{dto,core,pipeline}.rs`、`desktop/src/bridge/`
> 覆盖测试：`desktop/src-tauri` 的 `cargo test`、`crates/inflow-core` 的 `cargo test`（含 generated 一致性）、`desktop` 的 Vitest/typecheck。

## 1. 形态与边界

- 桌面**没有**独立核心进程、没有 Python sidecar、没有命名管道与 `runtime/core.json`。`lib.rs::setup` 打开唯一 `IwCore`，以 `Arc<IwCore>` 交给全部数据 command；不存在第二写作入口。
- 每个数据 command 都是一次 `inflow_core::IwCore` 用例：`spawn_blocking` 上执行阻塞 I/O，返回 `Result<DTO, IwError>`。
- `pick_files`、`open_main_window` 是纯窗口能力，不读写核心数据。
- 前端只通过 `desktop/src/bridge/TauriDesktopBridge.ts` 的 `invoke` 访问；DTO 形状唯一来源是 `crates/inflow-core/src/dto.rs` 经 ts-rs 生成的 `desktop/src/bridge/generated/`，禁止手写同名映射。浏览器开发预览使用 `MockDesktopBridge`，明确不持久化。
- 不开放任意 SQL、Shell、文件删除或秘密读取；API Key 只写不读，错误/日志/状态不回显密钥或绝对路径。

## 2. 启动与生命周期

1. `IwCore::open(None)`：数据目录解析顺序为 显式参数 → `INFOWORLD_DATA_DIR` → 默认根目录 `bootstrap.json` → `INFOWORLD_HOME` 或 `%USERPROFILE%\.infoworld`；随后 `prepare_data_dir`（创建布局并把 ACL 限制到当前用户 + SYSTEM，失败即失败）→ SQLite schema 校验/迁移。
2. `start_worker()`：启动默认 parse/embed/memory/process_pipeline WorkerPool；拿不到 `jobs.worker` 锁会让 setup 失败，不出现“无 worker 的假成功”。
3. 退出事件：先 `shutdown` Agent 运行（取消、等待、保留部分文本），再停止 Worker 并释放进程锁。
4. 核心打开失败或 worker 启动失败时 setup 直接失败，UI 不会回退 Mock 或旧 sidecar。

## 3. Tauri command 清单（96 = 86 数据 + 10 纯窗口）

命令参数为 camelCase（Tauri 自动转换）；DTO 字段名以 generated TS 为准。

| 类别 | command | 参数 | 返回 |
| --- | --- | --- | --- |
| 收入 | `capture_text` | `input: CaptureTextInput` | `CaptureTextResult`（普通文本缺省 `normal + cloud_allowed`，`private` 缺省 `local_only` 且拒绝 `cloud_allowed`） |
| 收入 | `capture_file` | `path: string` | `CaptureFileResult`（`enqueue_parse=true`，普通文件缺省 `normal + cloud_allowed`，`private` 缺省 `local_only` 且拒绝 `cloud_allowed`，返回真实 parse job id） |
| 收入 | `capture_path` | `path: string` | `CapturePathResult`（统一路径分流：文件走 `capture_file`，文件夹走 `capture_folder`） |
| 收入 | `capture_folder` | `path: string` | `CaptureFolderResult`（原址引用模式入库文件夹、默认 `cloud_allowed`、同路径去重折叠、入队 `analyze_folder`） |
| 文件夹 | `get_folder_snapshot` | `itemId: string` | `FolderSnapshotView`（最新快照、结构统计、AI/规则分析、最多 6 张代表性图片预览与本机路径健康态） |
| 文件夹 | `list_folder_entries` | `input: ListFolderEntriesInput` | `FolderEntryPageDto`（懒加载目录树与关键词/格式筛选；关键词匹配文件名、相对路径及已抽样入库的文件摘录，不读取未抽样文件） |
| 文件夹 | `rescan_folder` | `itemId: string` | `RescanFolderResult`（触发增量指纹重扫） |
| 文件夹 | `relocate_folder` | `input: RelocateFolderInput` | `RescanFolderResult`（重绑移动后的目录路径并保留原 `itemId` 与关联） |
| 文件夹 | `promote_folder_file` | `input: PromoteFolderFileInput` | `PromoteFolderFileResult`（将目录内单个子文件单独收入信息库并建立关联回链） |
| 文件夹 | `open_item_location` | `input: OpenItemLocationInput` | `void`（按数据库已校验路径在 Windows 资源管理器中打开目录或选中子文件） |
| 文件夹 | `open_item_with_default_app` | `input: OpenItemLocationInput` | `void`（用系统默认程序打开条目对应的本机文件，文件夹则在资源管理器中打开；路径同样由核心按数据库已校验记录解析） |
| 文件夹 | `reveal_item_in_file_manager` | `input: OpenItemLocationInput` | `void`（在资源管理器中打开父目录并选中条目本身；文件夹条目也选中它自己，与 `open_item_location` 直接打开目录本身不同） |
| 收入 | `capture_secret` | `input: CaptureSecretInput`（`description`、`secret`、`title?`、`securityLevel?`、`cloudPolicy?`） | `CaptureSecretResult { item, jobId }`；描述走与 `capture_text` 相同的文档/分块/FTS/向量/流水线路径，密钥只进 `secrets` 行（AES-256-GCM，AAD=`itemId`）；缺省 `securityLevel=normal`、`cloudPolicy=cloud_allowed`（仅描述，密钥本体绝不上传；显式 `securityLevel=private` 缺省 `local_only`）；`private` 请求 `cloud_allowed` → `validation_error(field=cloud_policy, reason=private_requires_local_only)`，`securityLevel=secret` → `secret_not_supported`；返回值只含描述条目与 embed job id，**永远不含明文** |
| 检索 | `search_items` | `query: string`、`limit?: number`、`category?: string`、`tags?: string[]` | `SearchItemsResult`；空查询走 list（上限 200），非空走 search（上限 100）；category 在存储查询/检索阶段精确过滤，空白 category → validation_error；`tags` 缺省或空数组时四条旧路径逐字不变，非空时按「全部包含」（大小写不敏感）过滤：有 category 的页与空查询页在存储调用之后由桌面侧过滤（`total` 为过滤后条数），无 category 的关键词页改走混合检索并按 `itemId` 去重；`total` 为本页条数 |
| 检索 | `list_categories` | — | `CategorySummary[] { name, count }`；未删除且非空类别，按 count desc/name asc，不读正文 |
| 检索 | `list_narratives` | `limit?: number`、`offset?: number` | `NarrativeSummary[]`；默认 50/0，limit 1–200，最近更新在前，不重建叙事 |
| 检索 | `search_hybrid` | `input: HybridSearchInput`（`query`、`limit?`、`mode?`、`category?`、`tags?`、`updatedAfter?`、`updatedBefore?`） | `HybridSearchResult { query, mode, count, degraded, degradedReason, hits[] }`；`limit` 缺省 20、1–100（越界 `validation_error(field=limit)`，不 clamp），`mode` 缺省 `hybrid`（`hybrid`/`fts`/`vector`，非法值透传 `validation_error(field=mode)`），时间戳非法 → `validation_error(field=updatedAfter/updatedBefore)`，窗口颠倒 → `validation_error(field=updated_before)`；调用核心公开 `search_hybrid`（含记忆事件记录），不做二次排序 |
| 检索 | `semantic_entity_search` | `input: EntitySearchInput`（`query`、`kind`、`limit?`） | `EntitySearchResult { query, kind, providerId, model, dimensions, total, hits[] }`；`kind` = `category`/`tag`/`narrative`（核心校验），`limit` 缺省 10、1–100（越界 `validation_error(field=limit)`）；无可用嵌入 → `embedding_unavailable`，空白 query → `invalid_query` |
| 检索 | `get_item` | `id: string` | `LibraryItem \| null`（非法 UUID → `validation_error`，不存在 → null） |
| 任务 | `list_jobs` | `status?: string`、`limit?: number` | `BackgroundJob[]`（默认 50，上限 200） |
| 任务 | `job_counts` | — | `JobCounts` |
| 任务 | `cancel_job` / `retry_job` | `jobId: string` | `BackgroundJob` |
| 任务 | `delete_job` | `jobId: string` | `DeleteJobResult { jobId }`；从队列删除单条任务记录并级联清理 `pipeline_runs`/`pipeline_stage_runs`/`pipeline_logs`，不影响条目库与记忆；非法 id → `validation_error(field=job_id)`，未知 id → `job_not_found` |
| 任务 | `clear_jobs` | — | `ClearJobsResult { clearedCount }`；清空全部状态的任务记录并级联清理流水线执行/日志表，不影响条目库与记忆 |
| 任务 | `get_job_details` | `jobId: string` | `JobDetails`；非流水线 `pipeline=null`，含阶段结果/错误/最新日志；每个 `PipelineStageRunDetails` 必填 `stageName: string`（内建 definitions 的正式中文名，未知历史 id 为「未命名工序」），`stageId` 保留；非法 id/未知 id 透传 validation_error/job_not_found |
| 任务 | `narratives_for_item` | `itemId: string` | `NarrativeSummary[]`（最近更新在前；非法 id → validation_error，未知条目空数组） |
| 条目 | `relations_for_item` | `itemId: string` | `ItemRelationSummary[] { relationId, otherItemId, otherTitle, kind, score, sharedCategory, sharedTags, semanticSimilarity }`；按 `score DESC, otherItemId ASC`，`otherTitle` 是对端当前标题（缺失/已软删除 → null），共享字段取自 `evidence`；一次快照只读，不写库/不跑流水线/不调模型；非法 id → validation_error，未知条目空数组 |
| 条目 | `delete_item` | `itemId: string` | `DeleteItemResult { itemId }`；软删除并清理关系/agent 叙事成员；未知/已删 → item_not_found，非法 id → validation_error |
| 条目 | `reanalyze_item` | `itemId: string` | `ReanalyzeItemResult { item, jobId, jobType, alreadyActive }`；按条目类型触发重新分析：文件夹入队 `analyze_folder`（磁盘未变亦补跑嵌入与流水线）、文件入队 `parse_document`（重解析并在提交时原子推进修订号）、文本/URL/密码描述入队 `embed_document` + `process_pipeline`；已有活跃任务时复用并置 `alreadyActive=true`；未知/已删 → `item_not_found`，非法 id → `validation_error`，legacy `secret` 级别 → `secret_not_supported` |
| 条目 | `update_item` | `input: UpdateItemInput`（`itemId`、`expectedRevision`、`title?`、`summary?`、`category?`、`tags?`、`cloudPolicy?`） | `LibraryItem`（写后读回）；只写出现的字段（缺省字段不清空），空 patch/非法 id → `validation_error`，过期 revision → `revision_conflict`（写前拒绝），缺失条目 → `item_not_found`；显式改过 `category`/`tags` 后，该条目的最新 revision 成为人工分类锁，流水线的 `semantic_classification` 以 `skipped` + `classification_locked` 跳过且不调用模型（锁从既有 `revisions` 推导，不升 schema） |
| 条目 | `update_secret` | `input: UpdateSecretInput`（`itemId`、`expectedRevision`、`description?`、`secret?`） | `LibraryItem`（写后读回，含 `hasSecret`）；改描述 = 新 document revision + 重建 chunks + 入队 embed/pipeline 且 revision +1，只换密钥 = 覆盖同一 `itemId` 的 `secrets` 行且**不** bump revision；两个字段都缺省 → `validation_error(field=patch)`，过期 revision → `revision_conflict`（写前拒绝），缺失/已软删条目 → `item_not_found` |
| 条目 | `reveal_secret` | `itemId: string` | `RevealSecretResult { secret }`；本地解密，**整条桥接链上唯一返回明文的入口**，不写库、不记行为事件、不调用模型；非法 id → `validation_error`，缺失/已软删 → `item_not_found`，无密钥 → `secret_store_error(reason=no_secret)`，解密/密钥失败 → `secret_store_error(reason=decrypt_failed/key_unavailable)` |
| 流水线 | `get_pipeline_settings` | — | `PipelineSettingsView`（settings + 按 ordinal 排列的工序 definitions） |
| 流水线 | `update_pipeline_settings` | `settings: PipelineSettings` | `PipelineSettingsView`；严格校验，失败不写旧设置 |
| 流水线 | `get_pipeline_model` | — | `PipelineModelSettings`（options + selected；selected 失效时为 null） |
| 流水线 | `update_pipeline_model` | `input: PipelineModelInput` | `PipelineModelSettings`；两个空值清除，半空/未知 provider/model 透传 validation_error |
| Agent | `agent_ask` | `input: AgentAskInput`（`question`、`sessionId?`、`confirmedTools?`） | `AgentAskResult`（同步一次性回答）；`confirmedTools` 只接受 `info_capture` / `info_update` / `memory_upsert` / `memory_feedback`（未知名字、空名或原始数组超过 4 个 → `validation_error(field=confirmed_tools)`，重复项去重并 trim），缺省或空数组 = 只读 |
| Agent | `agent_start` | `input: AgentStartInput`（`question`、`sessionId?`、`mode?`、`limit?`、`confirmedTools?`、`searchContext?`） | `AgentRunStarted`（流式运行）；`confirmedTools` 与 `agent_ask` 同一白名单与错误规则，确认写工具后该次流式运行同样可用写工具；可选 `searchContext` 传入搜索页实时命中 ID（核心按 SQLite 校验后去重推荐）；自动写入/更新 `search_history(kind='agent')`，并在流式事件与持久化消息中携带可选 `presentation`（语义 v2） |
| Agent | `agent_events` | `runId: string`、`cursor: number` | `AgentRunPage`（游标拉取 `AgentStreamEvent`，含 `text` / `tool` / `presentation` 事件） |
| Agent | `agent_cancel` | `runId: string` | `AgentCancelResult` |
| Agent | `list_agent_sessions` | `limit?: number`、`offset?: number` | `AgentSessionList`（默认 30，上限 100） |
| Agent | `get_agent_session` | `sessionId: string` | `AgentSessionDetail`（每条助手消息可含已持久化的 `presentation`） |
| 搜索历史 | `list_search_history` | `query?: string`、`limit?: number`、`offset?: number` | `SearchHistoryPage { entries, total }`；置顶优先、按 `updatedAt DESC` 排序，支持子串过滤；`limit` 缺省 50、1–200 |
| 搜索历史 | `record_search_history` | `input: RecordSearchHistoryInput`（`query`、`searchMode?`、`filters?`、`clickedItemId?`、`resultCount?`） | `SearchHistoryEntry`（`kind='instant_click'`）；10 分钟内同查询去重合并，空白查询 → `validation_error` |
| 搜索历史 | `pin_search_history` | `input: PinSearchHistoryInput`（`id`、`pinned`） | `SearchHistoryEntry`；切换置顶状态，未知 id → `not_found` |
| 搜索历史 | `delete_search_history` | `id: string` | `DeleteSearchHistoryResult { deletedId }`；删除单条历史并级联清理其独占的 `agent_sessions`，不触碰条目库与记忆 |
| 搜索历史 | `clear_search_history` | `input?: ClearSearchHistoryInput`（`includePinned`） | `ClearSearchHistoryResult { clearedCount }`；清空搜索历史并级联清理独占会话，不影响条目库与持久记忆 |
| 记忆 | `get_memory_settings` | — | `MemorySettingsView { demandCollectionEnabled, storeQueryText, sessionPreferenceCandidates, settingsRevision, defaults }`；只投影五个可编辑字段，保留期 / 哈希 / 权限 epoch 留在核心，读取不写库 |
| 记忆 | `update_memory_settings` | `input: MemorySettingsInput`（三个字段都可选） | `MemorySettingsView`（写后读回）；缺省字段保持原值，三个字段全缺省 → `validation_error(field=settings)` 且不写任何设置，每次接受写入 bump `settingsRevision` |
| 记忆 | `memory_request_confirmation` | `input: MemoryConfirmationInput`（`operation`、`targetId?`、`expectedRevision?`） | `MemoryConfirmationResult { token, operation }`；`operation` 只允许既有确认白名单（未知 → `validation_error(field=operation)`），audience 固定 `local`，令牌只返回一次且不进日志 / 错误 details / 审计，`Debug` 打 `[redacted]` |
| 记忆 | `memory_clear_behavior_history` | `input: MemoryClearBehaviorHistoryInput`（`confirmationToken`） | `MemoryClearBehaviorHistoryResult { clearedEvents, clearedDerivedDemands, keptEntries, occurredAt }`；单事务先消费一次性令牌再删事件与派生 demand，用户条目保留且不写抑制；令牌已用 / 过期 / 未知 → `memory_confirmation_required`，空令牌 → `validation_error` |
| 记忆 | `memory_find` | `limit?: number`、`cursor?: string` | `MemoryEntryPage { entries, count, limit, cursor }`；`limit` 缺省 20、1–100（越界 `validation_error(field=limit)`），audience `local`，`cursor` 为不透明服务端游标（失效 → `memory_cursor_expired`）；条目只含 12 个展示字段，正文 / subject / 哈希 / 路径不出核心 |
| 记忆 | `memory_read` | `reference: string`、`offset?: number` | `MemoryEntryDetail { entry, content, current, nextOffset }`；`reference` 是条目列表里的 `ref`，`content` 是从 `offset`（缺省 0）开始的一页正文（记忆层默认 2000 字/页），`nextOffset` 非 null 时带上它再读下一页、为 null 表示正文读完；`current=false` 表示指向保留的历史版本；非法 / 过期引用 → `memory_invalid_ref`，内容变更 → `memory_source_changed`，遗忘条目 → `memory_not_found`，读取不写库 |
| 记忆 | `memory_feedback` | `input: MemoryFeedbackInput`（`entryId`、`action`、`expectedRevision`） | `MemoryEntrySummary`（更新后的条目摘要）；`action` = `confirm`/`reject`/`pin`/`unpin`（未知 → `validation_error(field=action)`），过期版本 → `memory_revision_conflict`（写前拒绝），未知条目 → `memory_not_found`，遗忘后 → `memory_suppressed` |
| 模型 | `get_model_settings` | — | `ModelSettings`；每个 provider 必填 `reasoningEffort: string`（`auto/low/medium/high/max`）与 `visionEnabled: boolean`（缺省 `true`） |
| 模型 | `save_model_providers` | `settings: ModelProvidersPatch`（provider 含可选 `reasoningEffort`、`visionEnabled`） | `ModelSettings`；旧客户端省略字段时按 provider id 继承已存配置，新 provider 默认 `auto` / `visionEnabled = true` |
| 模型 | `update_model_provider_key` | `settings: ModelProviderKeyInput` | `ModelSettings`（密钥只写） |
| 模型 | `list_models` | `input: ModelListInput` | `ModelList`（草稿密钥只进入请求） |
| 模型 | `test_model` | `input: ModelProbeInput`（含可选 `reasoningEffort`） | `ModelProbe`；使用草稿思考强度，缺省沿用所选/活动 provider；`list_models` 不接收该字段 |
| 存储 | `get_storage_settings` | — | `StorageSettings` |
| 存储 | `update_storage_settings` | `dataDir: string` | `StorageSettings`（写 `bootstrap.json`，不迁移旧库，重启生效） |
| 解析 | `get_parsing_settings` / `update_parsing_settings` | `settings: ParsingSettings` | `ParsingSettings` |
| 解析 | `parsing_status` | — | `ParsingStatus` |
| whisper | `get_whisper_model_status` | — | `WhisperModelStatus`（不含模型路径/密钥） |
| whisper | `download_whisper_model` | `profileId: string` | `WhisperModelStatus`（固定 URL + SHA1 + 临时文件 + 原子改名，可取消/续传） |
| whisper | `cancel_whisper_model_download` | — | `WhisperDownloadCancelResult` |
| whisper | `whisper_model_download_progress` | — | `WhisperDownloadProgress` |
| whisper | `import_whisper_model` / `set_whisper_model_path` | `path: string` | `WhisperModelStatus` |
| 向量 | `get_embedding_page` | — | `EmbeddingPage`（embedding 设置含 `device` + 3 个内置模型目录/安装状态 + typed 向量状态 + `runtime` 运行设备/回退原因）；不触发下载、重建或模型加载 |
| 向量 | `save_embedding_settings` | `input: EmbeddingSettingsInput`（`device?` 可选） | `EmbeddingPage`；只保存 `embedding`，不重建；内置模型必须已安装，维度由目录固定 |
| 向量 | `download_embedding_model` | `modelId: string` | `EmbeddingModelsStatus`；固定目录 id、三源回退、Range 续传、SHA-256 校验、`.part` 原子改名；阻塞到完成 |
| 向量 | `cancel_embedding_model_download` | — | `EmbeddingDownloadCancelResult`；下一次仍可续传 |
| 向量 | `embedding_model_download_progress` | — | `EmbeddingDownloadProgress`（active/modelId/字节/当前文件/文件计数） |
| 向量 | `delete_embedding_model` | `modelId: string` | `EmbeddingModelsStatus`；使用中的模型拒绝删除 |
| 向量 | `verify_embedding_model` | `modelId: string` | `boolean`；逐个文件重算 SHA-256，不一致返回 false |
| 向量 | `get_vector_status` | — | `EmbeddingVectorStatus`（generation/indexGeneration/provider/model/dimensions/status/chunkCount/expectedChunkCount/pendingChunks/usable/providerAvailable/lastError） |
| 向量 | `rebuild_vector_index` | — | `EmbeddingVectorStatus`；全量重建，阻塞，失败透传核心错误 |
| 向量 | `get_vector_rebuild_progress` | — | `EmbeddingRebuildProgress`（active/completedChunks/totalChunks）；重建期间轮询，不持久化 |
| 监控 | `get_watch_settings` | — | `WatchSettings`（外部变动监控范围、电源策略、低电量阈值、防抖窗口、AI 流水线自动门控与附加忽略规则） |
| 监控 | `update_watch_settings` | `settings: WatchSettings` | `WatchSettings`（校验并持久化到 `app_metadata["watch_settings"]`，热生效至运行中的 `WatchService`） |
| 监控 | `get_watch_status` | — | `WatchRuntimeStatus`（实时电源档位 `ac/battery/eco_saver`、OS 监听句柄数及各态监控目标计数） |
| 监控 | `set_item_watch_mode` | `input: SetItemWatchModeInput`（`itemId`、`watchMode`: `inherit`/`enabled`/`disabled`） | `LibraryItem`（写后读回，含最新 `watchStatus`，热刷新 OS 监听根） |
| 监控 | `reconcile_watched_now` | — | `WatchReconcileResult`（显式对全部已启用外部文件/文件夹执行立即对账，绕过省电延后，返回检查/入队/跳过/缺失/云端占位统计） |
| 窗口 | `pick_files` | — | `string[]`（用户显式选择） |
| 窗口 | `pick_folder` | — | `string \| null`（Windows 原生文件夹选择器） |
| 窗口 | `open_main_window` | — | `void` |
| 窗口 | `hide_quick_search` | — | `void`（隐藏全局快速搜索浮窗并通知前端清理敏感状态） |
| 窗口 | `resize_quick_search` | `height: number` | `void`（按屏幕工作区上限钳制并更新浮窗逻辑高度，锁定顶部锚点不偏移） |
| 窗口 | `handoff_quick_search_to_main` | `input: QuickSearchHandoff` | `void`（隐藏浮窗、唤起主窗口并透传查询/会话/条目上下文） |
| 窗口 | `get_quick_search_settings` | — | `QuickSearchSettings`（快捷键开关、组合键、失焦隐藏与 OS 注册/冲突状态） |
| 窗口 | `update_quick_search_settings` | `input: QuickSearchSettingsInput` | `QuickSearchSettings`（校验、原子重绑全局热键并写入桌面壳配置 `quick-search.json`） |
| 窗口 | `get_autostart_settings` | — | `AutostartSettings`（开机自动启动偏好与系统注册表注册状态） |
| 窗口 | `update_autostart_settings` | `input: AutostartSettingsInput`（`enabled: boolean`） | `AutostartSettings`（更新并持久化开机自动启动设置，同步 `HKCU\...\Run` 启动项） |

## 4. 生成类型

- 生成命令（仓库根）：`cargo run -p inflow-core --bin export`，默认写入 `desktop/src/bridge/generated/`；也可传目标目录，导出验收用例会比对 checked-in 产物与重新生成结果一致。
- `desktop/src/bridge/types.ts` 只做 `export * from "./generated"` 并保留纯界面常量；数据字段必须先改 `inflow-core::dto`/`inflow-domain` 再重新生成，不得手改 generated。
- 当前 **147 个生成文件**（146 个类型 + `index.ts`）覆盖收入（含密码收入 `CaptureSecretInput`/`CaptureSecretResult` 与密码纠错 `UpdateSecretInput`、明文结果 `RevealSecretResult`、文件夹原址分析 `FolderSnapshotView`/`FolderEntryPageDto` 等）、分类/检索、混合检索（`HybridSearchInput`/`HybridSearchHit`/`HybridSearchResult`，命中含 `format`/`sourceKind`/`sourceUrl`/`hasSecret`/`ftsRank`/`vectorRank`/`vectorSimilarity`/`assetPreview`/`snapshotPreview`/`modelSummary`）、实体语义检索（`EntitySearchInput`/`EntitySearchHit`/`EntitySearchResult`）、受控资产与 3D 快照预览（`AssetPreviewMeta`、`SnapshotPreviewMeta`、`Model3dSummary`）、左侧搜索历史（`SearchHistoryKind`/`SearchHistoryFilters`/`SearchHistoryEntry`/`SearchHistoryPage`/`RecordSearchHistoryInput`/`PinSearchHistoryInput`/`DeleteSearchHistoryResult`/`ClearSearchHistoryInput`/`ClearSearchHistoryResult`）、条目纠错与重分析（`UpdateItemInput`、`ReanalyzeItemResult`）、任务（含 `DeleteJobResult`、`ClearJobsResult`）与叙事、流水线设置/阶段结果/日志/JobDetails、Agent（含 `AgentSearchContext` 与可选 `presentation` 载荷）、模型设置/密钥补丁、存储/解析设置（`ParsingSettings` 含 3D 模型快照三项设置、`ParsingStatus` 含 `model3d` 引擎状态）、whisper 模型状态、向量检索、记忆闭环以及外部变动监控与节能（`PowerProfile`、`WatchPowerMode`、`WatchAutoPipelineMode`、`WatchSettings`、`ItemWatchStatus`、`WatchRuntimeStatus`、`SetItemWatchModeInput`、`WatchReconcileResult`，`LibraryItem` 新增可选 `watchStatus`）。

## 4.1 受控本机资产预览协议（`inflow-asset://`）

- 桌面壳在 `desktop/src-tauri/src/asset_protocol.rs` 注册异步自定义协议，提供三条受控只读路由（Windows WebView2 映射为 `http://inflow-asset.localhost/...`）：
  - `inflow-asset://localhost/<itemId>/<assetId>[?thumb=1]`：原始条目资产（`IwCore::resolve_local_asset`）；
  - `inflow-asset://localhost/folder/<itemId>/<entryId>[?thumb=1]`：文件夹条目代表性预览（`IwCore::resolve_folder_entry_asset`）；
  - `inflow-asset://localhost/snapshot/<itemId>/<snapshotId>[?thumb=1]`：解析派生的 3D 模型视觉快照（`IwCore::resolve_item_snapshot`，数据来自 schema v9 `item_snapshots` 与 `ObjectStore`）。
- 上述路由均只接受合法 UUID 对，校验条目存在且未软删除、资产/快照归属该条目、存储键合法，并执行 MIME 白名单（静态图片 `png/jpeg/webp/gif/bmp/avif`、音视频 `mp3/wav/ogg/flac/m4a/mp4/webm/mov` 与 `application/pdf`；快照路由仅放行静态栅格图片；**明确拒绝** `image/svg+xml`、`text/html` 与脚本 MIME，并附 `X-Content-Type-Options: nosniff`）。
- `?thumb=1` 对图片与 3D 快照均返回经 `IwCore::read_asset_thumbnail` 生成并原子缓存于 `<data>/cache/thumbs/<sha256>.jpg` 的 480px JPEG 缩略图（按内容魔数探测无扩展名对象库文件）；音视频与 PDF 支持 HTTP `Range` 请求返回 `206 Partial Content`。
- `tauri.conf.json` 的 CSP 仅对 `img-src` / `media-src` 放行 `inflow-asset: http://inflow-asset.localhost` 与 `blob:`；Agent 推荐通过 `PresentationHost`（语义 v2）原生 React 组件呈现，不再使用前端 `iframe` 沙箱小部件。

## 5. 错误映射

- Rust 侧错误统一为 `IwError { code, message, details }`（`crates/inflow-domain/src/error.rs`），Tauri 原样序列化给前端。
- 前端 `TauriDesktopBridge.mapInvokeError`：有非空 `code` 时**原样保留**稳定码（如 `validation_error`、`unsupported_operation`、`secret_not_supported`、`job_not_found`、`secret_store_error`），只 trim 消息；空 `code` 回退 `core_error`，非结构化异常回退 `core_unavailable`。
- `details` 一并挂到 `DesktopBridgeError.details`（原样、不改写）：`secret_store_error` 的 `{ reason }`（`no_secret` / `decrypt_failed` / `key_unavailable`）是界面给可读文案的依据；记忆命令的 `validation_error` 带 `{ field }`（`settings` / `limit` / `operation` / `target_id` / `action` / `confirmed_tools`），`memory_revision_conflict` 带 `{ entry_id, expected_revision, current_revision }`。错误消息与 `details` 都不得包含密钥明文、记忆条目正文或一次性令牌。
- 记忆闭环的稳定码原样透传：`memory_confirmation_required`（令牌缺失 / 已用 / 过期）、`memory_revision_conflict`（过期版本）、`memory_not_found`、`memory_suppressed`（遗忘后）、`memory_invalid_ref`（引用非法 / 版本不存在）、`memory_source_changed`（引用不再匹配存储版本）、`memory_cursor_expired` / `memory_scope_changed`（过期游标）、`memory_cloud_denied`（云端受众，桌面固定 `local`）。界面按这些码区分“重试 / 重新读取 / 需要重新确认”，不把它折回 `core_error`。
- 领域失败不伪造成功、不返回空列表/默认设置兜底；界面按稳定码展示可诊断错误。
- 稳定码全集与保留/排除理由见 [`../crates/inflow-domain/ERROR_CODES.md`](../crates/inflow-domain/ERROR_CODES.md)；权威运行时集合是 `ErrorCode::ALL`。

## 6. 安全与版本约束

- 秘密只写不读：model provider key 只在 `update_model_provider_key` 输入中出现，读取设置只返回配置状态。
- 密码保险箱：`reveal_secret` 是整条桥接链上唯一返回明文的命令（明文不进 URL / `localStorage` / console / 日志 / 错误）；`LibraryItem` 只暴露 `hasSecret`，列表、检索命中、任务详情与 Agent 工具只看到描述。`UpdateSecretInput` / `RevealSecretResult` 的 `Debug` 都把密钥打成 `[redacted]`，`CaptureSecretInput` 同样。
- 记忆闭环：`memory_request_confirmation` 是唯一签发一次性令牌的命令，`memory_clear_behavior_history` 消费它；令牌只存哈希、只在返回值出现一次，不进日志 / 错误 details / 审计，两个承载令牌的 DTO（`MemoryConfirmationResult` / `MemoryClearBehaviorHistoryInput`）的 `Debug` 都打 `[redacted]`。`memory_find` 的列表投影不含条目正文、subject、内容哈希或任何路径；正文只经 `memory_read` 返回。Mock 的条目正文与令牌同样只在实例内存，不落 `localStorage`。
- 文件能力只处理用户显式选择的路径；不开放任意路径扫描。
- 模型不打包、不内置大文件；下载失败/取消不留下半个文件。
- M7/M8 之前的命名管道、令牌、连接文件字段已全部失效（旧 IPC 契约已删除）；不要按旧字段新增桌面实现。

## 7. Windows 打包与运行时资源（M8 T2）

- **构建入口**：仓库根 `build.bat`（默认 `full`：NSIS/MSI + 便携 zip；`installer` 只构建安装包，`portable` 只重打便携包），或 `run.bat build`（只构建 NSIS/MSI），或 `desktop/` 下 `npm run tauri build`（等价 `npm run tauri:build`）。`bundle.beforeBuildCommand` 先做前端构建，再运行 `scripts/prepare-tauri-bundle.ps1` 暂存真实原生输入；脚本从不创建空文件/占位二进制。
- **bundle 配置**（`desktop/src-tauri/tauri.conf.json`）：
  - `externalBin = ["binaries/inflow", "binaries/whisper-cli"]`；Tauri 要求源文件名带 `-<target-triple>` 后缀（本机 `x86_64-pc-windows-msvc`），安装后成为安装根 `inflow.exe`（CLI/MCP）与 `whisper-cli.exe`（ASR sidecar）。
  - `resources = { "binaries/pdfium.dll": "pdfium.dll", "binaries/DirectML.dll": "DirectML.dll" }`；安装后位于资源目录（Windows 安装根）。`DirectML.dll` 必须是 1.15+（ONNX Runtime DirectML 构建的运行时），由 `prepare-tauri-bundle.ps1` 从 ort 构建缓存/参数暂存并校验版本；Windows 自带的 1.8 不满足。
  - `targets = ["nsis", "msi"]`；`windows.webviewInstallMode = downloadBootstrapper(silent)`；`windows.nsis.installMode = currentUser`（安装无需管理员权限；干净机首次安装 WebView2 需联网）；`windows.nsis.installerIcon` / `uninstallerIcon = icons/icon.ico`（安装包与卸载程序使用应用图标，而不是 NSIS 默认图标）。
  - 安装包文件名：`inflow_0.1.0_x64-setup.exe`、`inflow_0.1.0_x64_en-US.msi`。
- **主程序文件名**：实际为 Cargo bin `inflow-desktop.exe`，不是方案 §16.2 的 `inflow.exe`。Windows 文件名大小写不敏感，`inflow.exe` 会与 CLI sidecar `inflow.exe` 在同一安装目录冲突（实测 WiX `light.exe` ICE30：同一目标文件由两个 component 安装）；因此没有设置 `mainBinaryName`。产品名（`productName`）/快捷方式/卸载项仍为 `inflow`（ASCII，避免中文安装路径与批处理编码问题；窗口标题与界面显示「信息流」）。
- **运行时路径**（`desktop/src-tauri/src/lib.rs`）：`setup` 在打开核心前，用 `resource_dir()` 优先、exe 目录兜底，仅在文件真实存在且环境变量未设置时导出 `IW_PDFIUM_DLL` / `INFOWORLD_WHISPER_CLI`。缺少可选 `whisper-cli` 时不设置变量，ASR 按 `transcription_unavailable` 报告，不影响应用启动；生产 release 构建不读取 Python/开发目录（`inflow-parsing` 的 dev 回退只在 `debug_assertions` 下存在）。
- **DirectML 例外**：`DirectML.dll` 是静态链接的 ONNX Runtime 的加载期导入，进程启动时就要解析，不能像 pdfium 那样在 `setup` 里改环境变量。安装包必须把它放在 exe 同目录（Windows 的 `resource_dir()` 就是 exe 目录）；开发/测试机没有 1.15+ DLL 时核心自动回退 CPU，并在设置页 `runtime.fallbackReason` 显示原因。
- **开发/测试**：`build.rs` 在非 release 且打包输入未暂存时，对 Tauri 构建脚本隐去 `bundle.externalBin/resources`（仅 dev/test 语义），使干净 checkout 的 `cargo test`/`cargo build` 不依赖安装包资源；release 构建始终严格校验真实输入。
- **真实构建证据（2026-11-29，本机）**：
  - `npm run tauri build` 真实结果：**失败**——缺真实 `whisper-cli.exe`，`prepare-tauri-bundle.ps1` 明确报缺口并拒绝生成占位（日志 `target/m8-t2-plain-build-2.log`）。
  - 用 `IW_ALLOW_MISSING_WHISPER=1` + `--config src-tauri/target/tauri-bundle-without-whisper.json` 生成**诊断用**安装包（不含 ASR，不能作发布版）：NSIS 10,366,709 B / sha256 `dbfc393d…f01175`；MSI 13,815,808 B / sha256 `5501c49f…1a679ae5`。
  - 包内文件（MSI File 表与静默安装目录一致）：`inflow-desktop.exe` 9,858,048 B、`inflow.exe` 12,415,488 B、`pdfium.dll` 7,835,648 B、`uninstall.exe`。
  - `pdfium.dll` 来源：仓库本机 `.venv` 的 `pypdfium2_raw/pdfium.dll`（pypdfium2 5.15.2；PDFium 159.0.8149.0；PE 0x8664 x64；sha256 `42d87f68…3142b29`）。许可证：Chromium PDFium **BSD-3-Clause**，pypdfium2 wrapper **BSD-3-Clause + Apache-2.0**；许可证文本见 `.venv/Lib/site-packages/pypdfium2-5.15.2.dist-info/licenses/BUILD_LICENSES/pdfium.txt`（安装包当前未附许可证文本）。
  - 安装后 `inflow.exe` 实测：`--version` 0.1.0；对 25 页中文 PDF 执行 `add → process → list`，parse/embed 任务 `succeeded`，抽取全文正确（验证包内 `pdfium.dll` 落点与 x64 架构有效）。
  - `pdfium.dll` 的 `IW_PDFIUM_DLL`/resource 解析与 bundle 输入顺序由 `resource_tests`（桌面 Rust）覆盖。
- **M8 T3 验收补充（2026-11-29）**：
  - 安装路径验证通过：NSIS 静默安装到中文+空格路径 exit 0，CLI 冒烟（add-text→process→list→search）通过；安装路径 GUI 在隔离 `INFOWORLD_DATA_DIR`/`WEBVIEW2_USER_DATA_FOLDER` + `--disable-gpu` 下启动/建库/退出正常。
  - 卸载/数据保留闭环通过（C 盘 `%LOCALAPPDATA%`、非管理员）：静默卸载 exit 0、文件与注册表全清、数据目录保留、重装后旧数据可读。
  - 本机 `E:\Project\InfoWorld\` 工作区内安装后卸载器报 "Error writing temporary file"（exit 2）系本机工作区目录的沙箱中介/特有 ACL 所致（同包在 C 盘、`E:\`、`E:\Project\` 均正常），不是安装包缺陷；不要把工作区目录当验收安装位置。
- **未验证/阻塞**：
  - 本机默认 WebView2 profile 创建失败（`0x800700AA`/`0x8000FFFF`）仍需隔离环境绕过；干净 Win11 首启（含 WebView2 bootstrapper 下载安装）未验证。
  - 无真实 whisper-cli + ggml 模型：ASR 未随包交付、未做真实转写。
  - 无代码签名证书：安装包未签名，SmartScreen/企业分发未验收。
  - `DirectML.dll` 资源 staging 已实现（版本校验、`tmp.*` 缓存排除），但未实际重跑 `npm run tauri build`/安装器验证；GPU 推理只在开发测试机（DirectML 1.15.4）实测，安装后的 GPU 链路未验收。
  - MSI 为 per-machine，非管理员会话 `msiexec /qn` 返回 1925；管理员实装未验证（NSIS currentUser 是无需管理员的主推形态）。
  - WebView2 离线分发（`offlineInstaller`）、自动更新不在 M8 范围。

- 流水线日志/结果不包含正文、完整 prompt、API Key、绝对路径或原始 provider 异常；`PipelineStageRunDetails.durationMs` 为 `number | null`，`stageName` 为 `string`，任务详情读取不产生副作用。OpenAI 兼容/OpenCode Go 的非 `auto` 思考强度写为 `reasoning_effort`，Ollama 写为 `think`，`auto` 不发送对应键。

## 变更记录

- 2026-12-12（开机自动启动与设置页优化）：command 增至 **94 = 84 数据 + 10 纯窗口**（新增 `commands/window.rs` 的 `get_autostart_settings` 与 `update_autostart_settings(input: AutostartSettingsInput)`，配置存 `<app_config_dir>/autostart.json` 默认开启并同步 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，开机启动命令附带 `--autostart` 参数使主窗口保持隐藏、仅驻留系统托盘与桌面悬浮球）；前端设置对话框将「数据存储 / 解析引擎 / 向量检索」合并为「数据与引擎」页签，新增「常规」页签承载开机自动启动，并修复左侧页签栏溢出时无法垂直滚动的问题。

- 2026-12-10（任务中心单条删除与全部清空）：command 增至 **92 = 84 数据 + 8 纯窗口**（新增 `commands/jobs.rs` 的 `delete_job(jobId: string) -> DeleteJobResult` 与 `clear_jobs() -> ClearJobsResult`），`desktop/src/bridge/generated/` 增至 **147 文件 = 146 类型 + index**（新增 `DeleteJobResult.ts`、`ClearJobsResult.ts`）。支持删除/清空全部六种状态（`queued`/`running`/`retry_wait`/`succeeded`/`failed`/`cancelled`）的后台任务，由 SQLite `ON DELETE CASCADE` 自动级联清理 `pipeline_runs`/`pipeline_stage_runs`/`pipeline_logs`，不触碰条目库与记忆；在途 handler 提交前复核任务是否存在并在缺失时安全中止。涉及 `crates/inflow-jobs/src/{repository,queue}.rs`、`crates/inflow-jobs/tests/queue.rs`、`crates/inflow-core/src/{admin,desktop,dto,export}.rs`、`crates/inflow-core/tests/desktop.rs`、`desktop/src-tauri/{src/{lib,commands/jobs}.rs,tests/no_legacy_core.rs}`、`desktop/src/{bridge/**,hooks/useJobs.*,components/{TaskCenter.*,task-center/TaskGroupCard.tsx},app/App.tsx,styles/task-center.css,test/bridgeStub.ts}`、`docs/{desktop-contract.md,modules/{rust-jobs,rust-core,desktop-tauri,desktop-ui}.md}`；验证：`cargo fmt --all --check` 与 `desktop/src-tauri` `cargo fmt --check` 通过，`inflow-jobs`/`inflow-core` 及 `desktop/src-tauri` `cargo clippy --all-targets --locked -- -D warnings` 均 0 警告，`inflow-jobs` **74 passed / 0 failed**、`inflow-core` `--lib export` **2 passed**、`--test export_contract` **1 passed**、`--test desktop` **27 passed**、`desktop/src-tauri` **53 passed / 0 failed**（lib 44 + `no_legacy_core` 9）、前端 `npm test` **41 文件 / 469 passed / 0 failed**、`npm run typecheck` 与 `npm run build` exit 0；真实 Windows WebView2 中对运行中 worker 触发删除/清空交互待实机验收。

- 2026-12-09（模型思考强度与阶段正式中文名）：command 数量保持 **90 = 82 数据 + 8 纯窗口**，generated 保持 **145 文件 = 144 类型 + index**。`ModelProviderSettings.reasoningEffort: string` 必填，`ModelProviderInput.reasoningEffort?: string` 与 `ModelProbeInput.reasoningEffort?: string` 可选；保存按 provider id 继承旧客户端缺省值，连接测试使用草稿档位，OpenAI 兼容/OpenCode Go 发送 `reasoning_effort`、Ollama 发送 `think`，`auto` 不写键。`PipelineStageRunDetails.stageName: string` 必填，由 core 按内建 definitions 投影正式中文名，未知历史 id 为「未命名工序」。涉及 `crates/iw-{rag,core,pipeline}`、`desktop/src/{bridge/generated/**,components/**,hooks/**,lib/**}`；验证：`inflow-rag` **252 passed**、core RAG **19 passed**、`inflow-pipeline` **165 passed**、core pipeline **13 passed**、export **2 passed**、前端 **41 files / 464 tests passed** + typecheck/build；真实远端工具调用已通过 CLI/MCP 验收，WebView 未验证。

- 2026-12-08（外部文件与文件夹实时监控及节能引擎）：command 增至 **89 = 81 数据 + 8 纯窗口**（新增 `commands/watch.rs` 5 条数据命令：`get_watch_settings`、`update_watch_settings`、`get_watch_status`、`set_item_watch_mode`、`reconcile_watched_now`），`desktop/src/bridge/generated/` 升至 **144 文件 = 143 类型 + index**。
  - 新增 8 个生成类型：`PowerProfile`、`WatchPowerMode`、`WatchAutoPipelineMode`、`WatchSettings`、`ItemWatchStatus`、`WatchRuntimeStatus`、`SetItemWatchModeInput`、`WatchReconcileResult`；`LibraryItem` 新增可选批量水合投影 `watchStatus?: ItemWatchStatus`。
  - SQLite schema 升至 **v10**（新增 `watch_targets` 表及零磁盘 I/O v9→v10 回填迁移）；`inflow-jobs` 新增 `WorkerWakeup` 事件唤醒与 `JobExecutionHook`（消除 500ms 空闲轮询）；`inflow-core::watch` 落地 `notify 8` 句柄合并、L1–L4 五级节能漏斗、动态加载 `powrprof.dll` 原生电源事件回调（零 `USER32`/`GDI32` 静态依赖）、Win32 EcoQoS 与前台交互让路；前端新增第 9 设置分区「监控与节能」与条目详情单条监控状态/开关。
  - 涉及 `Cargo.toml`、`crates/inflow-domain/src/limits.rs`、`crates/inflow-storage/src/{schema,db,watch,lib}.rs`、`crates/inflow-jobs/src/{repository,queue,worker,lib}.rs`、`crates/inflow-parsing/src/{handler,folder,lib}.rs`、`crates/inflow-core/{Cargo.toml,src/{watch/**,dto,core,folder,asset_preview,admin,memory,rag,desktop,export,lib}.rs,tests/watch.rs}`、`desktop/src-tauri/{src/{lib,commands/{watch,mod}}.rs,tests/no_legacy_core.rs}`、`desktop/src/{bridge/**,hooks/useWatchSettings.ts,components/{settings/WatchSettingsSection.*,SettingsDialog.*,ItemDetail.*,library-workspace/ItemDetailPanel.tsx},styles/{settings-dialog,detail}.css,test/bridgeStub.ts}`、`docs/external-watch-design.md`；验证：36 个改动 `.rs` 文件 `rustfmt --edition 2021 --check` 通过、`inflow-domain` / `inflow-storage` / `inflow-jobs` / `inflow-parsing` / `desktop/src-tauri` `cargo clippy --all-targets -- -D warnings` 0 警告、`inflow-domain` **146 passed**、`inflow-storage` **225 passed**、`inflow-jobs` **72 passed**、`inflow-parsing` 纯 Rust 套件 **237 passed**、`inflow-core` 监控/导出/契约回归 **27 passed / 1 ignored**（含真实文件系统实时监控集成测试 `tests/watch.rs` 6/6）、`desktop/src-tauri` **44 passed**（lib 36 + `no_legacy_core` 8）、前端 `npm run typecheck` + `npm test` **39 文件 / 427 passed**（含 `commandContract.test.ts` 89 命令校验）+ `npm run build` 通过；真实 Windows 电池/省电模式与休眠唤醒硬件切换待实机验收。

- 2026-12-08（3D 模型解析与视觉快照）：不新增 Tauri command（保持 **84 = 76 数据 + 8 纯窗口**），`inflow-asset://` 受控协议新增 `/snapshot/<itemId>/<snapshotId>[?thumb=1]` 路由（§4.1），`desktop/src/bridge/generated/` 升至 **136 文件 = 135 类型 + index**。
  - 新增 DTO `SnapshotPreviewMeta`、`Model3dSummary`；`ItemType` / `ItemFormat` 新增 `model_3d`；`LibraryItem` 新增可选 `snapshotPreview`/`snapshots`/`modelSummary`；`HybridSearchHit` 新增可选 `snapshotPreview`/`modelSummary`；`ParsingSettings` 新增 `modelRenderer`/`modelSnapshotSize`/`modelSnapshotViews`；`ParsingStatus` 新增 `model3d` 引擎状态；`AssetPreviewMeta.previewKind` 新增 `"model3d"`。
  - SQLite schema 升至 v9（新增 `item_snapshots` 表及 v8→v9 幂等迁移）；`inflow-parsing` 新增全纯 Safe Rust 3D 解析与 CPU 软件光栅化视觉快照插件 `builtin.model_3d/1`（`.fbx`/`.glb`/`.gltf`/`.obj`/`.stl`/`.3mf`）。
  - 涉及 `crates/inflow-domain/src/{enums,error,ids,limits}.rs`、`crates/inflow-storage/src/{schema,db,snapshots,lib}.rs`、`crates/inflow-parsing/src/{model3d/**,contracts,engines,registry,classification,folder,settings,builtin,handler,lib}.rs`、`crates/inflow-core/src/{dto,asset_preview,core,desktop,presentation,export}.rs`、`desktop/src-tauri/src/asset_protocol.rs`、`desktop/src/bridge/generated/**`、`desktop/src/{bridge/{types,MockDesktopBridge}.ts,lib/{assetUrl,presentationTypes}.ts,components/{presenters/**,agent-presentation/PresentationHost.tsx,settings/ParsingSettingsSection.tsx},styles/search/{feed,viewer}.css}`；验证：`inflow-domain` 145 passed、`inflow-storage` 223 passed、`inflow-parsing` 纯 Rust 245 passed（含 `model3d` 12/12）、`inflow-core` 290 passed（含 `model3d_snapshot` 1/1、`wire_contract` 6/6、`export::tests` 2/2、`export_contract` 1/1；另 4 项为既有/沙箱 WinRT 失败）、`desktop/src-tauri` 43 passed（0 clippy 警告）、前端 `npm run typecheck` + `npm test` **38 文件 / 423 passed**（含 `commandContract.test.ts` 2/2）+ `npm run build` 通过。

- 2026-12-05（Search-First 改版）：command 增至 **70 = 68 数据 + 2 窗口**，generated 增至 **111 文件 = 110 类型 + index**，新增 `inflow-asset://` 受控本机资产预览协议（§4.1）。
  - 新增搜索历史 5 个 command（`commands/history.rs`）：`list_search_history`、`record_search_history`、`pin_search_history`、`delete_search_history`、`clear_search_history`，对应 schema v7 `search_history` 表（统一记录 `agent` 与 `instant_click`；10 分钟去重合并；删除/清空级联清理独占 `agent_sessions`，不影响条目库与持久记忆）。
  - `HybridSearchHit` 新增 `format`/`sourceKind`/`sourceUrl`/`hasSecret`/`ftsRank`/`vectorRank`/`vectorSimilarity`/`assetPreview`；`LibraryItem` 新增可选 `assetPreview: AssetPreviewMeta`；`AgentStartInput` 新增可选 `searchContext: AgentSearchContext`（传递当前实时命中 ID 列表与 `allowWidgets` 开关）；`AgentStreamEvent` / `AgentAskResult` / `AgentSessionMessage` 新增可选 `presentation`（Track A 结构化呈现 + Track B 沙箱即时视图）。
  - 涉及 `crates/inflow-storage/src/{schema,db,search_history,lib}.rs`、`crates/inflow-agent/src/{contracts,runs,engine,tools,service,history,lib}.rs`、`crates/inflow-core/src/{asset_preview,presentation,dto,core,wire,agent,desktop,export,lib}.rs`、`desktop/src-tauri/src/{asset_protocol,lib,commands/{history,mod}}.rs`、`desktop/src-tauri/tauri.conf.json`、`desktop/src/bridge/**`、`desktop/src/{app,components,hooks,lib,search-workspace.css}`；验证（Linux 离线）：`inflow-domain`/`inflow-storage`/`inflow-agent` 全绿、`inflow-core` `presentation`/`asset_preview`/`export`/`export_contract` 全绿、`desktop/src-tauri` `no_legacy_core`/`asset_protocol` 全绿、前端 Vitest **30 文件 / 376 passed**、`npm run typecheck` 与 `npm run build` 通过；真实 Windows WebView2、Windows ACL 与真实远端大模型工具调用待 Windows 实机验收。

- 2026-12-04（M5 T5.5a 审查修订）：流式写授权与正文翻页。`AgentRuntime::start` / `agent_start_wire` 增加 `confirmed_tools` 形参：确认写工具时同步构建**可写** service（provider 配置坏了照样让 start 失败），worker 用同一份授权；公开 `IwCore::agent_start` 签名与只读行为不变（传空集合），`desktop_agent_start` 把校验后的集合传下去，`agent_start` 的命令契约从「固定只读」改为「与 `agent_ask` 同一白名单、确认后可写」。`MemoryEntryDetail` 增加 `nextOffset: number | null`，`memory_read` 增加可选 `offset`（命令 `offset?`、桥接 `memoryRead(reference, offset?)`，省略时不传该字段），长正文按记忆层默认 2000 字/页翻页而不是静默截断。Mock 的 `agentAsk` / `agentStart` 按同一白名单校验 `confirmedTools`（未知名字 / 原始数组超过 4 个 → `validation_error(field=confirmed_tools)`，仍然不执行写入），`memoryRead` 支持码点偏移分页。generated 仍为 **100 文件 = 99 类型 + index**（仅 `MemoryEntryDetail.ts` 变化）。涉及 `crates/inflow-core/src/{agent,desktop,dto,export}.rs`、`crates/inflow-core/tests/desktop.rs`、`desktop/src-tauri/src/commands/memory.rs`、`desktop/src-tauri/tests/no_legacy_core.rs`、`desktop/src/bridge/**`、`desktop/src/test/bridgeStub.ts`；验证：`cargo test -p inflow-core` **284 passed / 0 failed / 4 ignored**（`tests/desktop.rs` 25、`agent.rs` 内联 16）、`--lib export` **2 passed**、`--test export_contract` **1 passed**、desktop `cargo test` **30 passed** + `cargo fmt --check`、`cargo clippy -p inflow-core --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 干净、`npm test` **26 文件 / 349 passed**、`npm run typecheck` exit 0。

- 2026-12-04（M5 T5.5a）：command 增至 **65 = 63 数据 + 2 窗口**，把记忆设置、一次性确认、清除行为历史、条目浏览/详情/反馈与「agent 写工具逐次确认」暴露给桌面（UI 属 T5.5b，本轮未改任何组件）。新增 7 个 command：`get_memory_settings`、`update_memory_settings`（`input: MemorySettingsInput`，三字段全缺省 → `validation_error(field=settings)`）、`memory_request_confirmation`（`input: MemoryConfirmationInput` → `MemoryConfirmationResult { token, operation }`，audience 固定 `local`，未知 operation 透传记忆层 `validation_error(field=operation)`）、`memory_clear_behavior_history`（`input: MemoryClearBehaviorHistoryInput` → `{clearedEvents, clearedDerivedDemands, keptEntries, occurredAt}`，令牌一次性，重放 → `memory_confirmation_required`）、`memory_find`（`limit?` 缺省 20/1–100、`cursor?`，返回 `MemoryEntryPage`，条目只含 12 个展示字段）、`memory_read`（`reference` → `MemoryEntryDetail { entry, content, current }`）与 `memory_feedback`（`input: MemoryFeedbackInput` → 更新后的 `MemoryEntrySummary`，过期版本 → `memory_revision_conflict`）。`AgentAskInput` / `AgentStartInput` 增加可选 `confirmedTools`（白名单 `info_capture` / `info_update` / `memory_upsert` / `memory_feedback`，未知名字/空名/原始数组超过 4 个 → `validation_error(field=confirmed_tools)`，重复项 trim 后去重；缺省/空数组 = 只读；流式运行仍由核心固定只读）。DTO 在 `crates/inflow-core/src/dto.rs`（`MemoryConfirmationResult` / `MemoryClearBehaviorHistoryInput` 手写 `Debug` 打 `[redacted]`），facade 在 `desktop.rs`（`desktop_memory_*` 共 7 个 + `confirmed_write_tools`），导出清单加入 10 个类型后 generated **100 文件 = 99 类型 + index**（与 checked-in 逐字节一致）。桥接新增 7 个方法（Tauri 同名 `this.call`；Mock 纯内存：条目/正文/令牌都在实例内，`memoryFind` 用私有偏移游标，`memoryRead` 只读当前版本），`bridgeStub` 同步，`commandContract.test.ts` 58 → 65。涉及 `crates/inflow-core/src/{dto,desktop,export}.rs`、`crates/inflow-core/tests/desktop.rs`、`desktop/src-tauri/src/{lib.rs,commands/{memory,mod}.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`、`desktop/src/bridge/**`、`desktop/src/test/bridgeStub.ts`；验证：`cargo test -p inflow-core` **282 passed / 0 failed / 4 ignored**（`tests/desktop.rs` 24，含新增 6 条）、`cargo test -p inflow-core --lib export` **2 passed**、`--test export_contract` **1 passed**、desktop `cargo test` **30 passed / 0 failed**（lib 23 + `no_legacy_core` 7）、`cargo clippy -p inflow-core --all-targets -- -D warnings` 与 `cargo fmt --all -- --check`、desktop `cargo fmt --check` 干净、`npm test` **26 文件 / 348 passed**、`npm run typecheck` exit 0。

- 2026-12-04（M3 T3.5）：command 增至 **58 = 56 数据 + 2 窗口**，把 T3.2 的三个保险箱用例暴露给桌面。新增 `capture_secret`（`input: CaptureSecretInput` → `CaptureSecretResult { item, jobId }`；描述走与 `capture_text` 相同的文档/分块/FTS/向量/流水线，密钥只进 `secrets` 行，缺省 `private + local_only`，返回值不含明文）、`update_secret`（`input: UpdateSecretInput` → 写后读回 `LibraryItem`；改描述 bump revision 并重新入队，只换密钥不 bump；空 patch `validation_error(field=patch)`、过期 `revision_conflict`、缺失 `item_not_found`）与 `reveal_secret`（`itemId` → `RevealSecretResult { secret }`，全链路唯一返回明文的命令，`secret_store_error` 带 `details.reason`）。core facade 在 `crates/inflow-core/src/desktop.rs`（`desktop_capture_secret` / `desktop_update_secret` 转发 `IwCore::update_secret` 后 `get_item` 读回 / `desktop_reveal_secret`），DTO 在 `dto.rs`（`UpdateSecretInput` 只 `Deserialize`、`RevealSecretResult` 只 `Serialize`，两者的 `Debug` 都把密钥打成 `[redacted]`），导出清单加入两个类型后 generated **90 文件 = 89 类型 + index**（与 checked-in 逐字节一致）。桥接新增 `captureSecret` / `updateSecret` / `revealSecret`：`TauriDesktopBridge` 用 `this.call` 同名转发（`{ input }` / `{ itemId }`），`MockDesktopBridge` 为内存实现（明文只在实例内 `secrets` Map，不落 `localStorage`），`desktop/src/test/bridgeStub.ts` 同步；`DesktopBridgeError` 增加可选 `details` 承载核心 `IwError.details`（§5），`commandContract.test.ts` 命令数 55 → 58。同轮把前端因 `LibraryItem.hasSecret` 缺失而红的 typecheck 修绿：所有构造 `LibraryItem` 的 mock / fixture / stub 与 `useLibrary` 的命中占位补 `hasSecret`（普通条目 `false`），不改任何界面行为（UI 属 T3.6）。涉及 `crates/inflow-core/src/{dto,desktop,export}.rs`、`crates/inflow-core/tests/desktop.rs`、`desktop/src-tauri/src/{lib.rs,commands/{library,mod}.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`、`desktop/src/bridge/**`、`desktop/src/test/bridgeStub.ts`、`desktop/src/**`（仅补 `hasSecret` 字段）；验证：`cargo test -p inflow-core` **248 passed / 0 failed / 4 ignored**（`tests/desktop.rs` 18 条，含新增 4 条）、`cargo test -p inflow-core --lib export` **2 passed**、`--test export_contract` **1 passed**、desktop `cargo test` **29 passed / 0 failed / 0 ignored**（lib 23 + `no_legacy_core` 6）、`cargo clippy -p inflow-core --all-targets -- -D warnings` 与两侧 `cargo fmt --check` 干净、`npm test` **26 文件 / 319 passed**、`npm run typecheck` 由红转绿。

- 2026-12-04（M3 T3.4）：条目级云策略默认从 `cloud_allowed` 改为 `local_only`（云端处理必须显式开启），且 `security_level=private` 的条目永不能被改成 `cloud_allowed`——四种收入与 `update_item` 在任何写入前返回 `validation_error(field=cloud_policy, reason=private_requires_local_only)`，既有违规行由 core 的 `private_local_only_v1` 一次性迁移收窄。command 数量、`LibraryItem.cloudPolicy` 形状与生成类型均不变，桌面只透传；桌面侧仅更新测试夹具/断言（`search_hybrid` 命中的 `cloudPolicy` 与 `update_item` 读回改为 `local_only`）。涉及 `crates/inflow-core/src/{core,agent,cloud_migration}.rs`、`crates/inflow-storage/src/repositories.rs`、`desktop/src-tauri/src/commands/library.rs`（仅测试）；验证结果见 T3.4 任务回报。

- 2026-12-04（T6.2a）：command 增至 **55 = 53 数据 + 2 窗口**。新增 `relations_for_item`（`itemId` → `ItemRelationSummary[]`，一次 `run_core_blocking`；facade `IwCore::desktop_relations_for_item` 在**一次存储快照**里读关系与对端标题，按 `score DESC, otherItemId ASC` 排序，`otherTitle` 对缺失/已软删除对端为 null，共享字段取自 `evidence`，不写库/不跑流水线/不调模型）与生成类型 `ItemRelationSummary`（generated 现 **86 文件** = 85 类型 + index，index 增加 `ItemRelationSummary` 导出行）。`search_items` **新增可选 `tags`**：缺省/空数组时四条旧路径逐字不变；非空时分类页与空查询页在存储调用之后由桌面侧按「全部包含、大小写不敏感」过滤（`total` 为过滤后条数），无 category 的关键词页改走混合检索（`SearchFilters` 携带标签）并按 `itemId` 去重读回 `LibraryItem`；标签取值由 `SearchFilters::builder` 报 `validation_error`。人工分类锁：`inflow-pipeline` 新增 `store::classification_locked(conn, item_id)`，扫描该条目**全部** revision 的 `patch_json`（任一条 `operation = update_item` 且 `fields` 含 `category`/`tags` 即锁，粘性；无 revision / 非对象 fail-open，SQL 失败上抛 `storage_error`）；`semantic_classification` 在读取条目后、调用模型前检查，命中即 `skipped` + `classification_locked` 并记一条只含 `item_id`/`input_revision` 的 `info` 日志。涉及 `crates/inflow-core/src/{dto,desktop,export}.rs`、`crates/inflow-core/tests/desktop.rs`、`crates/inflow-pipeline/src/{classification,store}.rs`、`crates/inflow-pipeline/tests/classification.rs`、`desktop/src-tauri/src/{support.rs,commands/library.rs,lib.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`、`desktop/src/bridge/**`、`desktop/src/test/bridgeStub.ts`；验证结果见本次任务回报（`cargo test -p inflow-core`、`cargo test -p inflow-pipeline`、desktop `cargo test`/clippy/fmt、`npm test`/`npm run typecheck`）。

- 2026-12-04：新增 3 个数据 command（总 54 = 52 数据 + 2 窗口）：`search_hybrid`、`semantic_entity_search`、`update_item`，以及 7 个生成类型 `HybridSearchInput`/`HybridSearchHit`/`HybridSearchResult`/`EntitySearchInput`/`EntitySearchHit`/`EntitySearchResult`/`UpdateItemInput`（generated **86 文件** = 85 类型 + index）。三者都是「一次 `run_core_blocking` + 一个 `Arc<IwCore>`」，facade 在 `crates/inflow-core/src/desktop.rs`：混合检索调用公开 `IwCore::search_hybrid`（保留记忆事件），`limit` 缺省 20/1–100 由 facade 校验并映射 payload；实体检索 `limit` 缺省 10/1–100、`kind` 交核心；纠错只把 `Some` 字段转成 patch 再 `update_item` + `get_item` 读回。涉及 `crates/inflow-core/src/{dto,desktop,export}.rs`、`crates/inflow-core/tests/desktop.rs`、`desktop/src-tauri/src/{lib.rs,commands/{library,mod}.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`、`desktop/src/bridge/generated/**`；验证：`cargo test -p inflow-core` **206 passed / 0 failed / 4 ignored**、desktop `cargo test` **24 passed**（lib 19 + no_legacy_core 5）、两侧 clippy `-D warnings` 与 `cargo fmt --check` 干净、`npm run typecheck` 通过；真实 WebView 往返属 T6.2/T6.3。

- 2026-12-03：`EmbeddingSettingsView` 新增 `device`（`auto`/`cpu`），`EmbeddingSettingsInput` 新增可选 `device`，`EmbeddingPage` 新增 `runtime`（`requestedDevice`/`activeDevice`/`fallbackReason`），新增生成类型 `EmbeddingRuntimeStatus`（generated **79 文件**）；内置 ONNX 在 Windows 上可用 DirectML GPU，失败时回退 CPU。command 数量不变（51 = 49 数据 + 2 窗口）。涉及 `crates/inflow-core/src/{dto,rag}.rs`、`desktop/src/bridge/**`、`desktop/src-tauri/{tauri.conf.json,build.rs}`；验证：workspace **1695 passed / 0 failed**、桌面 Rust **20 passed**、前端 **22 文件 / 246 passed** + typecheck/build（仅既有 Tauri dynamic-import 警告）；`npm run tauri build`/安装器未验证。

- 2026-12-03：新增 `get_vector_rebuild_progress`（总 51 = 49 数据 + 2 窗口），返回 `EmbeddingRebuildProgress { active, completedChunks, totalChunks }`；generated 78 文件（77 类型 + index）。涉及 `crates/inflow-core/src/{dto,rag,core,export}.rs`、`desktop/src-tauri/src/commands/embedding.rs`、`desktop/src/bridge/**`；验证：desktop Rust **20 passed**、前端 **22 文件 / 240 passed**、workspace **1691 passed**。

- 2026-12-02：数据 command 增至 39（总 41）；新增 `list_categories`、`list_narratives` 与 `CategorySummary`，`search_items` 增加可选 category 并在存储查询/检索阶段过滤。generated 实际为 **69 个文件**（68 类型 + index）。涉及 `crates/iw-{storage,core}`、`desktop/src-tauri/**`、`desktop/src/bridge/**`；验证：workspace **1674 passed**、桌面 Rust **20 passed**、前端 **218 passed** + typecheck/build，69 个绑定与临时导出逐字节一致。
- 2026-12-01：数据 command 增至 37（总 39）；新增 `delete_item` 与 `DeleteItemResult`，软删除 item 并清理 pipeline 关系/agent 叙事成员；流水线孤立 target 生成单条叙事，core 新增一次性回填。generated 增至 **68 个文件**（67 导出 + index）。涉及 `crates/inflow-core/src/{dto,core,export,narrative_backfill}.rs`、`crates/inflow-storage/src/repositories.rs`、`crates/inflow-pipeline/src/narrative.rs`、`desktop/src-tauri/src/{bridge,lib}.rs`、`desktop/src/bridge/**`；验证：workspace **1657 passed**、桌面 Rust **16 passed**、前端 **13 files / 147 passed** + typecheck/build。
- 2026-12-01：数据 command 增至 36（总 38）；新增 `narratives_for_item`、`get_pipeline_model`、`update_pipeline_model` 与 `NarrativeSummary`/`PipelineModel*` DTO；item 云端策略默认 `cloud_allowed` 并由 core 一次性迁移旧数据。generated 增至 **67 个文件**（66 导出 + index）。涉及 `crates/inflow-core/src/{dto,pipeline,pipeline_model,rag,core,cloud_migration}.rs`、`desktop/src-tauri/src/{bridge,lib}.rs`、`desktop/src/bridge/**`；验证：workspace **1647 passed**、桌面 Rust **15 passed**、前端 **13 files / 141 passed** + typecheck/build。
- 2026-12-01：`LibraryItem` 新增必填 `cloudPolicy`（来自 item `cloud_policy`），`CaptureTextInput` 新增可选 `cloudPolicy`；CLI/MCP 已可设置，桌面 UI 尚无入口。生成类型 `desktop/src/bridge/generated/{CaptureTextInput,LibraryItem}.ts` 已用 `cargo run -p inflow-core --bin export` 更新，前端 mock/测试夹具同步；验证：`npm run typecheck`、`npm test` 115 passed、`desktop/src-tauri cargo test` 14 passed。
- 2026-11-30：桌面契约扩至 35 command（33 数据 + 2 窗口），新增流水线设置读取/保存与任务详情；generated 增至 62 个文件，明确设置严格校验、pipeline=null 和日志脱敏。验证：workspace **1605 passed**、desktop Rust **14 passed**、前端 **13 files / 115 passed** 且 typecheck/build 通过；真实 WebView 限制未验收。
- 2026-11-29：M7 交付 30 个数据 command + 2 个窗口 command、ts-rs 生成类型与 `IwError` 透传；M8 T1 删除 Python 后把本文件补齐为当前桌面契约，旧 IPC 契约标记 superseded（现已删除）。涉及 `desktop/src-tauri/src/{lib,bridge}.rs`、`crates/inflow-core/src/dto.rs`、`desktop/src/bridge/**`；验证：`desktop/src-tauri` `cargo test` 10 passed、`desktop` Vitest 94 passed + typecheck/build 通过（M7 主代理实测）。
- 2026-11-29（M8 T2）：新增 §7 Windows 打包与运行时资源；`tauri.conf.json` 补 `externalBin`/`resources`/WebView2/NSIS currentUser，`build.rs` 增加 dev/test 资源跳过，`lib.rs` 增加 bundled resource 解析与测试，新增 `scripts/prepare-tauri-bundle.ps1`；验证：真实 NSIS+MSI（无 whisper-cli 诊断版）、MSI File 表/静默安装目录检查、安装后 CLI 中文 PDF 解析；未验证项见 §7。涉及 `tauri.conf.json`、`build.rs`、`src/lib.rs`、`scripts/prepare-tauri-bundle.ps1`、`.gitignore`。
- 2026-11-29（M8 T3）：§7 更新验收结果——安装路径 CLI/GUI 冒烟通过、C 盘非管理员卸载/重装/数据保留闭环通过、工作区目录卸载失败定位为本机沙箱/ACL 环境坑、MSI 实装因需管理员权限未验证。仅文档更新；验证：全仓门禁 1491 passed / desktop 11 passed / 前端 94 passed（`target/m8-t3-*.log`）；未验证项见 §7。

- 2026-12-02：数据 command 增至 48（总 50），新增 `get_embedding_page`、`save_embedding_settings`、`download_embedding_model`、`cancel_embedding_model_download`、`embedding_model_download_progress`、`delete_embedding_model`、`verify_embedding_model`、`get_vector_status`、`rebuild_vector_index`；新增 8 个 embedding 生成类型（generated 77 文件）。涉及 `crates/inflow-core/src/{dto,rag}.rs`、`desktop/src-tauri/src/commands/embedding.rs`、`desktop/src-tauri/src/lib.rs`、`desktop/src/bridge/**`；验证：workspace **1690 passed / 0 failed**、桌面 Rust **20 passed**、前端 **21 文件 / 232 passed** + typecheck/build。
