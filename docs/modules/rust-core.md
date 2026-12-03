# Rust 用例核心（iw-core）

> 相关设计：[`../information-butler-design.md`](../information-butler-design.md)；桌面契约见 [`../desktop-contract.md`](../desktop-contract.md)
> 覆盖代码：`crates/iw-core/`、`desktop/src/bridge/generated/`
> 状态：**M1.5–M7 已交付；2026-12-03 新增向量重建进度**。core 提供分类计数、分类内列表/检索、叙事分页、embedding 页与 chunk 级重建进度；桌面 contract 为 51 command（49 数据 + 2 窗口），生成 78 个 TS 文件。

## 职责与边界

`iw-core` 是 Rust 业务用例的唯一 facade：组合数据目录、数据库、仓储与索引，向 Tauri/CLI/MCP 提供应用能力并定义 wire DTO。UI 不获得 `Db`、Repository 或连接，不得绕过 facade 写库。

- 当前公开用例：`open`、`data_dir`、`capture_text`、`capture_url`、`capture_file`、`process_jobs`、`list`、`search`、`get_item`、`update_item`，`search_hybrid`、`semantic_entity_search`、`ask`、`rag_settings`、`update_rag_settings`、`rag_status`、`vector_index_status`、`rebuild_vector_index`、`model_settings`、`save_model_providers`、`update_model_provider_key`、`list_models`、`test_model`、whisper 模型状态/下载/取消/导入/指定路径，Agent facade（`agent_ask`、`agent_start`、`agent_events`、`agent_cancel`、`agent_audit`、`list_agent_sessions`、`get_agent_session`），任务 facade（`list_jobs`、`job_counts`、`cancel_job`、`retry_job`）、索引/管理 facade 与桌面 `desktop_*` 适配层，以及 `shutdown`。
- `iw-core` re-export `ErrorCode`/`IwError`/`Result` 与 `AgentMode`/`AnswerMode`/`SearchMode`/`SearchFilters`，调用方无需直接依赖 `iw-domain`/`iw-rag`/`iw-agent` 的契约类型；错误保持 `{"code","message","details"}` 与稳定领域码。
- 暂驻本 crate 的结构分块与文本分类已在 M3 移入 `iw-parsing`；`iw-core::text` 仅保留 M1.5 测试兼容 re-export，生产路径使用 `TextChunker`/`classify_text`/`classify_item`，算法版本仍为 `1`。
- 本文件不覆盖 `iw-storage` 的持久化原语（见 [`rust-storage.md`](rust-storage.md)）；Agent 策略/工具/运行注册表/历史仓储本体见 [`rust-agent.md`](rust-agent.md)，本文件只描述 core 的组合与 facade。

## 关键文件

| 路径 | 作用 |
| --- | --- |
| `crates/iw-core/src/core.rs` | `IwCore`：启动、文本/文件收入、双 handler worker 与聚合读取 |
| `crates/iw-core/src/rag.rs` | RAG facade、共享检索/问答用例、模型设置/秘密边界、草稿发现/探测与 JSON payload 映射 |
| `crates/iw-core/src/embedding_models.rs` | 内置 ONNX 模型目录管理：下载/续传/SHA-256/清单/删除/校验，单活动下载与进度 |
| `crates/iw-core/src/agent.rs` | Agent 组合：`CoreInfoPort`、`AgentRuntime`、流式运行/取消/历史/审计 facade 与 wire 转换 |
| `crates/iw-core/src/text.rs` | 结构化 chunker v1 与本地文本分类的兼容 re-export |
| `crates/iw-core/src/memory.rs` | 记忆 facade 与公共 `update_item`；条目修订同事务入队 embed + pipeline |
| `crates/iw-core/src/pipeline.rs` | 流水线设置读取/严格保存、任务详情 DTO 映射、叙事列表/按条目读取 |
| `crates/iw-core/src/dto.rs` | 本轮桌面 DTO 的唯一 Rust 定义 |
| `crates/iw-core/src/export.rs`、`src/bin/export.rs` | 确定性 ts-rs 导出、barrel 与 checked-in 产物比对 |
| `crates/iw-core/tests/core.rs` | 收入、回滚、重启、检索、映射与线程共享集成测试 |
| `crates/iw-core/tests/files.rs` | managed/reference 文件收入、显式 parse pass、失败/回滚、重启与设置切换 |
| `crates/iw-core/tests/agent.rs` | 真库离线 Agent、流式事件/历史/重开、审计、启动回滚与完成 best-effort |
| `crates/iw-core/tests/text.rs` | 分块与分类回归测试 |
| `desktop/src/bridge/generated/` | ts-rs 生成的 TypeScript 类型，禁止手改 |

## 当前实现

### 启动与文本收入

