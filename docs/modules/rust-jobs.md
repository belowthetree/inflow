# Rust 后台任务（M2 `inflow-jobs`）

> 覆盖代码：`crates/inflow-jobs/`
> 状态：**M2 队列已交付；2026-12-08 落地事件驱动唤醒与节能执行钩子**（`WorkerWakeup` + `JobExecutionHook` + 30s 自适应空闲休眠，消除 500ms 空闲轮询）。core 每 pass 注册全部七类 handler；流水线工序的独立结果/日志见 [`rust-pipeline.md`](rust-pipeline.md)。

## 职责与边界

`inflow-jobs` 提供持久化后台任务底座：幂等入队、原子领取、优先级、重试退避、取消、进度、租约恢复、通用 handler、worker 线程池和跨进程单 worker 锁。

- 依赖方向：`inflow-domain ← inflow-storage ← inflow-jobs`。真实 handler 由后续 crate 实现并由 `inflow-core` 注册，`inflow-jobs` 不依赖 parsing/rag/memory。
- 任务表沿用 schema v1 已有的 20 列，不增加 payload/result JSON；schema v2 只新增 `locks`。
- 任务只保存 subject、revision、幂等键、状态与截断错误，不保存正文或文件路径。没有 DAG、暂停、多 lane 或真实业务 handler。

## 关键文件

| 路径 | 作用 |
| --- | --- |
| `src/models.rs` | `Job`/`JobParts`/`EnqueueResult`/`JobCounts`/`JobListQuery` 与 subject、数值、时间校验 |
| `src/repository.rs` | jobs 参数化 SQL、条件状态与 `*_for_attempt` 代际守卫更新、物理单条/全部删除、行映射、六状态聚合、`next_due_retry_at` 与 `peek_next_ready_priority` |
| `src/queue.rs` | `JobQueue`：入队、领取、租约（含 `renew_lease_for_attempt` / `update_progress_for_attempt` / `succeed_for_attempt` / `fail_for_attempt`）、重试、取消、单条删除/全部清空、恢复、到期重试与队首优先级探测及事务边界 |
| `src/locks.rs` | `ProcessLock`：命名锁、过期接管、fencing token、续期/释放 |
| `src/worker.rs` | `JobHandler`/`HandlerRegistry`/`WorkerWakeup`/`JobExecutionHook`/`Worker`/`WorkerPool` 与活跃任务心跳续租（`lease / 3`）及配置（默认 30s 自适应空闲上限） |
| `tests/queue.rs` | 34 个队列集成测试 |
| `tests/locks.rs` | 15 个命名锁测试 |
| `tests/worker.rs` | 19 个 handler/worker/pool 与事件唤醒/心跳续租测试 |
| `tests/concurrent.rs` | 3 个真实多进程与 kill 恢复测试 |

## 当前实现

### 队列与事务

- `JobQueue` 持有 `Arc<Db>`，可 Clone；默认退避 30s/3600s，支持自定义非负 base/max。lease 默认 300s，允许 1–86400s。
- item 任务默认键 `<type>:<item>:r<current_revision>`；memory 任务默认键 `<type>:memory_global:<subject>:<algorithm>`。item 类型现为 parse_document/embed_document/process_pipeline，重复返回 `created=false`，冲突返回 `job_state_error`，`ON CONFLICT … DO NOTHING` 兜底并发。流水线 priority=-2，低于 parse=0/embed=-1。
- `enqueue`/`enqueue_memory` 自开 `Db::write`；关联函数 `enqueue_in`/`enqueue_memory_in` 接收 `&Transaction`，供 capture 在同一事务先写 item/source 再入队，不嵌套事务。
- `claim_next` 在 `BEGIN IMMEDIATE` 内按 priority DESC、created_at ASC、id ASC 选择 queued/retry_wait 到期任务，再条件 UPDATE running、attempts+1、started_at/lease 并回读；同文件多连接/多进程不重复领取。
- 状态转换全部带状态与代数条件：`*_for_attempt`（`renew_lease_for_attempt` / `update_progress_for_attempt` / `succeed_for_attempt` / `fail_for_attempt`）同时约束 `status = 'running' AND attempts = expected_attempts`，阻止旧 attempt 覆盖新 attempt 的运行状态或终态，冲突报 `job_state_error` 并回读真实状态。
- `fail` 按 retryable 与 attempts 决定 retry_wait/failed，指数封顶 16、延迟封顶 max；错误码小写校验，消息 NUL→空格、trim、空→None、超长按 999 字+`…` 截断。
- `reclaim_expired_leases` 仅处理过期 running：耗尽→failed，否则→retry_wait 且立即到期，固定 `lease_expired`。
- `JobListQuery` 支持 status/item/job_type/subject_type 与 limit/offset；`JobCounts` 一次聚合返回六状态精确计数。
- `JobQueue::delete(job_id)` 与 `JobQueue::clear_all()`（对应 `repository::{delete_by_id, delete_all}`）物理删除单条任务或清空全部任务，覆盖全部六种状态；单条删除不存在时返回 `job_not_found`，全部清空返回实际删除行数，依赖 SQLite `ON DELETE CASCADE` 自动清理流水线执行与日志记录；在途 handler 提交前在事务内复核任务仍存在，被删除时安全中止，不留下半成品状态。

