# 模块：后台任务（jobs）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-jobs.md`](rust-jobs.md)。**

> 代码位置：`src/infoworld/jobs/`
> 相关设计：[总体设计](../information-butler-design.md) §12.1–§12.3、§6.4；[IPC 契约](../ipc-contract.md) §5、§6；[实施计划](../implementation-plan.md) §1（迭代 1/2）；[后台整理 Agent 设计](../background-organization-agent-design.md)（目标，未实施）
> Rust 对应层：M2 的 `iw-jobs` 队列、命名锁、handler 与 WorkerPool 见 [`rust-jobs.md`](rust-jobs.md)。本文件只描述 Python jobs，不能据此认为真实 Rust parse/embed/memory handler 已接入。

## 职责与边界

- 持久化、可恢复的本地任务队列，承载 `parse_document`（把登记文件解析为规范文本）、`embed_document`（为当前 revision 建向量）两类条目任务，以及 `memory_bootstrap`/`memory_rebuild`/`memory_verify`/`memory_cleanup` 四类全局记忆维护任务。
- 负责任务状态机、优先级、幂等键、租约、重试退避、崩溃恢复、进度、取消/重试，以及 Outbox 式入队接口。
- 执行层只读数据库中登记的 item/asset/source，调用 `parsing` 注册表与 `storage` 仓储，在同一事务写规范文本、FTS、分块与分类，向量作为派生数据在其后刷新；记忆任务不含公式，只委托注入的 `memory_runner`。
- 不负责：解析器实现与格式支持（`parsing/`）、文件收入与对象存储（`services/`、`storage/`）、常驻调度线程（`runtime/worker.py`）、IPC 方法暴露（`ipc/`）、记忆计算（`memory/`）。
- Worker 不接受调用方传入的文件路径，条目任务只引用 `item_id`；记忆任务是全局 subject（`memory_global`），只带 `subject_id`，绝不伪造 item UUID；失败只记录在任务上，从不删除或修改原始资产/来源。
- 任务表与核心元数据同库（`infoworld.db`），但 `jobs`/`job_metadata` 使用独立的 `JOB_SCHEMA_VERSION`（现为 2），不改核心 `SCHEMA_VERSION`（现为 5）。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/jobs/models.py` | `Job`、`JobStatus`、`JobType`（含 4 个 memory 类型）、`MEMORY_JOB_TYPES`、`SUBJECT_TYPES`、`EnqueueResult`，字段校验/上限与 `to_dict`。 |
| `src/infoworld/jobs/queue.py` | `JobQueue`：条目入队 / `enqueue_memory`、查询与 `subject_type` 过滤、领取、租约、进度、成功/失败/取消/重试、过期租约回收、重试退避。 |
| `src/infoworld/jobs/repository.py` | `jobs` v2/`job_metadata` DDL、版本与 v1→v2 表重建、全部参数化 SQL 与条件更新。 |
| `src/infoworld/jobs/worker.py` | `ProcessingService`（别名 `Worker`）：领取并执行 parse/embed 任务与委托的记忆任务，读写存储、错误映射。 |
| `src/infoworld/jobs/errors.py` | `JobError`、`JobNotFoundError`、`JobStateError` 与稳定错误码。 |
| `src/infoworld/jobs/__init__.py` | 导出队列、模型、Worker 与默认常量。 |

## 当前实现

### 任务模型与状态
- `Job` 字段：`id`、`item_id`（可为 `NULL`）、`type`、`status`、`idempotency_key`、`priority`、`attempts`、`max_attempts`、`lease_expires_at`、`next_attempt_at`、`progress`、`error_code`、`error_message`、`created_at`/`updated_at`/`started_at`/`finished_at`，以及 v2 新增的 `subject_type`、`subject_id`、`item_revision`、`index_generation`、`embedding_generation`；`to_dict` 输出蛇形 JSON 与 UTC 时间戳（五个 v2 字段也在其中）。
- `JobType`：条目任务 `parse_document`、`embed_document`，记忆任务 `memory_bootstrap`、`memory_rebuild`、`memory_verify`、`memory_cleanup`；`ITEM_JOB_TYPES` 与 `MEMORY_JOB_TYPES` 各自给出允许的 subject 集合。`JobStatus`：`queued`、`running`、`retry_wait`、`succeeded`、`failed`、`cancelled`；`TERMINAL_JOB_STATUSES` 与 `ACTIVE_JOB_STATUSES` 分别定义终态与活动态。
- 校验：`max_attempts` 1–100（默认 3）、`priority` -1000–1000、`subject_id` ≤300 字符、幂等键 ≤300 字符、错误码 ≤100、错误消息 ≤1000、`progress` 0–100；`attempts <= max_attempts`；`subject_type` 只能是 `item|memory_global`；时间必须为 UTC 且 `updated_at >= created_at`。
- subject 规则：条目任务必须 `subject_type='item'`、`item_id` 为 UUID、`subject_id` 缺省等于 `item_id`（不一致拒绝）；记忆任务必须 `subject_type='memory_global'`、`item_id` 为空、`subject_id` 非空，且三个能力版本全为空（`memory jobs must not claim item capability versions`）。
- 持久化：`jobs` v2 表含 `item_id` 外键 `ON DELETE CASCADE`、`UNIQUE(idempotency_key)`、状态/范围 CHECK，以及领取、按 item、按状态、按 subject 四个索引；三条跨字段 CHECK：①`parse_document`/`embed_document` 必须 item subject 且 `subject_id = item_id`；②四个 memory 类型必须 `memory_global` 且无 `item_id`/`item_revision`/`index_generation`/`embedding_generation`；③`subject_type='memory_global'` 时 `item_id` 必须为 `NULL`。`JOB_SCHEMA_VERSION = 2` 存于 `job_metadata`，读到更高版本抛 `SchemaError`。
- 版本元数据：`job_metadata` 还写 `initialized_at`，迁移时写 `migrated_at`/`migrated_from`；表形状（是否含 `subject_type`/`subject_id`）与元数据版本都参与判定，形状优先。

### v1→v2 迁移（表重建）

- `JobRepository.ensure_schema` 整体在 `database.transaction()`（`BEGIN IMMEDIATE`）内执行：先建 `job_metadata`，读 `schema_version`，高于 2 直接 `SchemaError`。
- 无 `jobs` 表 → 直接建 v2 并写 `schema_version=2`、`initialized_at`。
- 表已是 v2 形状 → 只补建索引；元数据缺失时补写 `schema_version` 与 `initialized_at`，版本落后时补写 `schema_version` 与 `migrated_at`，不再重建。
- v1 形状（缺 `subject_type`/`subject_id`）→ 表重建：读出全部旧行 → `DROP TABLE IF EXISTS jobs_v2` → 建 `jobs_v2` → 逐行复制（`subject_type='item'`、`subject_id=item_id`；`item_revision` 只在旧默认幂等键形如 `<type>:<item_id>:r<revision>` 时可证明，其余保持 `NULL`）→ 校验复制的行数等于源行数 → `DROP TABLE jobs` → `ALTER TABLE jobs_v2 RENAME TO jobs` → 重建四个索引 → 写 `schema_version=2`、`migrated_at`、`migrated_from`。
- 任一步失败（唯一键冲突、旧值越界、行数校验不一致）都在 `DROP TABLE jobs` 之前抛出，整个事务回滚，旧 v1 表原样保留；因此迁移是原子的、不丢行、不静默清零。

### 入队、幂等与去重
- `JobQueue.enqueue(item_id, job_type=parse_document, priority=0, max_attempts=3, idempotency_key=None)` 在事务内确认 item 存在且未删除，再按默认键 `<type>:<item_id>:r<current_revision>` 查重；已存在时返回原任务（`created=False`），`insert_if_absent` 另以 `ON CONFLICT(idempotency_key) DO NOTHING` 兜底。条目任务固定 `subject_type='item'`，新建时写入 `item_revision=current_revision`；`index_generation`/`embedding_generation` 不在入队时填写，保持 `NULL`。
- `JobQueue.enqueue_memory(job_type, *, subject_id="global", algorithm_version="memory-v1", priority=0, max_attempts=3, idempotency_key=None, now=None)`：只接受 `MEMORY_JOB_TYPES`；默认键 `<type>:memory_global:<subject_id>:<algorithm_version>`，同一轮重复入队/重试折叠到既有任务，算法版本变化自然排队新一趟；同键被其他 type/subject 占用 → `job_state_error`。记忆任务 `item_id=NULL`、三个能力版本全 `NULL`。
- `list_jobs(..., subject_type=...)` 与 `count(..., subject_type=...)` 支持按 `item|memory_global` 过滤（`subject_type` 非法值由 `ValidationError` 拒绝）；`list_jobs` 保持 `status/item_id/job_type/subject_type/limit/offset` 组合。
- 显式键被另一 item/type 占用时抛 `job_state_error`，details 带 `existing_item_id`/`requested_item_id`；`enqueue_item` 只接受 `item_id`，不保存路径。
- `documents` 表 `UNIQUE(item_id, revision)`；Worker 提交前再次检查当前 revision 是否已有文档，避免崩溃重试重复生成。

### 领取、优先级与调度
- `claim_next(now, lease_seconds=300, job_type=None)` 在 `BEGIN IMMEDIATE` 事务中选出 `queued`/`retry_wait` 且 `next_attempt_at IS NULL OR <= now` 的任务，按 `priority DESC, created_at ASC, id ASC`；随后条件 UPDATE 置 `running`、`attempts+1`、`started_at=COALESCE(started_at, now)`、写租约并清空错误与 `next_attempt_at`。
- `run(max_jobs)` 先 `recover_expired_leases`，循环 `process_next`；遇到活动状态（如 `retry_wait`）或重复 id 即结束，`process_next` 空闲返回 `None`。
- `renew_lease`、`update_progress`、`fail` 只允许 `running`；`succeed` 对已 `succeeded` 幂等、其余非 `running` 抛错；`cancel` 允许 `queued`/`retry_wait`/`running`。所有更新都带状态条件，冲突抛 `job_state_error`。

### 重试、失败与租约恢复
- `fail(retryable=True)` 且 `attempts < max_attempts` → `retry_wait`，`next_attempt_at = now + delay`；`delay = retry_base_seconds * 2^(attempts-1)`（指数最多 16 次方）并封顶 `max_retry_seconds`（默认基 30s、上限 3600s）。否则或不可重试 → `failed`，清空租约并写 `finished_at`。
- `reclaim_expired_leases(now)` 只处理租约已过期的 `running`：`attempts >= max_attempts` 转 `failed`，否则转 `retry_wait` 并令 `next_attempt_at=now`，错误码固定 `lease_expired`；返回处理数。
- `cancel`：`queued`/`retry_wait`/`running` → `cancelled` 并写 `finished_at`；重复取消幂等；`succeeded`/`failed` 取消抛 `job_state_error`。运行中任务在下一个阶段边界停止（解析完成、提交文档之前）。
- `retry`：`failed`/`cancelled`/`retry_wait` → `queued`，默认 `reset_attempts=True` 清零 attempts、错误与 progress；`queued` 原样返回；其他状态抛 `job_state_error`。

### 执行与存储交互
- `_execute_parse`：只读事务读取 item/assets/sources/documents；`secret` 条目直接 `secret_item_skipped`；已有当前 revision 文档则成功；取第一个非 inline 资产，无则 `no_source`。
- 读取：managed 先校验 `ObjectStore.is_valid_key`、对象存在再用 `path_for`；reference 只取该 item 登记的第一个 `SourceKind.FILE` 绝对路径。读前检查 `max_input_bytes` 与普通文件，读后按实际长度复查；解析在写事务之外执行。
- 提交：重新检查任务仍为 `running`、item revision 未变、当前 revision 无文档；同一事务写 `documents`（含 FTS）、刷新分类（`update_classification` 同时写类别/标签/格式）、写分块与 `chunks_fts`。进度阶段为 20/70/90，成功为 100。
- 失败映射：`ParsingError` 用其 `code` 与 `retryable`；`ItemNotFoundError`/`ObjectStoreError` 及其他 `InfoWorldError` 不可重试；未预期异常记为 `internal_error` 且可重试；非法错误码回退 `processing_error`；并发取消时返回当前持久状态而不覆盖。
- `embed_document`：无 manager/embedder 或 provider 不可用为 `embedding_unavailable`；无当前文档时视为成功（正文可能尚未解析完成）；`index_document` 失败按 `embedding_provider_error` 决定是否重试。
- 记忆任务：`_execute` 对 `MEMORY_JOB_TYPES` 走 `_execute_memory`，把任务交给 `ProcessingService(memory_runner=...)` 注入的 runner；未注入时以**不可重试**的 `memory_unavailable` 失败（配置缺口，不永久重试），runner 返回非 `Job` → `memory_invalid_result`。本模块不解释记忆公式，进度与状态仍由队列持久化；`InfoService.process_jobs` 注入 `memory_runner=self._memory.run_job`。

### 对外集成
- `InfoService.enqueue_item/get_job/list_jobs/job_counts/cancel_job/retry_job/process_jobs` 是对外门面；`process_jobs` 每次构造 `ProcessingService`，共享数据库、对象库、队列、索引、注册表，并注入 `memory_runner=self._memory.run_job`。
- `ApplicationAPI.list_jobs` 批量补齐 `item_title`/`item_type`，并容忍全局任务：`item_id` 为空时跳过条目查询，`item_title`/`item_type` 为 `null`；`ApplicationAPI.capture_file` 在同一事务入队并返回 `job_id`。IPC 契约 §5 暴露 `get_job`/`list_jobs`/`job_counts`/`cancel_job`/`retry_job`；`process_jobs` 默认不对普通核心请求开放，由内部调度调用。
- `runtime/worker.py` 的 `WorkerScheduler` 在独立 daemon 线程按 0.5s 间隔或 `wake()` 调用 `process_jobs(max_jobs=10)`；任务计数进入 `core.status` 的 `jobs`；`memory_status` 的 `jobs` 段同样从 `jobs` 表按 `memory_*` 类型聚合（表缺失时返回空，不抛错）。

## 不变量与安全约束

- 幂等：条目任务的同一 `(type, item, revision)` 最多一个任务；记忆任务的同一 `(type, memory_global, subject_id, algorithm_version)` 最多一个任务；重复入队返回已存在任务；崩溃后重领不会重复生成文档（唯一约束 + 提交前复查）。
- subject 隔离：记忆任务没有 `item_id` 外键与能力版本，不随条目删除级联，也不参与条目解析/嵌入；条目任务不能声明 `memory_global`，记忆任务不能占用 item UUID。
- 版本独立：`job_metadata.schema_version` 与核心 `schema_migrations`/`user_version` 各自演进，jobs v1→v2 在单事务内表重建，失败整体回滚并保留旧表；核心 v4→v5→v6 由 `storage/database.py` 负责，两者任一失败都不推进自己的版本。
- 租约与状态机：所有状态更新都是带 `WHERE status=...` 的条件更新；过期租约只会把 `running` 转 `retry_wait` 或 `failed`；终态任务不能再成功/失败，只能经 `retry` 重新排队。
- 原子性：任务状态变更在事务中完成；文档、FTS、分块、分类（类别/标签/格式）同事务提交；解析在事务外，失败不回滚已提交文档（提交后崩溃由“已有文档则成功”收敛）。
- 不丢原文：失败只写错误码与截断消息，不删除/修改资产、来源或原始对象。
- 输入边界：Worker 只读数据库登记来源，拒绝非绝对 reference 路径、非普通文件、缺失对象与超限输入；managed 键必须通过 `ObjectStore` 校验。
- 秘密：`secret` 条目不解析、不嵌入（`secret_item_skipped`）。
- 数据最小化：任务表只存任务元数据与错误文本，不存正文或文件路径；`error_message` 是解析器/Worker 的截断文本。

## 已知限制

- 任务模型没有 `dependencies` 字段（设计 §12.1 列出）。与设计差异：当前只支持独立任务，无 DAG 依赖。
- 无全局暂停、按类型暂停或“仅空闲时运行”（设计 §12.2）；`implementation-review-round4.md` §5 记录“暂停”未开始，round5 的任务中心也只交付取消/重试。
- 无自动心跳：`renew_lease` 已实现但 `ProcessingService` 从不调用。与设计 §12.1“租约和心跳”差异；`implementation-review.md` §2（IW-3）记录“没有长任务自动心跳”。
- 无任务日志、阶段与耗时字段（设计 §12.2），只有 `progress` 与 `error_code`/`error_message`。与设计差异。
- 失败分类只有 `retryable` 布尔与错误码，没有独立的“需用户处理”类型（设计 §12.1）。与设计差异。
- 优先级字段存在，但 `ApplicationAPI.capture_file` 与 IPC 未暴露 `priority`，正常入口一律以 0 入队。与设计 §12.2 的高/普通/低三档调度差异（源码观察）。
- 单 Worker 线程、单资产：一次解析只取第一个非 inline 资产；URL 条目不抓取，若被显式入队会以 `no_source` 失败（`implementation-review.md` §2 IW-3 的多资产/URL 抓取遗留项）。
- 取消只能在解析阶段边界生效，无法中断已进入的单个解析库调用（`implementation-review-round5.md` §4）。
- 未验证：多 Worker 并发争抢同一数据目录时的吞吐与公平性；当前常驻核心只启动一个调度线程，源码未提供多 Worker 配置。
- 新入队任务只填 `item_revision`，`index_generation`/`embedding_generation` 恒为 `NULL`，完成度对这些任务按 `unknown` 处理，不把缺失版本当成功。
- 记忆长任务没有暂停/续跑/心跳：`memory_rebuild`/`memory_verify`/`memory_cleanup` 单趟有界执行（重建需求默认上限 500 条、`verify` 默认 100 条），取消只在任务边界生效，不能中断已开始的批量刷新或存在性探测。
- 未验证：多进程同时打开同一数据目录时的 v1→v2 迁移竞争；也未在数万行规模实测表重建耗时（迁移在单事务内复制全部行并做行数校验）。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_jobs_queue.py` | schema 独立与幂等；入队幂等、默认键、跨 item 键冲突；优先级与 attempts；重试计划/耗尽与不可重试终态；状态守卫；取消/重试；过期租约恢复；进度与续租；列表/计数/查找；非法参数；外层事务回滚；重开持久化。 |
| `tests/test_jobs_worker.py` | managed/reference 解析与检索；Markdown/JSON 插件；已有 `core.text` 跳过；未知格式/编码/输入/文本超限保留原文；崩溃与提交后崩溃恢复不重复；排队/运行中取消；缺失来源/对象、secret、已删条目；引用仅读登记来源；URL 无资产；优先级顺序；非法错误码回退。 |
| `tests/test_integration_jobs.py` | 文件收入与任务同事务；enqueue 失败回滚条目；API 收入→处理→可搜索；CLI `jobs`/`process`/`retry` 与错误码；MCP 命中带 `source_locator`。 |
| `tests/test_api_application.py` | `job_counts` 各状态精确计数；任务中心 DTO 的取消/重试/处理及 `item_title`/`item_type`。 |
| `tests/test_cli_commands.py` | `cancel` 命令把排队中的文件任务标记为 `cancelled`。 |
| `tests/test_ipc_pipe.py` | 常驻核心后台 Worker 无需客户端调用 `process_jobs` 即解析文件；重启后文档与任务不重复。 |
| `tests/test_jobs_v2.py`（19） | 新库建为 v2；三条跨字段 CHECK 拒绝非法 subject 组合；v1 表重建且逐行保留；迁移失败回滚并保留旧表；更高元数据版本拒绝；空 v1 库升级；v2 表 + 落后元数据只补版本；旧幂等键与条目查询不变；`enqueue_memory` 全局与幂等；`enqueue_memory` 参数校验；记忆任务租约/重试行为不变；`Job` 模型拒绝非法 subject；未注入 runner → `memory_unavailable`；注入 runner 执行成功；runner 返回值/可调用性校验；注入 runner 不影响 parse 任务；v2 上真实 parse 成功；`ApplicationAPI.list_jobs` 容忍全局任务；`MEMORY_JOB_TYPES` 覆盖全部 memory 类型。 |