- 启动固定执行 `resolve_data_dir` → `prepare_data_dir`（含 ACL fail-closed 门禁）→ `Db::open` → `index::ensure_current` → RAG 初始化 → 一次性云端默认迁移。`data_dir()` 只返回已解析根目录，不暴露写能力。
- **云端默认迁移（2026-12-01）**：`app_metadata["cloud_policy_default_v1"]` 为标记，首次打开在单个写事务内把所有非 secret、未删除的 `local_only` 条目改为 `cloud_allowed`（不改 revision/时间戳），对无 active pipeline 任务的条目用 `process_pipeline:cloud-migrate-v1:<item>` 幂等键补一次重跑；已有 `pipeline_settings` 会把两个 Agent 工序的 `allow_cloud` 改为 true（损坏/非法设置保持 fail-closed，不覆盖）。标记与条目/入队同事务提交，重复打开不重复迁移。
- **孤立叙事回填（2026-12-01）**：`app_metadata["standalone_narrative_backfill_v1"]` 为标记，首次打开为所有无叙事成员的非 secret、未删除条目补排一次 `process_pipeline:standalone-narrative-v1:<item>`（已有 active pipeline 任务则跳过），让升级前已 settled 的孤立条目获得新单条叙事；提交/标记同事务，重复打开不重复入队。
- `capture_text` 接收 `CaptureTextInput { text, title?, security_level?, cloud_policy? }`，默认 `note + cloud_allowed`；显式 `local_only` 可关闭远端模型。正文精确保留，缺省标题来自 `derive_title(text, "Untitled note")`；空文本/超 1,000,000 字符为 `validation_error`，`secret` 为 `secret_not_supported`，`normal/private` 可用。
- 分类为本地确定性 `category=笔记`、`format=text` 与现有关键词标签；source 为 `inline:<item_id>`，document 为 `core.text/1`、revision 1 与正文 SHA-256，首 revision 记录 `capture_text` patch，actor=user。M4 起 `job_id` 为同事务入队的 `embed_document` 任务，仍不即时执行。
- item、source、document/`documents_fts`、活动代际 chunks/`chunks_fts`、revision、embed 与 process_pipeline 任务在**同一个 `Db::write`** 内提交。存储层 `index_document_in_transaction` 负责事务内索引，不开第二事务；任一步失败整体回滚。`job_id` 仍只返回 embed id，流水线任务通过任务中心查看。

### 文件收入与显式 worker pass

- `CaptureFileInput` 固定 10 个字段，默认 managed/normal/cloud_allowed、`enqueue_parse=false`。managed 先由 ObjectStore 完整落盘，再在一个事务写 item/source/asset/首 revision 与可选 `parse_document` job；reference 流式 hash/记录 canonical 路径，不复制或修改原文件。inline、目录、缺失/非普通文件、secret 被拒绝，路径错误不回显绝对路径。
- 返回 `CaptureFileResult { item, job_id }`；无 enqueue 时 job_id=null 且无 job。对象先写允许失败后留下孤儿，但 item/source/asset/revision/job 不允许部分提交；相同 managed 字节物理去重。
- **同文件重复收入去重（2026-11-30）**：写入前先按规范化路径反查（`find_active_item_by_file_path`），同路径 + 同 storage_mode + 同 SHA-256 直接返回已有条目、`job_id=None`，不再开重复 item/job；内容变化或换 storage_mode 仍是新收入。只挡得住顺序调用，并发同刻双写不保证（桌面为单进程单线程触发，可接受）。
- `process_jobs(max_jobs)` 在调用线程显式运行，每 pass 重载 parsing/RAG/流水线设置并注册 ParseHandler/EmbedHandler/PipelineHandler/记忆维护 handler；ASR scratch 为 `<data>/tmp`。parse 成功同事务入队 embed + pipeline，文本收入/URL/条目修订也在各自写入事务入队 pipeline。流水线 provider 优先使用流水线专用模型选择（`pipeline_model` 元数据，见下），选择缺失/失效时回退当前活动 RAG provider；Ollama 为 local，其余 provider 为 remote；密钥不进入设置/日志/DTO。`PipelineHandler` 还注入同一 RAG 设置的 embedding provider 供 `semantic_index` 使用；embedder 构建失败只让该工序 skip，不影响 pipeline 成功。

### 流水线 facade 与任务详情