### 命名锁

- `ProcessLock::acquire`：未锁插入 token=1；他人未过期锁返回 `job_state_error`；过期锁条件 UPDATE 接管且 token+1；同 owner 续期 token 不变。
- `renew` 仅 owner+token 匹配，成功后同步本地 `expires_at`，0 行表示锁丢失；`release` 同样带 owner+token，旧 owner 不能删除继任者。Drop 尽力 release。
- `verify` 要求 owner/token 匹配且未到期。所有锁时间为 UTC 微秒，name 1–100，owner 为规范化 UUID，lease 1–86400。

### Handler、Worker 与 WorkerPool

- `HandlerRegistry` 每个 `JobType` 最多一个 handler，重复注册 `duplicate_tool`。`JobHandler::execute(job, queue)` 可上报进度或取消。
- `Worker::process_next/process_job/run` 先回收过期租约；`process_job` 重读数据库校验 `running && attempts == job.attempts()`，通过 `ActiveJobGuard` 注册当前 `(job_id, attempts)` 并以 `succeed_for_attempt`/`fail_for_attempt` 提交终态。
- 缺 handler 返回非重试 `unsupported_operation`，内存 details 带 `handler=missing` 与 `job_type`，持久化 message 包含类型。handler panic 映射为可重试 `internal_error`，不泄露 panic payload，不让 job 永远 running。
- `WorkerPool::start`（及 `start_with_hooks`）先取得 `jobs.worker` 锁，再启动固定 1–64 个 worker loop 和 heartbeat（`lease/3`）；每轮同时续期进程锁与所有在途任务的 lease（`renew_lease_for_attempt`，失败安全忽略以便旧 attempt 自然止步），锁丢失即停。stop 设置标记、唤醒、join、release；Drop 尽力 stop。
- **事件驱动空闲休眠与执行钩子（2026-12-08）**：`WorkerWakeup` 基于代数计数 `Mutex<u64> + Condvar` 实现零丢失唤醒（唤醒先于进入休眠也能立即醒来）；队列为空时，worker 按 `min(next_due_retry_at, idle_poll_cap)` 长休眠（默认 `DEFAULT_IDLE_POLL_CAP = 30s`），取代历史固定 500ms 轮询，空闲 SQLite 唤醒频率下降 >98%；新任务入队由调用方触发 `wakeup.notify()` 毫秒级拉起执行。`JobExecutionHook` 提供 `defer_before_claim(next_priority)`（配合 `peek_next_ready_priority` 实现前台交互让路与电池省电延后）、`before_job(job)`（返回 RAII 守卫，供上层对低优自动监控任务启用 Win32 EcoQoS）与 `after_job(job, succeeded)`（用于结算 `dirty_while_running` 标志）。
- `WorkerPoolConfig` 校验 worker_count、lease 和 1ms–1h poll（默认 30s）。线程创建失败会回滚并释放锁；线程内另有 catch_unwind 边界。

## 不变量与安全约束

1. 同一 `(type,item,revision)` 或 `(type,memory_global,subject,algorithm)` 最多一个任务；重复入队返回原任务。
2. 领取与状态迁移是事务内条件 SQL；取消或其他 worker 的终态优先，不允许旧 worker 覆盖。
3. 进程锁必须带 owner+fencing token；旧 owner 不能续期/释放新锁，kill 后只能到期接管。
4. 队列与 `enqueue_in` 不嵌套 `Db::write`；capture 可以 item 与 job 同事务回滚。
5. 缺 handler 不得静默成功或无限重试；真实 handler 未注入前不能宣称 parse/embed/memory 已恢复。
6. 错误与任务不保存正文/路径/秘密；测试只用临时目录，不启动 Python sidecar。