## 变更记录

- 2026-11-28：解析提交后的分类刷新同时写独立 `format`（来自资产 MIME/原文件名），`update_classification` 改为三列更新；涉及 `src/infoworld/jobs/worker.py`、`src/infoworld/storage/repositories.py`、`tests/test_services_files.py`；验证：`pytest -q tests/test_services_files.py` → 通过（见本轮总体验证记录）。
- 2026-11-28：新增[后台知识整理 Agent 目标设计](../background-organization-agent-design.md)，规划整理意图 Outbox、`organize_item`、jobs v3 fencing token、独立 Agent worker lane 与恢复语义；**仅设计，未实施新任务类型或 schema**；涉及 `docs/background-organization-agent-design.md`、`docs/README.md`、本文件；验证：`git diff --check` 与自定义 Markdown 链接/JSON/围栏检查 → 通过（仅文档，未跑代码测试）。
- 2026-11-27：jobs schema 升到 v2（通用 `subject_type/subject_id`、能力版本字段、四个 memory 任务类型、v1→v2 表重建迁移与行数校验），新增 `enqueue_memory`/`subject_type` 过滤与 `ProcessingService(memory_runner=...)` 记忆任务委托；涉及 `src/infoworld/jobs/{models,repository,queue,worker,__init__}.py`、`src/infoworld/api/application.py`（`list_jobs` 容忍空 `item_id`）、`tests/test_jobs_v2.py`；验证：`pytest -q tests/test_jobs_v2.py` → 19 passed，`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