- `desktop_pipeline_settings` 返回内建 registry 的工序 definitions + 持久设置；`desktop_update_pipeline_settings` 严格校验后保存并返回重读结果。`PipelineSettingValue` 使用显式 Deserialize，兼容 `iw-parsing` 启用的 serde_json arbitrary precision，不能回退 untagged derive。
- `desktop_job_details` 对任意 job 返回 `{job,pipeline}`；流水线 snapshot 在 `Db::snapshot` 一致读取，含全部 attempts、结果/错误、最新 1000 日志和设置快照。非流水线为 null，非法/未知 id 分别 validation_error/job_not_found，读取不执行任务。
- `desktop_delete_item(item_id)`：软删除 item（写 `deleted_at`/`updated_at`，不 bump revision、不删 documents/objects/chunks），同一事务删除该 item 的 pipeline 关系边，并从 `origin=agent` 的叙事移除成员（空则删、非空标 stale + revision+1）；`origin=user` 叙事不动。返回 `DeleteItemResult { itemId }`，列表/搜索/详情通过 `deleted_at IS NULL` 隐藏。
- `list_narratives` / `narratives_for_item` / `relations_for_item` 直接组合 `iw-pipeline::store` 的分页/成员/邻接查询，叙事与关系只含索引，不复制正文；按 item 读取不触发重建。`desktop_narratives_for_item` 与新增 `desktop_list_narratives(limit,offset)` 共用 `narrative_summary` 映射，分别供任务详情与独立叙事浏览。
- `desktop_pipeline_model` / `desktop_update_pipeline_model`：从已保存 provider 的 enabled_models（空则 provider.model）生成可选的 provider+model，持久化在 `app_metadata["pipeline_model"]`；半空/未知选择返回 validation_error，两个空值清除选择；`pipeline_chat_provider` 按选择覆盖模型并读取对应 provider 的独立密钥，失效选择回退活动 provider。
- 具体工序算法与安全约束见 [`rust-pipeline.md`](rust-pipeline.md)。

### RAG facade 与模型生命周期

- `rag.rs` 提供 search_hybrid/ask/rag settings/status/vector rebuild 等 JSON 同形用例；启动执行 legacy provider 密钥迁移与 ensure_current，远端 embedding 构建失败不阻止 FTS 降级。显式 rebuild 传播 provider/存储错误。`semantic_entity_search(query, kind, limit)` 用当前 embedding provider 对 `entity_embeddings` 做近邻检索，返回命中的分类/标签/叙事、分数、标题/摘要与使用数；`total` 只计仍在使用的实体（`live_entity_count`），已停用标签与已删除叙事不进 `hits`；provider 不可用/未知 kind/空查询分别报错。
- 内置 ONNX 模型新增 `embedding_page`/`save_embedding_settings`/`download_embedding_model`/`cancel_embedding_model_download`/`embedding_model_download_progress`/`delete_embedding_model`/`verify_embedding_model` 与 typed `get_vector_status`/`rebuild_vector_index` 用例。`save_embedding_settings` **只保存不重建**（内置模型必须已安装；维度由目录固定），重建由显式命令触发；模型文件在 `<data>/models/embeddings/<id>/`，下载固定目录 id、ModelScope → hf-mirror → HF 回退、`.part` Range 续传、逐文件 SHA-256、清单原子写；同一进程只允许一个下载，进度/取消通过共享状态读取。
- `model_settings` 返回活动 provider、各 provider 配置、`api_key_configured/source` 和 available；真实密钥只在 SecretFile 与 ChatProvider 之间使用。整表保存先校验/构建再写，移除 provider 清独立槽且 legacy slot 不动；key 空值不改、clear/replace 互斥、未知 id 拒绝。草稿 list_models/test_model 按请求→独立存储→环境回退，不持久化。

### Agent 组合与流式用例

- `core.rs` 的 `capture_text` 与 `agent.rs` 的 `InfoPort::capture_text` 共用 `capture_text_use_case`；`rag.rs` 的检索/问答被抽成 `search_hybrid_value`/`ask_value`，普通 `IwCore` 路径与 `CoreInfoPort` 调用同一实现，Agent 不复制 RAG 或写入逻辑。
- `CoreInfoPort` 实现 `InfoPort`：`search_hybrid`/`ask` 复用 core RAG；`get_item` 返回聚合详情 JSON（item 字段、sources、assets、documents、`latest_document_id`、revisions）；`job_status` 返回与旧 Python `Job.to_dict()` 同形的 JSON；`capture_text` 走同一收入用例；`update_item` 用 `update_item_with_revision_guard` 做乐观并发，只允许 title/summary/category/tags/cloud_policy，成功后新增 revision/文档 revision、事务内重建 chunks 并同事务入队 embed，陈旧 revision 在写入前返回 `revision_conflict`。记忆只读端口由 M6 的 `MemoryReadPort` 提供，不再传 `None`。
- `AgentRuntime` 在 `open` 时构造一次：持有 `AgentService` 所需的 info port、`AgentAuditStore`、一个 `AgentRunRegistry` 与 facade 侧运行 payload 表。默认 `AgentService` 为只读（write 工具不注册，与 Python 生产一致）；仅当 `confirmed_tools` 明确包含 `info_capture`/`info_update` 时才为该次调用构造写入版 service，高风险 `info_update` 仍需自身确认。provider 按持久化 RAG settings + `SecretFile` 独立槽解析；无 provider 时 `auto` 走离线 deterministic，显式 `llm` 报 `llm_unavailable`。
- `agent_ask` 返回 Python 同形 payload：deterministic 为 `{mode,status,answer,citations,steps,tool_trace,session_id}`，llm 路径补 `citations: []`；不写历史。校验复用 `AgentService::validate_request`（question/session/limit），确认名单由 service 校验（空名 `validation_error(field=confirmed_tools)`）。
- `agent_start` 同步校验（会话 id 还需符合持久化 shape），先单事务写 session+用户消息，再起后台 worker；返回 `{run_id:"run-<uuid>",session_id}`，未给会话时生成 `agent-<uuid>`。worker 经同一 `AgentService` 发 start/end tool 与 text 事件，完成/取消/失败时 best-effort 写 AgentTurn，随后才 `registry.finish`；结构化与意外错误统一为不含错误文本的 `llm_unavailable` payload。
- `agent_events` 只读注册表，不等待模型：返回 `{run_id,cursor,events,done,result}`；未知/过期/已关闭 run 为 `agent_run_not_found`。facade 的 result 由 payload 表补 `mode`/`citations`（不改 `AgentRunResult`）；worker panic 只留下 typed result 时用 frozen 字段另组 result。`agent_cancel` 返回 `{cancelled}`，完成后为 false；取消保留已发文本与历史终态。
- `agent_audit` 返回审计行数组（默认由调用方传 50，limit 1–200 校验）；history facade `list_agent_sessions(limit,offset)`（1–100，`updated_at DESC, session_id DESC`）与 `get_agent_session` 直接使用 `iw-agent` 仓储，未知会话 `agent_session_not_found`，读取不改 `updated_at`。`shutdown()` 取消并等待在飞运行，关闭后新 `agent_start` 返回 `service_closed`；`IwCore` 析构经 `AgentRuntime::Drop` 再保证一次。
- 历史只落在 `agent_sessions`/`agent_messages`，不进入 item 索引、向量索引或检索；`agent_ask` 不写历史。

