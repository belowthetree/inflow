# 第十一轮审查记录：Rust 重写 M2（任务系统）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §4.1、§7.1、§8 M2、§9
> 当前状态文档：[`modules/rust-jobs.md`](modules/rust-jobs.md)、[`modules/rust-storage.md`](modules/rust-storage.md)、[`modules/jobs.md`](modules/jobs.md)
> 日期：2026-11-28　｜　状态：**已交付（M2 收尾提交；M3 留给下一个新会话）**

## 1. 目标与边界

交付 `crates/iw-jobs`：持久化队列、幂等入队、优先级、原子领取、租约与恢复、重试/取消、进度、通用 handler、worker 线程池与跨进程「单 worker 进程」锁。两进程不得重复领取同一任务，进程被杀后租约与 worker 锁都可恢复。

M2 不提前实现 M3 的 parse、M4 的 embedding、M6 的 memory handler，也不把桌面 21 个未移植 command 改成伪实现。`JobHandler` 在 `iw-jobs` 定义，真实处理器后续由 `iw-core` 装配注入。缺失 handler 的任务以 `unsupported_operation` + `details.handler/job_type` 非重试失败，不得静默成功或无限重试。

## 2. 冻结公共契约（T0，主代理）

### 2.1 schema v2 与迁移

- `SCHEMA_VERSION = 2`；现有 jobs 20 列保持不变，**不新增 payload/result JSON**。任务输入仍由 subject + revision + 幂等键派生。
- 新增唯一 `locks` 表：

```sql
CREATE TABLE locks (
    name TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL,
    fencing_token INTEGER NOT NULL,
    acquired_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    CHECK (length(name) BETWEEN 1 AND 100),
    CHECK (length(owner_id) = 36),
    CHECK (fencing_token > 0)
);
CREATE INDEX idx_locks_expires ON locks(expires_at);
```

- 时间仍为 UTC 微秒整数；`TABLES` 增加 `locks`。
- 新库执行全部 v2 DDL；v1 在 `BEGIN IMMEDIATE` 内用同一 `LOCKS_DDL` 建表并设 `user_version=2`，提交后 `verify_schema`。更高版本拒绝。并发 v1 打开必须幂等且不丢 jobs；锁表创建失败整体回滚，不推进版本。
- schema 升级的写互斥由 immediate transaction 提供；`locks` 用于 worker/后续维护互斥，不能在锁表尚未创建时反向依赖它完成 v2 迁移。

### 2.2 错误与模型

- `ErrorCode` additive 新增 `LeaseExpired => "lease_expired"`，同步 `ERROR_CODES.md`；现有码不改名。
- `iw-jobs::models` 定义 `Job`、`JobParts`、`EnqueueResult`、`JobCounts`、`JobListQuery`。`Job` 字段私有、getter 只读；`JobParts` 是仓储/测试构造用的完整值容器，`Job::from_parts` 统一校验。
- `Job` 字段：typed `JobId`、可选 `ItemId`、`JobType`、`JobStatus`、`JobSubjectType`、`subject_id`、idempotency_key、priority、attempts/max_attempts、item_revision/index_generation/embedding_generation、lease/next_attempt/progress/error/timestamps（与 Python 20 列一致）。
- subject 规则：parse/embed 必须 item + 同 item subject_id；memory_* 必须 memory_global、无 item_id、无三个能力版本。`subject_id` 1–300 字符，幂等键 1–300，priority -1000–1000，attempts 0–100 且不超过 max，max 1–100，progress 0–100，error code ≤100、message ≤1000，updated_at ≥ created_at。
- `JobListQuery` 默认 limit=100/offset=0，可组合 status/item_id/job_type/subject_type，limit 1–500。`JobCounts` 六状态 u64 精确计数。

### 2.3 `JobQueue` 行为契约

`JobQueue` 持有 `Arc<Db>`，构造可设 retry base/max（默认 30s/3600s，max≥base）。公开方法与旧队列对齐：

- `enqueue(item_id, job_type, priority, max_attempts, idempotency_key?, now)`：同事务读 item 当前 revision、默认键 `<type>:<item>:r<revision>`；重复返回 `created=false`，跨 item/type 键冲突 `job_state_error`，`INSERT … ON CONFLICT DO NOTHING` 防并发重复。
- `enqueue_in(&Transaction, …)` 与 `enqueue` 使用同一参数/校验（item 为 typed ItemId）：它是 capture 的组合事务接口，调用方可在同一 `Db::write` 中先插 item 再入队；`enqueue` 只是自开事务的包装。禁止在闭包内再次 `Db::write`。manifest 由主代理补 `rusqlite.workspace = true`，沿用 workspace 0.43，不新增版本或 lock 变更。
- `enqueue_memory(job_type, subject_id, algorithm_version, …)`：默认键 `<type>:memory_global:<subject>:<algorithm>`；只允许 memory 类型，冲突校验 type/subject。
- `get/find/list/count_by_status`：非法 UUID/过滤器稳定 validation；`get` 缺失 `job_not_found`，find 返回 Option。
- `claim_next(now, lease_seconds, job_type?)`：在 `BEGIN IMMEDIATE` 内选 queued/retry_wait 且到期任务，按 priority DESC、created_at ASC、id ASC；条件 UPDATE running + attempts+1 + lease + 清错误/next_attempt，再读回。lease_seconds>0。
- `renew_lease`、`update_progress` 仅 running；`succeed` 仅 running，已 succeeded 幂等；`fail` 按 retryable/attempts 决定 retry_wait 或 failed，指数 `base*2^(attempts-1)`（指数封顶 16）并封顶 max。
- `cancel` 允许 queued/retry_wait/running，重复幂等；`retry` 允许 failed/cancelled/retry_wait，默认 attempts=0、progress/error/finished 清空；非法状态 `job_state_error`。
- `reclaim_expired_leases(now)` 只处理过期 running：耗尽→failed，否则→retry_wait 且 next_attempt=now，错误固定 `lease_expired`，返回总数。
- 所有状态 SQL 带状态条件；并发冲突读回状态后返回 `job_state_error`，不得覆盖其他 worker/cancel 的提交。