## 已知限制

- 真实 parse/embed/memory/process_pipeline handler 已由各业务 crate 实现并由 core 同时注册；pipeline 以 `PIPELINE_JOB_PRIORITY=-2` 最后执行。缺失 handler 仍会明确失败，不能伪造任务成功。
- `WorkerPool` 已支持每 `lease / 3` 自动为活跃任务调用 `renew_lease_for_attempt` 续租，显著降低长叙事任务在 300s 默认租约下被误回收概率；单独绕过 `WorkerPool` 直接调用 `Worker::process_job` 的短调用者仍不启动后台心跳。
- `process_next` 与 `process_job` 都会 reclaim，存在少量重复写事务，当前优先保持简单与正确性。
- `retry(reset_attempts=false)` 在 attempts 已达 max 后再 claim 会撞 schema CHECK，与 Python 旧行为一致，未静默改成成功。
- 非 Windows 的 kill/进程退出语义未验证；当前真实进程测试均在 Windows 执行。
- **强杀后 5 分钟重启窗口**：`jobs.worker` 进程锁的持有者以 UUID+租约（默认 300s）标识，不检查 PID 存活；进程被强杀（kill / 断电）后锁行残留，同数据目录的下一次启动在租约到期前会报 `job_state_error: process lock is already held by another owner`（桌面表现为 setup panic）。正常退出（关窗/`Drop` release）无此问题；到期后自动回收（2026-11-29 本机实测 fencing 1→2 正常接管）。对最终用户这是「崩溃后 5 分钟内无法重启」的已知粗糙点，后续可考虑启动时等待+重试或缩短桌面场景的锁租约。
- DAG、暂停与多 lane 调度未实现，大规模吞吐压测未展开。

## 测试

| 范围 | 数量 | 覆盖 |
| --- | ---: | --- |
| models 内联 | 7 | subject、文本/数值/时间、查询、六状态 |
| `tests/queue.rs` | 34 | 幂等/冲突/优先级/状态/退避/过滤/回滚/重开/双连接 claim 与终态竞争/`*_for_attempt` 代际守卫/active item job 检测/单条删除与全部清空 |
| `tests/locks.rs` | 15 | 首锁、拒绝、续期、接管、旧 owner 失效、Drop、边界、并发唯一赢家 |
| `tests/worker.rs` | 19 | handler 映射、进度/取消/panic、run、pool 配置、第二 pool、两 loop、`WorkerWakeup` 即时唤醒、stale attempt 提交阻断与 `WorkerPool` 心跳续租 |
| `tests/concurrent.rs` | 3 | 两独立子进程 20 job 各一次；handler 内 kill 后 reclaim 完成；持锁 pool kill 后 token=2 接管 |
| 合计 | **78** | **78 passed / 0 failed / 0 ignored**（2026-12-13） |

全 workspace 2026-11-30 **1605 passed / 0 failed / 0 ignored**，rustfmt 与 clippy `-D warnings` 通过（含多进程子进程重复输出 3 条既有口径）。

## 变更记录