### 聚合读取与搜索

- `list(limit, offset)` 接受 1–200，按 `created_at DESC, id DESC` 返回批量聚合详情；`get_item` 对非法 UUID 返回 `validation_error(field=item_id)`，不存在或软删除返回 `Ok(None)`。
- `search(query, limit)` 接受 1–100，先安全分词，读取 `min(limit*4,400)` 个活动代际 chunk 候选，按排名对 item 去重后截到 limit。这样同一 item 的多个命中不会挤占整页；<3 字查询继续走 LIKE，secret/deleted/旧 revision 不可见。
- `list_in_category(category,limit)` 用 `ListQuery.category` 在 SQL 阶段过滤；`search_in_category(query,category,limit)` 与原 search 共用 `search_with_filters`，把 `SearchFilters.category` 传入 `search_chunks` 后再排名/去重/截页，不能先取全局页再前端过滤。两者 trim 类别、空白返回 `validation_error(field=category)`，原 list/search 行为不变。
- `desktop_list_categories()` 在一次 snapshot 调用仓储 `list_category_counts`，只返回未删除且非空类别及 `CategorySummary {name,count}`，不读正文、不执行分类或模型。
- list/search 都通过 `item_details` 的批量关联查询读取来源、资产、文档和修订，无逐条 N+1；正文取最新 revision，无文档时为空串。
- `LibraryItem` 映射保持桌面语义：文本来源“手动输入”与 `inline:<id>`，文件/URL 来源标签，缺省 `save_mode=inline`，时间为 RFC3339 UTC。

### DTO 与 ts-rs

- `CaptureTextInput`、`ItemSource`、`LibraryItem`、`CaptureTextResult`、`SearchItemsResult` 及领域字符串枚举由 ts-rs 生成 TypeScript。`DateTime<Utc>` 输出 string，计数使用 number，不生成 JSON 无法传输的 bigint。
- category/format/location 在 None 时省略并生成 optional 属性，兼容既有 React/Mock；`SearchItemsResult.total` 是本页条数。
- `iw-domain` 的 `ts-rs` feature 默认关闭，只有 `iw-core` 启用；domain 仍零 I/O。
- 默认导出命令：`cargo run -p iw-core --bin export`，输出 `desktop/src/bridge/generated/`。当前 **78 个 TypeScript binding 文件**（77 个类型 + `index.ts`），新增 `EmbeddingRebuildProgress` 并覆盖既有 DTO。也可附加一个显式输出目录，供受限 Windows 环境先写 `target/` 再发布；本轮用该路径重新生成后替换 generated，并由导出测试逐字节比对 78 个产物一致。
- 导出保留目标目录、只清理 `.ts` 文件；测试在两个临时目录真实生成，检查确定性、关键形状、无 `any`、无陈旧/多余产物，并逐字比对 checked-in 文件。

## 不变量与安全约束

1. 所有业务写入经 `IwCore`，UI 不可接触 Db/Repository；不得为未移植能力返回 Mock 成功。
2. 数据目录 ACL 未强化成功前不得打开数据库写入。
3. 文本收入五类记录与活动代际索引同事务；失败不得留下部分 item、FTS、chunk 或 revision。
4. 搜索只读 active generation，secret、软删除与旧 revision 不可见；item 去重必须发生在候选读取之后、页面截断之前。
5. 错误直接保留稳定领域码与结构化 details，不映射成旧 IPC 六类错误，不吞错或泄露绝对路径/秘密。
6. Rust DTO 是生成 TS 的唯一来源；Optional/整数/时间形状必须经导出测试，不允许手写映射漂移。
7. 依赖方向固定为 `iw-agent ← iw-core`：Agent 通过 `InfoPort` 调用 core 用例，不反依赖 `IwCore`；默认只读，写工具仅由显式确认开启，高风险写必须有自身确认。
8. Agent 历史与运行 payload 不是检索数据；工具输出/审计不得带秘密或绝对路径，运行结果不含 provider 错误文本。`AgentRunResult` 字段保持不变，mode/citations 只在 facade DTO。

