# 实施记录：架构优化 Phase 2 Batch A（2026-12）

> 背景见 [`architecture-review-2026-12.md`](architecture-review-2026-12.md) §4 Phase 2；Phase 0–1 见 [`implementation-review-round19.md`](implementation-review-round19.md)。
> 本轮完成 **A6（JobType 单点表）**、**A5（设置持久化收敛）**、**A1a（Value 接口 golden 测试）**；A1b（typed wire 实现）、A3（Mock fixture）与 Phase 3 未开始。

## 1. 交付

### A6：JobType 单点表与漏登记门禁

- `iw-domain` 新增 `JobTypeSpec { job_type, subject, priority, worker }` 与 `JOB_TYPE_SPECS`（7 行，声明序）；`JobType::is_item_job`/`is_memory_job` 改为查表派生，`JobType::spec()` 供调用方取元数据。
- `iw-jobs` 的 `Job::new` subject 与 `enqueue_*` 的 allowed 明细改由表生成；`iw-core` 的 `WORKER_JOB_TYPES` 固定数组改为 `worker_job_types()`（过滤 `worker`，仍 7 种、顺序不变）。
- 新增门禁：domain 断言 `ALL` 与表一一对应、wire 名一致、subject 双向一致、priority 穷尽 match；core 断言 worker 集合等于过滤结果；storage 从 jobs DDL 的 `type NOT IN` 区间断言覆盖全部 wire 名（做过注入不存在类型的变异验证）。

### A5：设置持久化与错误映射收敛

- `iw-storage::db` 新增公开 `storage_error(context, &rusqlite::Error)`（message=context，details 含 `reason`/`key`，不含路径）；`metadata_error` 复用它。
- 删除 `iw-memory` 8 处私有 `storage_error`，5 处转引一并替换；`memory`/`parsing`/`pipeline`/`rag` 的 `app_metadata` SQL 收敛到 `read_metadata`/`write_metadata`；`parsing` 从 COUNT+SELECT 两条查询改为一次读取。
- `iw-pipeline` 新增 `save_settings_in(tx, ...)`，`save_settings(db)` 校验后委托；`cloud_migration` 调用方式未改。
- 保留：四域降级策略（memory 静默降级、parsing 回默认、pipeline fail-closed、rag 报 validation）、`events` 的首值优先 `ON CONFLICT DO NOTHING`、事务归属。

### A1a：Value 接口 golden 契约测试

- 新增 `crates/iw-core/tests/wire_contract.rs`（779 行 / 6 用例），冻结桌面 `decode_wire` 依赖的完整顶层 key 集：`get_item_detail`（18）、`list_jobs`/`get_job`、`agent_events`/`get_agent_session`、`model_settings`/`list_models`/`test_model`、`parsing_status`、`memory_status`/`memory_find`；数组载荷断言首元素 key 集，空载荷以带计数的 skip ledger 记录。
- 断言失败输出 `added=[...] missing=[...]`，作为 A1b typed wire 重构的对照基线。

## 2. 门控审查结论

- **A6 抓到一处真实不一致**：spec 初版把 `ParseDocument` 的 priority 写成 `DERIVED_JOB_PRIORITY=-1`，但 `core.rs` 的收入路径实际以 `0` 入队（用户请求本身，不是派生工作）。已由主代理直接修正为 `0`，同步 doc 注释与 domain 断言；复跑 domain 143 项全过。**这正说明 golden/门禁测试有价值：它把"文档值"和"真实值"的差异暴露出来。**
- **A5 的已知行为变化**：metadata 读失败的 message 由各站点文案统一为共享 helper 的 context（错误码仍是 `storage_error`，decode/fallback/validation 文案未变）。已在§3 记录并接受；若未来需要逐站点文案，可给 `read_metadata` 增加 context 参数。
- **并行工作区冲突**：A1a 的变异探针与 `needless_range_loop` 一度让 A5/A6 的 `-p iw-core --all-targets` 与整包测试变红。处理：明确文件所有权，让 A5/A6 用作用域内验收（排除在途文件），A1a 负责还原探针与修 clippy；最终三路各自绿、主代理统一终验。
- **A1a 自检**：确认无 `MUTANT` 残留、只新增测试文件、主代理亲自复跑 6 passed。

## 3. 真实测试数字（2026-12-02，完整权限）

| 门禁 | 结果 |
| --- | --- |
| `scripts\check.cmd` | **通过**；workspace **1668 passed / 0 failed**（106 条 `test result` 行，含既有 3 条多进程重复输出） |
| 变更 crate 定向测试（storage/memory/parsing/pipeline/rag/core/domain/jobs） | **1405 passed / 0 failed**（90 条 result 行） |
| A5 六 crate 范围 | **1191 passed / 0 failed**（storage 158、memory 229、parsing 311、pipeline 114、rag 217、core 162） |
| `iw-domain + iw-jobs + iw-storage` | **369 passed**（domain 143、jobs 71、storage 155） |
| `cargo test -p iw-core --test wire_contract` | **6 passed** |
| desktop `cargo test`（src-tauri） | **16 passed** |
| 前端 `npm test` / `npm run typecheck` | **14 files / 149 passed** / 通过 |

对比 Phase 1：workspace 1658 → **1668**（+6 wire_contract、+4 JobType 门禁），其余不变。

## 4. 未完成与下一步

- **A1b（typed wire）**：基于 wire_contract 的冻结 key 集，把 `iw-core` 的 12 条桌面 `decode_wire` 路径改为 typed payload + `to_value` 薄包装，再删桌面 `decode_wire`；需要逐接口迁移并保持 CLI/MCP JSON 形状不变。
- **A3（Mock fixture）**：把工序定义/whisper 目录/默认设置改由核心导出的 fixture 驱动，删除 Mock 与面板中的规则副本。
- **Phase 3**：`ModelProvidersPanel`/`TaskCenter`/`SettingsDialog` 拆分与 `useAsyncResource`、`iw-memory`/`iw-parsing` 导出面收窄、whisper 模型管理迁移评估。
- A5 的范围外遗留：`iw-storage/src/{search,index}.rs`、`iw-agent/src/history.rs` 仍有各自的 `storage_error`；`iw-storage/src/vectors.rs` 仍自写按域 metadata 读写。

## 5. 涉及文件

`crates/iw-domain/src/enums.rs`、`crates/iw-jobs/src/{models,queue}.rs`、`crates/iw-core/src/core.rs`、`crates/iw-core/tests/wire_contract.rs`、`crates/iw-storage/src/db.rs`、`crates/iw-storage/tests/schema.rs`、`crates/iw-memory/src/**`、`crates/iw-parsing/src/settings.rs`、`crates/iw-pipeline/src/settings.rs`、`crates/iw-rag/src/settings/store.rs`、`docs/modules/{rust-workspace,rust-storage,rust-memory,rust-parsing,rust-rag,rust-core,rust-pipeline}.md`。

## 6. 已知限制

- A6 的 `priority` 字段目前是"文档默认值"，队列 API 仍逐次接收显式 priority；抓到的 parse 不一致已修，但**没有**把 enqueue 调用全部改为 `spec.priority`（行为保持不变，留待后续）。
- A5 未统一 `iw-storage` 自身的 `search/index/vectors` 与 `iw-agent/history` 的错误映射。
- wire_contract 测试依赖真实核心与临时目录，覆盖的是顶层 key 集而非嵌套全字段；`test_model` 用 loopback MockServer。
- 未做真实 GUI/安装包人工验收。