### 2.4 锁、handler 与 worker

- `ProcessLock::acquire(db, name, owner_id, now, lease_seconds)`：name 1–100，owner 是进程 UUID。未持锁插入 token=1；他人未过期锁返回 `job_state_error`；过期锁条件 UPDATE 新 owner 且 token 递增；同 owner 可续期但 token 不变。
- `renew` 仅 owner+token 匹配，0 行表示锁丢失；`release` 仅 owner+token 删除；Drop 尽力 release。旧 owner 不得续期/释放新 owner 的锁。`WorkerPool` heartbeat 按 lease/3 续期，每轮工作前检查锁仍归当前 owner+token，丢失立即停止。
- `JobFailure { error: IwError, retryable: bool }`；`JobHandler { fn job_type(); fn execute(job, queue) -> Result<(), JobFailure> }`，handler 可通过 queue 上报进度/检查取消。registry 每类型最多一个，重复注册 `duplicate_tool`。
- `Worker::process_next/process_job/run`：先回收过期租约；process_job 仅处理 running，其他状态原样返回。成功→succeed；handler failure→fail(code/message/retryable)；取消与状态竞争以数据库当前状态为准。缺 handler→`unsupported_operation` 非重试。
- `WorkerPool::start` 取得 `jobs.worker` 锁后启动固定 N 个 worker loop + heartbeat；stop 设置停止标记、唤醒、join 并 release。线程 panic 不能留下“运行中但无人恢复”的进程锁；锁过期后另一进程可接管。
- 默认 lease 300s（测试用小值）、poll 500ms；不实现自动 job heartbeat 之外的暂停/DAG/多 lane，这些仍属后续限制。

## 3. 任务卡与门控

### T0 — 主代理：schema、模型与骨架

- **文件**：本文件；`crates/iw-jobs/Cargo.toml`、`src/lib.rs`、`src/models.rs`；`crates/iw-storage/src/{schema.rs,db.rs}`、`tests/schema.rs`；`crates/iw-domain/src/error.rs`、`ERROR_CODES.md`。
- **验收**：`cmd /c scripts\check.cmd -Package iw-jobs`；`-Package iw-storage`；`-Package iw-domain`。新库 locks 存在、v1 升级幂等且 jobs 保留、并发升级不破坏完整性、更高版本拒绝、模型 subject/边界测试。

### T1 — 子代理：队列与状态机

- **目标**：实现 §2.3 与真实测试，含幂等/冲突/优先级/状态守卫/退避/取消重试/过期回收/重开持久化/外层回滚。
- **验收**：`cmd /c scripts\check.cmd -Package iw-jobs`。
- **边界**：仅 `crates/iw-jobs/src/{repository.rs,queue.rs,lib.rs}` 与 `crates/iw-jobs/tests/{queue.rs,helpers/**}`；不得改 T0 模型/schema/Cargo/domain/desktop/docs/Python。
- **依赖**：T0 审查通过。先读本文件、`docs/modules/jobs.md`、`src/infoworld/jobs/{models,queue,repository}.py`、`tests/test_jobs_queue.py` 与 jobs v2 相关用例。

### T2 — 子代理：锁、worker 与进程恢复

- **目标**：实现 §2.4；两进程争抢任务无重复执行，第二 worker pool 被拒，kill 后 job 租约和 worker 锁均可恢复，handler 进度/取消/失败映射有测试。
- **验收**：`cmd /c scripts\check.cmd -Package iw-jobs`；主代理另跑全 workspace 门禁。
- **边界**：仅 `crates/iw-jobs/src/{locks.rs,worker.rs,lib.rs}` 与 `crates/iw-jobs/tests/{locks.rs,worker.rs,concurrent.rs,helpers/**}`；不得改 T1 队列、T0 模型/schema/Cargo/domain/desktop/docs/Python。
- **依赖**：T1 审查通过。先读本文件、Python worker/queue、M1 concurrent/crash 测试。

## 4. 验收矩阵