## 已知限制

- 桌面 Agent 事件游标/React 接线、CLI/MCP Agent 入口与默认 worker pool 已在 M7 交付；真实远端 provider 与取消延迟仍未实机验证。
- `update_item` 通过 Agent 工具与桌面/CLI 适配暴露；桌面确认交互与批量写工具（link/delete）未实现。
- Agent 的 provider 测试注入（`AgentRuntime::with_provider`）只编译在 `cfg(test)`；生产路径始终按 RAG settings/SecretFile 解析，真实远端 provider 与取消延迟未验证（同 M4）。
- 纯标题文本与旧算法一样没有 body chunk；文件 handler 只写终态 progress=100，不提供旧 Python 的 20/70 阶段进度。
- 候选窗上限 400 与旧实现一致，极端情况下单页仍可能填不满；不会牺牲排名或有界读取来强行补满。
- 受限沙箱的 ACL 强化会返回 `runtime_acl_error`；完全权限下真实 ACL 测试通过。已验证数据目录准备失败时不创建数据库。
- `list` 复用 `item_details` 会多一次按 id 的 item 查询，但关联读取仍为固定条数 SQL；搜索当前重复一次分词，仅影响少量计算。
- 真实 GUI 在 M7 覆盖文本/文件收入、默认 Worker、Agent 流式/历史、设置与稳定错误码；setup 打开失败和 blocking worker join 失败未在 GUI 中触发。

## 测试

| 范围 | 位置 | 数量与覆盖 |
| --- | --- | --- |
| facade 集成 | `crates/iw-core/tests/core.rs` | 17：字段/来源/文档/revision/chunk、回滚、重启、CJK/英文、候选窗去重、limit、软删除、映射、线程共享，以及分类列表/检索、分类计数与非法类别 |
| 文件收入 | `crates/iw-core/tests/files.rs` | 11：managed/reference、去重、真 parse/搜索/重开、无 enqueue、错误脱敏、事务回滚、坏对象、设置切换与真实 OCR |
| RAG 与模型 | `crates/iw-core/tests/rag.rs` | 15：离线 capture→embed→hybrid/ask/重开、文件 parse+embed、失败重试/恢复、向量管理、provider/独立密钥/草稿操作与脱敏、embedding page/catalog 与未安装拦截 |
| 内置向量模型 | `crates/iw-core/src/embedding_models.rs` 内联 | 5：多文件下载+清单+状态、SHA 不符不安装、取消保留 `.part`、单活动下载/禁止删除、未知 id || 分块与分类 | `crates/iw-core/tests/text.rs` | 13：标题、长段落、Unicode span、chunk cap、不丢正文、关键词与扫描上限 |
| Agent 集成 | `crates/iw-core/tests/agent.rs` | 7：真库离线 capture→process→agent_ask、no_answer、流式事件/历史、重开、分页排序、未知/非法输入、llm_unavailable、启动回滚与完成 best-effort |
| Agent 内联 | `crates/iw-core/src/agent.rs` | 7：provider 注入的增量流式/取消保留文本/关闭清理、写工具默认拒绝与审计脱敏、确认写入、确认缺失、revision 冲突不写、InfoPort 工具 JSON |
| 流水线集成 | `crates/iw-core/tests/pipeline.rs` | 9：文本/URL/修订入队、解析幂等、无模型四阶段、详情结果/日志/错误与重开、设置严格校验、叙事按条目/分页投影与非法 limit、默认 WorkerPool |
| 实体向量检索 | `crates/iw-core/tests/rag.rs` | 16：新增 `semantic_entity_search_reads_pipeline_entity_vectors`（分类/叙事命中、usage count、未知 kind/空查询）；其余 RAG 用例不变 |
| 导出 | `crates/iw-core/src/export.rs` | 1：确定性、当前产物、关键形状、无 `any`/陈旧文件；含流水线 DTO 与 durationMs=null |
| 存储事务 | `crates/iw-storage/tests/index.rs` | 17：含事务内提交、调用方失败、故障 chunker、ready/幂等/委托一致性 |
| 全仓门禁 | `scripts/check.cmd` | 2026-12-03 rustfmt 与 clippy 通过，106 条 `test result: ok` 朴素求和 workspace **1691 passed / 0 failed / 0 ignored**（含多进程子进程重复输出 3 条既有口径）；桌面 Rust **20 passed** |