- 2026-12-13（任务代际提交守卫与 WorkerPool 心跳续租）：`repository.rs` / `queue.rs` 新增 `*_for_attempt` 系列条件状态转换（校验 `status = 'running' AND attempts = expected_attempts`）；`Worker` 注册活跃 `(job_id, attempts)` 并按 attempt 提交终态，阻止过期 attempt 覆盖后续 attempt；`WorkerPool` 心跳线程在每轮 `lease / 3` 周期同步为活跃任务调用 `renew_lease_for_attempt` 续租。涉及 `crates/inflow-jobs/src/{repository,queue,worker}.rs`、`crates/inflow-jobs/tests/{queue,worker}.rs`；验证：`cargo test -p inflow-jobs` **78 passed / 0 failed**、`cargo fmt --all --check` 与 `clippy -D warnings` 通过。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-jobs` 改为 `inflow-jobs`（包名、lib 名 `inflow_jobs`、目录名与全部引用）。涉及 `crates/inflow-jobs/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-10（单条删除与全部清空任务）：`repository.rs` 新增 `delete_by_id(tx, job_id) -> Result<bool>` 与 `delete_all(tx) -> Result<u64>`，`queue.rs` 新增 `JobQueue::delete(job_id)`（未知返回 `job_not_found`）与 `JobQueue::clear_all()`，支持删除/清空全部六种状态（由外键 `ON DELETE CASCADE` 级联清理流水线表，在途 handler 提交前复核任务存在）。`tests/queue.rs` 新增 `delete_removes_single_job_across_statuses_and_rejects_missing` 与 `clear_all_deletes_every_status_and_persists_zero_counts`。涉及 `crates/inflow-jobs/{src/{repository,queue}.rs,tests/queue.rs}`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-jobs --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-jobs --locked` **74 passed / 0 failed / 0 ignored**（lib 7 + concurrent 3 + locks 14 + queue 33 + worker 17）。

- 2026-12-08（事件驱动唤醒与节能执行钩子）：消除 `WorkerPool` 历史固定 500ms 空闲轮询。`repository.rs` / `queue.rs` 新增 `next_due_retry_at` 与 `peek_next_ready_priority`；`worker.rs` 将默认空闲上限改为 `DEFAULT_IDLE_POLL_CAP = 30s`、新增代数计数 `WorkerWakeup`（`Condvar` 即时唤醒，绝不漏唤醒）与 `JobExecutionHook`（`defer_before_claim` / `before_job` RAII 守卫 / `after_job`）及 `WorkerPool::start_with_hooks`，供 `inflow-core` 接入 Win32 EcoQoS、前台让路与 `dirty_while_running` 回环；`tests/worker.rs` 新增 `event_driven_wakeup_executes_job_immediately_during_long_idle_sleep`。涉及 `crates/inflow-jobs/{src/{repository,queue,worker,lib}.rs,tests/worker.rs}`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-jobs --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-jobs` **72 passed / 0 failed**（lib 7 + concurrent 3 + locks 14 + queue 31 + worker 17）。

- 2026-12-01：新增 `JobQueue::has_active_item_job(tx, item_id, job_type)`（queued/running/retry_wait），供 core 的云端默认迁移判断是否补跑 pipeline；不改变任务表结构或幂等语义。涉及 `crates/inflow-jobs/src/queue.rs`、`tests/queue.rs`；验证：`inflow-jobs` **31 passed**，全 workspace **1647 passed**。
- 2026-11-30：新增 item 任务类型 `process_pipeline`，默认幂等键与 allowed 列表同步；core 注册真实 PipelineHandler，priority=-2 保证解析/嵌入优先。涉及 `crates/inflow-domain/`、`crates/inflow-jobs/src/queue.rs`、`crates/inflow-core/`；验证：全 workspace **1605 passed**，流水线自身 **97 passed**。
- 2026-11-29：记录「强杀后 5 分钟重启窗口」已知限制（进程锁按 UUID+300s 租约，不看 PID；强杀残留锁行导致重启报 `job_state_error`，到期自动回收）；仅文档更新，无代码改动；验证：本机默认数据目录实测强杀残留 → 到期后 fencing 1→2 接管、应用正常启动。
- 2026-11-29：M6 core 每 pass 注册 bootstrap/rebuild/verify/cleanup，与 parse/embed 同 registry；维护使用 memory_global subject，不伪造 item UUID。验证：全仓 **1393 passed**、core **74 passed**。
- 2026-11-29：M4 core 同时注册 parse/embed handler；embed 使用 `DERIVED_JOB_PRIORITY=-1` 防止同时间戳先于 parse，真实文件链路验证顺序与幂等。验证：全仓 **950 passed**，core RAG **14 passed**。
- 2026-11-29：M4 T1 实现 `inflow-rag::EmbedHandler`，含 guarded 写入、取消/revision 防护与重试分类；core 注册留 T7。验证：embed handler **9 passed**、全仓 **748 passed**。
- 2026-11-29：M3 通过 `inflow-parsing::ParseHandler`/`HandlerRegistry` 接入真实 parse_document，core 每 pass 构造 Worker；依赖方向仍为 jobs 不反依赖 parsing。验证：jobs **70 passed**、全仓 **711 passed**，取消/revision 竞争与设置重试通过。
- 2026-11-28：M2 交付 `inflow-jobs` 队列、条件状态机、事务内 enqueue、命名锁/fencing、通用 handler 与 WorkerPool；schema v2 新增 `locks`。涉及 `crates/inflow-jobs/`、`crates/inflow-storage/src/{schema,db}.rs`、`crates/inflow-domain/src/error.rs`；验证：`scripts\check.cmd` → workspace **356 passed**，真实多进程与 kill 恢复通过。