- 单元/集成：模型与 DDL、全部状态转换、默认/显式幂等键、六状态计数、分页过滤、重试退避/耗尽、取消幂等、租约续期/回收、重开。
- 并发：两个独立进程 claim 同一批 jobs，handler 执行计数每 job 恰好一次；同库第二 worker pool 明确拒绝；旧 owner fencing 失效不能续期/释放。
- 崩溃：子进程在 handler 执行中被 kill，另一个进程在 lease 到期后 reclaim 并完成，派生产物/计数不重复；子进程持 worker 锁退出后新 pool 可接管。
- 安全：无任意路径/SQL/Shell 输入；任务不存正文或文件路径；错误只含截断文本与稳定码；测试仅临时目录，不执行 Git。

## 5. 审查与验证记录

### T0（主代理，已通过）

- 已落地 schema v2 `locks`、v1→v2 immediate 原子迁移、`Job`/`JobParts`/`JobListQuery`/`JobCounts` 与 additive `LeaseExpired`。没有任务 payload JSON，没有 lint allow。
- 迁移测试覆盖 jobs 保留、3 个并发 opener 幂等、错误对象阻塞时版本与 jobs 均不推进；模型覆盖 subject、文本/数值/时间边界、六状态计数和查询校验。
- 主代理亲跑：`cmd /c scripts\check.cmd -Package iw-storage` → **147 passed / 0 failed**；`-Package iw-domain` → **138 passed / 0 failed**；`-Package iw-jobs` → **7 passed / 0 failed**。rustfmt/clippy 均通过；`iw-storage` 等待 T1 接入前的 unused manifest 提示必须消失。

### T1（通过）

- 队列实现与冻结契约一致：`enqueue_in`/`enqueue_memory_in` 支持 capture 在同一 `Db::write` 内组合写入；状态更新全部条件 SQL；claim、退避、错误消息、六状态、内存 subject、重开与竞争行为均有真实测试。
- 主代理补充 `rusqlite.workspace = true`（0.43）供事务类型签名，Cargo.lock 只有 crate/依赖边解析变化，无版本升级。
- 已登记旧边界：`retry(reset_attempts=false)` 在 attempts 已达 max 后再 claim 会撞 schema CHECK，与 Python 一致；不在 M2 静默改写为成功。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-jobs`：rustfmt/clippy 通过，**37 passed / 0 failed / 0 ignored**（models 7 + queue 30）。无 lint allow、无未实现分支。

### T2（返工后通过）

- 文件边界合规：新增 `locks.rs`/`worker.rs` 与三组测试，未改 T1 队列、T0 模型/schema/Cargo、desktop 或 Python；无新依赖、无 Git 操作、无 lint allow。
- **主代理初审抓到本地续期状态缺陷**：初版 `renew(&self)` 只更新 DB，未同步 `ProcessLock.expires_at`。原 T2 子代理改为 `renew(&mut self)` 并同步本地值，新增连续续期且不得缩短 lease 的回归；heartbeat 在 mutex guard 上调用。
- 锁/worker 审查通过：条件 UPDATE 接管且 token 递增，旧 owner renew/release 失效；Worker 以数据库状态为准，handler panic 不泄露 payload且不遗留 running，WorkerPool stop join/release。
- 真实进程测试不是模拟：20 job 由两个独立子进程执行且主键执行记录无重复；handler 内 kill 后另一子进程 reclaim 完成且成功只提交一次；持锁 pool kill 后新 pool 以 token=2 接管并处理任务。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-jobs`：rustfmt/clippy 通过，**70 passed / 0 failed / 0 ignored**；`cmd /c scripts\check.cmd` → workspace **356 passed / 0 failed**。desktop **59 passed / 1 ignored**，Python **1162 passed**。
- 已登记限制：长 handler 不自动续 job 租约；`process_next`/`process_job` 重复 reclaim 有少量额外写；非 Windows kill 语义未验证；worker_count 上限 64 为防御性配置边界。

主代理每批看真实 diff 并亲跑命令；子代理自述不作为通过依据。

## 6. 最终交付与验证

| 交付/验证 | 结果 |
| --- | --- |
| schema v2 | `locks` + v1→v2 immediate 原子迁移；jobs 保留、3 opener 并发幂等、失败版本不推进 |
| 队列 | `enqueue_in` 组合事务、幂等/优先级/条件状态/退避/六状态、外层回滚、重开与竞争测试通过 |
| 锁与 WorkerPool | fencing、heartbeat、丢失即停、stop release；第二 pool 拒绝、kill 后 token+1 接管 |
| `iw-jobs` 门禁 | **70 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过 |
| 全 workspace 门禁 | **356 passed / 0 failed**，rustfmt/clippy 通过 |
| desktop 回归 | **59 passed / 0 failed / 1 ignored**（旧 Python sidecar e2e 未运行） |
| Python 回归 | **1162 passed / 0 failed** |

M2 收尾后提交全部 M1.5 + M2 相关改动，不推送。M3 按用户要求留给下一个新会话：在 `iw-parsing` 实现真实 parse handler，文件收入与 parse job 必须保持同事务；M4/M6 再注入 embedding/memory handler，M7 再接任务中心、CLI 与桌面默认 worker 启动。