真实 WebView 验证使用独立 `target/` 数据目录：文本收入→列表可见→详情正文→搜索命中→关闭重开→列表与搜索仍命中，全部通过；未生成 Python `runtime/core.json`。截图与 UI Automation 脚本保存在 `target/m15-*` 测试产物中。

## 变更记录

- 2026-12-03（审查修正）：`semantic_entity_search` 的 `total` 改用 `live_entity_count`，命中里丢弃已停用的分类/标签与已删除叙事；`entity_demo` 改为 `#[ignore]`（opt-in，不再作为"通过"的空测试计入）；`tests/rag.rs` 实体检索用例补陈旧行断言。涉及 `crates/iw-core/src/rag.rs`、`tests/{rag,entity_demo}.rs`；验证：`cargo test -p iw-core --test rag` **16 passed**、workspace **1720 passed / 1 ignored**。

- 2026-12-03：新增 `semantic_entity_search`（分类/标签/叙事实体近邻检索），`PipelineHandler` 注入 embedding provider 供 `semantic_index` 使用；流水线设置/详情适配四道工序；新增 `crates/iw-core/tests/entity_demo.rs`（opt-in，真实 bge-m3 生成前后对比 JSON）。涉及 `crates/iw-core/src/{rag,core,pipeline,export}.rs`、`tests/{rag,pipeline,entity_demo}.rs`、`desktop/src/test/fixtures/pipeline-definitions.json`；验证：`cargo test -p iw-core` 通过、workspace **1710 passed / 0 failed**、桌面 Rust **20 passed**。

- 2026-12-03：向量重建新增 chunk 级进度：`IwCore` 持有非持久化 `EmbeddingRebuildProgress` 状态，`rebuild_vector_index` 通过 storage `rebuild_with_progress` 回调更新，新增 `vector_rebuild_progress()` 与 Tauri `get_vector_rebuild_progress`；进度在重建结束后置 inactive，完成数对齐总数。新增 `EmbeddingRebuildProgress` DTO（generated 78 文件）。涉及 `crates/iw-core/src/{core.rs,rag.rs,dto.rs,export.rs}`、`desktop/src-tauri/src/{lib.rs,commands/embedding.rs}`；验证：core RAG rebuild 测试通过、desktop Rust **20 passed**。

- 2026-12-02（审查修正）：通用 `update_rag_settings` 在 embedding 变化时同样 `clear_embedder_cache()`（避免切走后 ONNX 会话常驻）；模型下载落盘改为 `flush + sync_all` 后再 rename；真实 bge-small 下载端到端验证通过（24,343,727 B、5/5 SHA 一致、installed/verify/重建/向量写入）。涉及 `crates/iw-core/src/{rag.rs,embedding_models.rs}`；验证：`cargo test -p iw-rag --lib` **28 passed**、`--test settings` **49 passed**、`--test remote_embeddings` **23 passed**、`iw-storage --test vectors` **39 passed**。

- 2026-12-02：新增内置 ONNX 向量模型管理 `embedding_models.rs` 与 embedding facade/typed DTO：下载（三源回退、Range 续传、SHA-256、清单原子写）、取消/进度、删除、校验；`save_embedding_settings` 保存不重建，向量重建独立触发；启动/worker/检索通过 `embedder()` 使用 `<data>/models/embeddings` 并共享进程级会话。远端 embedding 的候选/计数按 `is_remote()` 过滤 local_only。涉及 `crates/iw-core/src/{embedding_models.rs,rag.rs,core.rs,admin.rs,dto.rs,export.rs,lib.rs}`；验证：`cargo test -p iw-core --lib embedding_models` **5 passed**、facade 用例 **1 passed**、desktop Rust **20 passed**、全 workspace **1690 passed / 0 failed**。

