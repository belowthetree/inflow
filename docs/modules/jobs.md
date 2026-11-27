# 模块：后台任务（jobs）

> 代码位置：`src/infoworld/jobs/`
> 相关设计：[总体设计](../information-butler-design.md) §12.1–§12.3、§6.4；[IPC 契约](../ipc-contract.md) §5、§6；[实施计划](../implementation-plan.md) §1（迭代 1/2）

## 职责与边界

- 持久化、可恢复的本地任务队列，承载 `parse_document`（把登记文件解析为规范文本）与 `embed_document`（为当前 revision 建向量）两类任务。
- 负责任务状态机、优先级、幂等键、租约、重试退避、崩溃恢复、进度、取消/重试，以及 Outbox 式入队接口。
- 执行层只读数据库中登记的 item/asset/source，调用 `parsing` 注册表与 `storage` 仓储，在同一事务写规范文本、FTS、分块与分类，向量作为派生数据在其后刷新。
- 不负责：解析器实现与格式支持（`parsing/`）、文件收入与对象存储（`services/`、`storage/`）、常驻调度线程（`runtime/worker.py`）、IPC 方法暴露（`ipc/`）。
- Worker 不接受调用方传入的文件路径，任务只引用 `item_id`；失败只记录在任务上，从不删除或修改原始资产/来源。
- 任务表与核心元数据同库（`infoworld.db`），但 `jobs`/`job_metadata` 使用独立的 `JOB_SCHEMA_VERSION`，不改核心 `SCHEMA_VERSION`。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/jobs/models.py` | `Job`、`JobStatus`、`JobType`、`EnqueueResult`，字段校验/上限与 `to_dict`。 |
| `src/infoworld/jobs/queue.py` | `JobQueue`：入队/查询、领取、租约、进度、成功/失败/取消/重试、过期租约回收、重试退避。 |
| `src/infoworld/jobs/repository.py` | `jobs`/`job_metadata` DDL 与版本、全部参数化 SQL 与条件更新。 |
| `src/infoworld/jobs/worker.py` | `ProcessingService`（别名 `Worker`）：领取并执行 parse/embed 任务、读写存储、错误映射。 |
| `src/infoworld/jobs/errors.py` | `JobError`、`JobNotFoundError`、`JobStateError` 与稳定错误码。 |
| `src/infoworld/jobs/__init__.py` | 导出队列、模型、Worker 与默认常量。 |

## 当前实现

### 任务模型与状态
- `Job` 字段：`id`、`item_id`、`type`、`status`、`idempotency_key`、`priority`、`attempts`、`max_attempts`、`lease_expires_at`、`next_attempt_at`、`progress`、`error_code`、`error_message`、`created_at`/`updated_at`/`started_at`/`finished_at`；`to_dict` 输出蛇形 JSON 与 UTC 时间戳。
- `JobType`：`parse_document`、`embed_document`。`JobStatus`：`queued`、`running`、`retry_wait`、`succeeded`、`failed`、`cancelled`；`TERMINAL_JOB_STATUSES` 与 `ACTIVE_JOB_STATUSES` 分别定义终态与活动态。
- 校验：`max_attempts` 1–100（默认 3）、`priority` -1000–1000、幂等键 ≤300 字符、错误码 ≤100、错误消息 ≤1000、`progress` 0–100；`attempts <= max_attempts`；时间必须为 UTC 且 `updated_at >= created_at`。
- 持久化：`jobs` 表含 `item_id` 外键 `ON DELETE CASCADE`、`UNIQUE(idempotency_key)`、状态/范围 CHECK，以及领取、按 item、按状态三个索引；`JOB_SCHEMA_VERSION = 1` 存于 `job_metadata`，读到更高版本抛 `SchemaError`。

### 入队、幂等与去重
- `JobQueue.enqueue(item_id, job_type=parse_document, priority=0, max_attempts=3, idempotency_key=None)` 在事务内确认 item 存在且未删除，再按默认键 `<type>:<item_id>:r<current_revision>` 查重；已存在时返回原任务（`created=False`），`insert_if_absent` 另以 `ON CONFLICT(idempotency_key) DO NOTHING` 兜底。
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
- 提交：重新检查任务仍为 `running`、item revision 未变、当前 revision 无文档；同一事务写 `documents`（含 FTS）、刷新分类（`update_classification`）、写分块与 `chunks_fts`。进度阶段为 20/70/90，成功为 100。
- 失败映射：`ParsingError` 用其 `code` 与 `retryable`；`ItemNotFoundError`/`ObjectStoreError` 及其他 `InfoWorldError` 不可重试；未预期异常记为 `internal_error` 且可重试；非法错误码回退 `processing_error`；并发取消时返回当前持久状态而不覆盖。
- `embed_document`：无 manager/embedder 或 provider 不可用为 `embedding_unavailable`；无当前文档时视为成功（正文可能尚未解析完成）；`index_document` 失败按 `embedding_provider_error` 决定是否重试。

### 对外集成
- `InfoService.enqueue_item/get_job/list_jobs/job_counts/cancel_job/retry_job/process_jobs` 是对外门面；`process_jobs` 每次构造 `ProcessingService`，共享数据库、对象库、队列、索引与注册表。
- `ApplicationAPI.list_jobs` 批量补齐 `item_title`/`item_type`；`ApplicationAPI.capture_file` 在同一事务入队并返回 `job_id`。IPC 契约 §5 暴露 `get_job`/`list_jobs`/`job_counts`/`cancel_job`/`retry_job`；`process_jobs` 默认不对普通核心请求开放，由内部调度调用。
- `runtime/worker.py` 的 `WorkerScheduler` 在独立 daemon 线程按 0.5s 间隔或 `wake()` 调用 `process_jobs(max_jobs=10)`；任务计数进入 `core.status` 的 `jobs`。

## 不变量与安全约束

- 幂等：同一 `(type, item, revision)` 最多一个任务；重复入队返回已存在任务；崩溃后重领不会重复生成文档（唯一约束 + 提交前复查）。
- 租约与状态机：所有状态更新都是带 `WHERE status=...` 的条件更新；过期租约只会把 `running` 转 `retry_wait` 或 `failed`；终态任务不能再成功/失败，只能经 `retry` 重新排队。
- 原子性：任务状态变更在事务中完成；文档、FTS、分块、分类同事务提交；解析在事务外，失败不回滚已提交文档（提交后崩溃由“已有文档则成功”收敛）。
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

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_jobs_queue.py` | schema 独立与幂等；入队幂等、默认键、跨 item 键冲突；优先级与 attempts；重试计划/耗尽与不可重试终态；状态守卫；取消/重试；过期租约恢复；进度与续租；列表/计数/查找；非法参数；外层事务回滚；重开持久化。 |
| `tests/test_jobs_worker.py` | managed/reference 解析与检索；Markdown/JSON 插件；已有 `core.text` 跳过；未知格式/编码/输入/文本超限保留原文；崩溃与提交后崩溃恢复不重复；排队/运行中取消；缺失来源/对象、secret、已删条目；引用仅读登记来源；URL 无资产；优先级顺序；非法错误码回退。 |
| `tests/test_integration_jobs.py` | 文件收入与任务同事务；enqueue 失败回滚条目；API 收入→处理→可搜索；CLI `jobs`/`process`/`retry` 与错误码；MCP 命中带 `source_locator`。 |
| `tests/test_api_application.py` | `job_counts` 各状态精确计数；任务中心 DTO 的取消/重试/处理及 `item_title`/`item_type`。 |
| `tests/test_cli_commands.py` | `cancel` 命令把排队中的文件任务标记为 `cancelled`。 |
| `tests/test_ipc_pipe.py` | 常驻核心后台 Worker 无需客户端调用 `process_jobs` 即解析文件；重启后文档与任务不重复。 |

## 变更记录

- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。