- 2026-12-02：新增 `list_in_category`/`search_in_category`（分别在 ListQuery/SearchFilters 阶段过滤）、`desktop_list_categories` 与 `desktop_list_narratives`；新增 `CategorySummary` 导出，叙事分页与按条目读取共用映射。主代理预审修正测试 source kind、补删空分类断言。涉及 `crates/iw-core/src/{core,pipeline,dto,export}.rs`、`tests/{core,pipeline}.rs`、`desktop/src/bridge/generated/**`；验证：`cargo test -p iw-core` **167 passed**、69 个绑定逐字节一致、workspace **1674 passed**。
- 2026-12-02：架构优化 Phase 2 收尾：agent 6 条（ask/receipt/event page/cancel/session list/detail）与 parsing status 完成 typed wire；`RunPayload::Final` 改存 `AgentResultWire`，`desktop.rs` 的 `decode_wire` 全部删除（含函数定义），`wire_contract` 冻结值未变。涉及 `crates/iw-core/src/{wire.rs,agent.rs,desktop.rs,models.rs}`、`crates/iw-parsing/src/{builtin,lib}.rs`；验证：workspace **1669 passed / 0 failed**、`iw-core` **163 passed**、桌面 Rust **16 passed**、前端 **15 files / 164 passed** + typecheck。
- 2026-12-02：架构优化 Phase 2 Batch B：新增 `wire.rs`，为 model 组引入 snake_case wire 结构体（`ModelSettingsWire`/`ModelProviderWire`/`ModelListWire`/`ModelProbeWire`）与 `From<Wire> for Dto`；`model_settings`/`save_model_providers`/`update_model_provider_key`/`list_models`/`test_model` 改为 `to_value(wire)`，桌面这 5 条路径删除 `decode_wire`（剩 agent 6 + parsing 1）；export 新增 `--fixtures` 导出 `pipeline-definitions.json`/`whisper-catalog.json` 并加逐字节一致性门禁。涉及 `crates/iw-core/src/{wire.rs,rag.rs,desktop.rs,export.rs,bin/export.rs}`、`desktop/src/test/fixtures/**`；验证：`cargo test -p iw-core` **163 passed**、workspace **1669 passed / 0 failed**、前端 **149 passed** + typecheck。
- 2026-12-02：架构优化 Phase 2：`WORKER_JOB_TYPES` 固定数组改为从 `iw_domain::enums::JOB_TYPE_SPECS` 过滤 `worker` 得到（仍 7 种、顺序不变）；新增 `tests/wire_contract.rs`，冻结桌面 `decode_wire` 所依赖的 6 组 Value 接口顶层 key 集（item/job/agent/model/parsing/memory），作为 typed wire 重构基线。涉及 `crates/iw-core/src/core.rs`、`crates/iw-core/tests/wire_contract.rs`；验证：`cargo test -p iw-core` **162 passed**、workspace **1668 passed / 0 failed**、桌面 Rust **16 passed**、前端 **149 passed** + typecheck。
- 2026-12-01：架构优化 Phase 0：补齐 `Job`/`ItemType`/`SecurityLevel`/`CloudPolicy`/`StorageMode` re-export，`iw-cli` 不再直连下层 crate；修正 `dto.rs` 中 `cloud_policy` 默认值注释（`local_only` → `cloud_allowed`）与 `capture_url` 会入队 `process_pipeline` 的说明，并重生 2 个 TS 绑定；新增 `tests/export_contract.rs`，要求 `dto.rs` 中每个 `TS` 派生类型都出现在 generated index（已用临时 DTO 探针验证门禁会变红）。涉及 `crates/iw-core/src/{lib.rs,dto.rs}`、`desktop/src/bridge/generated/{CaptureTextInput,CaptureFileInput}.ts`、`crates/iw-core/tests/export_contract.rs`；验证：`cargo test -p iw-core` **155 passed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）。
- 2026-12-01：新增 `desktop_delete_item`（软删除 + 清理 pipeline 关系/agent 叙事成员）与一次性孤立叙事回填迁移；流水线现在为无关系 target 生成单条叙事。涉及 `crates/iw-core/src/{dto,core,export,narrative_backfill}.rs`、`crates/iw-storage/src/repositories.rs`、`desktop/src-tauri/src/{bridge,lib}.rs`；验证：全 workspace **1657 passed / 0 failed / 0 ignored**、桌面 Rust **16 passed**、前端 **147 passed** + typecheck/build。
- 2026-12-01：云端默认改为 `cloud_allowed`（text/url/file 三处收入）；新增一次性迁移 `cloud_policy_default_v1`：旧 `local_only` 条目迁移并补跑 pipeline、存储 `allow_cloud` 翻开、标记与入队同事务；新增 `desktop_narratives_for_item`、`desktop_pipeline_model`/`desktop_update_pipeline_model` 与 `pipeline_chat_provider`（流水线专用模型，失效回退活动模型）。涉及 `crates/iw-core/src/{dto,pipeline,pipeline_model,rag,core,cloud_migration,export}.rs`、`crates/iw-storage/src/{db,repositories}.rs`、`crates/iw-jobs/src/queue.rs`、`crates/iw-pipeline/src/registry.rs`、`desktop/src-tauri/src/{bridge,lib}.rs`；验证：全 workspace **1647 passed / 0 failed / 0 ignored**、桌面 Rust **15 passed**、前端 **141 passed** + typecheck/build；旧二进制→新二进制的真实模型迁移 smoke 通过（3 条 local_only 迁移后分类/叙事成功）。
- 2026-12-01：`CaptureTextInput` 与 `update_item` 支持 `cloud_policy`（`local_only`/`cloud_allowed`），`LibraryItem` 增加 `cloud_policy` 投影；`update_item` 在同一事务内通过 `repositories::update_item_cloud_policy` 写该列，失败整体回滚。涉及 `crates/iw-core/src/{dto,core,agent}.rs`、`crates/iw-storage/src/repositories.rs`、`desktop/src/bridge/generated/{CaptureTextInput,LibraryItem}.ts`；验证：`cargo test -p iw-core` 通过（export 测试已随生成类型更新）、`scripts\check.cmd` 通过、全 workspace **1627 passed / 0 failed / 0 ignored**。
- 2026-11-30：新增 `relations_for_item` facade（按 item 读取无向关联，非法 id → validation_error、未知 UUID → 空列表，不触发重建），供 MCP `info_relations_for_item` 使用；单测覆盖双端命中与内容。涉及 `crates/iw-core/src/pipeline.rs`；验证：`cargo test -p iw-core pipeline` **11 passed**、`scripts\check.cmd` 通过、全 workspace **1611 passed / 0 failed / 0 ignored**。
- 2026-11-30：接入 `iw-pipeline`：文本/URL/修订/解析同事务 Outbox、默认 WorkerPool 真实 handler、活动 provider/SecretFile 装配、流水线设置与任务详情、叙事读取和 62 个 ts-rs 产物；自定义设置值 Deserialize 兼容 arbitrary precision。涉及 `crates/iw-core/`、`desktop/src/bridge/generated/`；验证：pipeline 集成 **7 passed**、全 workspace **1605 passed / 0 failed / 0 ignored**。
- 2026-11-30：修复「同一文件重复收入产生重复 item 与重复解析任务」——`capture_file` 写入前按规范化路径 + storage_mode + SHA-256 反查已有未删除条目，命中则直接返回原条目且 `job_id=None`；新增回归测试 `recapturing_the_same_file_folds_into_the_existing_item`（含内容变化、managed/reference 区分两个反例）。期间抓到并修正一处越界：初版未区分 storage_mode 导致 CLI 既有用例 `add_file_managed_and_reference_and_add_url` 失败，已补 mode 条件。涉及 `crates/iw-core/src/core.rs`、`crates/iw-core/tests/files.rs`、`crates/iw-storage/src/repositories.rs`；验证：`scripts\check.cmd` → rustfmt / clippy / cargo test **全部通过**（files 12/12，含新用例）。
- 2026-11-29：M8 T1 按 M7 实际状态更新本文件的命令/facade 清单、记忆端口、WorkerPool/CLI/MCP 接线与已知限制；删除 Python 实现后不再引用旧 `src/infoworld` 当前路径。涉及 `docs/modules/rust-core.md`；验证：全仓门禁见 round17。
- 2026-11-29：M7 交付 32 个桌面 command 的 core 侧 facade、CLI/MCP 用例、默认 WorkerPool 生命周期与 whisper 模型获取；core **115 passed**，全仓 **1491 passed**。
- 2026-11-29：M6 交付 core 记忆 facade、真实 Agent MemoryReadPort、入口事件与四个维护 handler；支持设置/事件/条目/确认/遗忘/快照/维护与重开。验证：core **74 passed**、iw-memory **229 passed**、iw-agent **191 passed**、全仓 **1393 passed**；真实 GUI/CLI/MCP 未验证。
- 2026-11-29：M5 T6 完成 Agent 规格审计与全量回归：Python `test_agent_*` 173 个测试函数/参数化 **249 passed**，Rust workspace **1156 passed**，桌面 Rust **59 passed / 1 ignored**，前端 **86 passed** 与 typecheck；主代理关闭门禁与文档已同步。真实 Channel/React 与远端 provider 未验证。
- 2026-11-29：M5 T5 交付 core Agent 组合：`CoreInfoPort`（InfoPort，MemoryReadPort 留 None）、`AgentRuntime`（真实 AgentService/审计/运行注册表/历史）、`agent_ask/start/events/cancel/audit` 与历史 facade、默认只读与显式写确认、乐观并发 update、shutdown/Drop 取消等待；RAG 检索/问答抽成共享函数、capture 用例抽成共享函数。涉及 `crates/iw-core/`；验证：agent 集成 **7**、agent 内联 **7**、core **65 passed**、iw-agent **191 passed**、全仓 **1155 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过；真实远端 provider 与桌面 Channel 未验证。
- 2026-11-29：M4 交付 core RAG facade、双 handler worker、capture_text 同事务 embed 入队、provider/独立密钥生命周期与草稿模型操作；主代理修复派生 embed 与 source parse 的同优先级顺序风险，固定 DERIVED_JOB_PRIORITY=-1。涉及 `crates/iw-core/`、`crates/iw-parsing/src/handler.rs`；验证：core **51 passed**、workspace **950 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**；真实远端与桌面 GUI 未验证。
- 2026-11-29：M3 交付 `capture_file`、`process_jobs`、managed/reference 持久化、item+job 同事务、真实 handler 与设置重载；core 改用 iw-parsing chunker/classification。涉及 `crates/iw-core/`、`desktop/src-tauri/Cargo.lock`；验证：core **37 passed**、workspace **711 passed**、Python **1162 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**；桌面文件 GUI 与真实 whisper 未验证。
- 2026-11-28：M1.5 交付 `IwCore` 文本收入/列表/搜索/详情、单事务活动代际索引、结构分块与分类、ts-rs DTO/export；桌面完成真实重启竖切。涉及 `crates/iw-core/`、`crates/iw-storage/src/index.rs`、`desktop/src/bridge/generated/`；验证：`scripts\check.cmd` → workspace **316 passed / 0 failed**，隔离 WebView GUI 流程通过。
