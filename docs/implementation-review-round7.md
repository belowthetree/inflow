# 第七轮审查：持久记忆 P0–P3 核心（schema v5 + jobs v2）

> 范围：持久记忆 P0–P3 核心——核心 schema v5、jobs schema v2、`memory/` 模块，以及 API/IPC/CLI/MCP/Agent 四类入口。
> 设计契约：`docs/persistent-memory-design.md`（设计）、`docs/persistent-memory-implementation.md`（本轮拆分、文件边界与固定接口）。
> 结论：核心与四类入口已交付，默认配置下不采集行为、不写入记忆；桌面记忆视图、受控 source-delete/security-change 服务、历史回填、大对象 hash 校验、可暂停/分片重建与 P4 语义分类**不在本轮**。

## 1. 本轮交付

### 1.1 核心 schema v5

- `SCHEMA_VERSION = 5`；v5 新增 13 张 `memory_*` 表：8 张语义表（`memory_events`、`memory_entries`、`memory_entry_revisions`、`memory_evidence`、`memory_demands`、`memory_snapshots`、`memory_outbox`、`memory_suppressions`）与 5 张支撑表（`memory_checkpoints`、`memory_cursors`、`memory_confirmations`、`memory_audit`、`memory_integrity_checks`）。
- 核心库先于 `JobQueue` 创建，v5 只建记忆表，**不依赖 jobs 表存在**。
- 枚举、安全级、区间、长度与跨字段一致性全部用 SQL `CHECK` 表达；快照“同键只有一行 ready”用部分唯一索引保证。
- 迁移：新库一次建到 v5；v1/v2/v3/v4 各自在同一 `BEGIN IMMEDIATE` 事务内按版本分支补齐后续版本组；`user_version` 在提交前最后写入，任一步失败整体回滚。
- `Database.snapshot_read()`：第二个只读连接（`query_only=ON`）+ `BEGIN` + 首读钉住 WAL 快照，供组成/完成度/需求/上下文/实时概览/快照构建等跨表聚合使用；`:memory:` 库回退共享连接。`read()` 语义不变（单语句/单表读取与需要写副作用的读取，如 `find` 写游标）。

### 1.2 jobs schema v2

- `JOB_SCHEMA_VERSION = 2`；`Job` 新增 `subject_type`、`subject_id`、`item_revision`、`index_generation`、`embedding_generation`，`item_id` 可为 `NULL`；`JobType` 新增 `memory_bootstrap`/`memory_rebuild`/`memory_verify`/`memory_cleanup` 与 `MEMORY_JOB_TYPES`。
- 三条跨字段 `CHECK`：条目任务必须 item subject 且 `subject_id = item_id`；记忆任务必须 `memory_global` 且无 item 外键/能力版本；`memory_global` 行不得同时带 `item_id`。
- v1→v2 表重建：读出旧行 → 建 `jobs_v2` → 复制（`subject_type='item'`、`subject_id=item_id`，仅当旧默认幂等键 `<type>:<item_id>:r<revision>` 可证明时才补 `item_revision`）→ 行数校验 → 删旧表、改名、重建四个索引 → 写 `migrated_at`/`migrated_from`；失败在删表前抛出并整体回滚。
- `enqueue_memory`：默认键 `<type>:memory_global:<subject_id>:<algorithm_version>`，同键折叠、算法版本变化排队新一趟；`list_jobs`/`count` 支持 `subject_type` 过滤。
- `ProcessingService(memory_runner=...)` 委托记忆任务；未注入 → 不可重试的 `memory_unavailable`；runner 返回非 `Job` → `memory_invalid_result`。`ApplicationAPI.list_jobs` 容忍空 `item_id`（`item_title`/`item_type` 为 `null`）。

### 1.3 `memory/` 模块

- 设置 `memory_settings` v1（默认关闭采集与 query 存储、180 天事件保留、30 天半衰期、上下文 6 条/2000 code point）、时区窗口、outbox 与逐投影 checkpoint、脱敏审计、`permission_epoch`、HMAC 抑制密钥、一次性确认令牌、条目存储与语义修订、显式事件、7/30/90 需求与状态机、七种计量组成、item × 五能力完成度、物理可用性观测、证据链接、`find`/`read`（`iwmem1.` ref、服务端游标）、遗忘与抑制、自动上下文、日/月快照、诊断状态、四个后台任务。
- `MemoryService` 是唯一门面：`snapshot` 概览在没有 ready 快照时返回 `state="bootstrap"` + partial coverage，**绝不暗中切 live**；`audience="cloud"` 在公共入口 fail closed（`memory_cloud_denied`）。
- 记忆只派生与投影：不复制正文，不删除 items/sources/assets/documents/chunks/jobs/agent_*；遗忘先写抑制再硬删记忆行，且不触碰权威表与 Agent 历史。

### 1.4 API / IPC

- `ApplicationAPI` 新增 15 个记忆方法并全部登记 `_PUBLIC_OPERATIONS`（白名单 44→59）；`invoke` 增加签名绑定预检（未知/重复/缺失参数 → `validation_error`，`details.field="params"`）。
- `as_of`/`from_time`/`to_time` 接受 ISO-8601 或带时区 `datetime`；`subject` 为 `[{type,value}]`；`windows` 为天数列表；布尔参数严格校验；外部写 `actor` 只允许 `user`。
- 11 个显式入口（capture\*/update/get/search\*/ask/agent_ask/agent_start）接受可选 `action_id`，按固定映射各记一条事件；采集 best effort，失败不影响业务；Agent 内部工具调用不产生第二条事件。
- `ipc/protocol.py::_APP_METHODS` 42→57，新增 15 个方法及必填项；11 个入口 allowed 新增 `action_id`；`RemoteApplicationAPI` 同步 15 个方法；既有方法与 `_CORE_METHODS` 未放宽。

### 1.5 CLI

- 顶层命令 16→17，新增 `memory` 命令组 10 个子命令（`status/overview/composition/completeness/demands/find/read/settings/update-settings/audit`），全部经 `ApplicationAPI`/`RemoteApplicationAPI`，固定 `audience="local"`。
- `overview` 缺省 snapshot、`--live` 才实时；快照未就绪显示 bootstrap 不切换。
- 退出码新增：3（`memory_not_found`/`memory_snapshot_not_found`）、4（`memory_invalid_query`/`memory_invalid_ref`/`memory_cursor_expired`/`memory_scope_changed`/`memory_revision_conflict`/`memory_source_changed`/`memory_action_conflict`）、5（`memory_confirmation_required`/`memory_disabled`/`memory_suppressed`/`memory_suppression_key_missing`/`memory_cloud_denied`）。
- `mcp serve` 新增 `--allow-memory-read`/`--allow-memory-write` 与对应环境变量。

### 1.6 MCP

- 新增 `memory:read`/`memory:write` scope，`McpPolicy.memory_scopes` 默认空集，`info:read`/`allow_read` 不隐含；只有 `memory:read` 注册 4 个只读工具（`memory_status`/`memory_overview`/`memory_find`/`memory_read`，参数无 audience）；`memory:write` 不注册写工具；拒绝码 `memory_scope_not_allowed`。
- 输出预算：`memory_find` 不含正文、`memory_read` 才回正文并带 `content_truncated`；`memory_status` 剔除任务 `error_message`，只保留稳定错误码。

### 1.7 Agent

- `ToolSpec` 新增 `audit_arguments`/`audit_error_details` 白名单钩子；`build_info_tools(..., allow_memory=False)`，`True` 时注册 `memory_find`/`memory_read`（`risk="read"`、scope `memory:read`）。
- `AgentService` 固定 `allow_memory=True`、基础策略含 `memory:read`，只读场景 LLM 工具列表为 6 个（4 info + 2 memory）；记忆工具 `find` limit 1–100、`read` limit 1–8000。
- 审计参数白名单仅 `{limit, offset}`，错误 details 只保留固定平面字段；**不自动注入记忆上下文**，只有模型主动调用工具才读取记忆。

## 2. 迁移与回滚

- **v4→v5（核心）**：打开数据库时在同一事务内执行 `_SCHEMA_V5_TABLES`，然后写 `schema_migrations(5)` 与 `PRAGMA user_version = 5`。迁移前应备份数据目录中的 `infoworld.db`（建议同时备份 `-wal`/`-shm`，或先正常关闭核心让 WAL 落盘）。
- **jobs v1→v2**：`JobRepository.ensure_schema` 在 `BEGIN IMMEDIATE` 内表重建并校验行数；失败整体回滚，旧 v1 表原样保留。同样应在升级前备份 `infoworld.db`。
- **只前进不后退**：新版二进制拒绝打开更高版本（核心 `user_version > 5`、jobs `schema_version > 2` 都抛 `SchemaError`），因此旧 v4/v1 二进制**不能**直接打开迁移后的库。回滚方式是停止核心、用迁移前的备份整库恢复（不要手工下调 `user_version`/`schema_version`，也不要单独删除 v5/jobs v2 表）。
- **无数据回填**：v4→v5 与 jobs v1→v2 只做 DDL/表重建，不生成行为历史、不重算既有条目；记忆表在首次 `memory_bootstrap`/显式入口采集前保持为空。
- **备份与恢复边界**：`memory_suppression.key`（遗忘签名密钥）与 `secrets.json` 不在数据库内；恢复旧库同时应保留密钥文件，否则旧抑制签名无法验证（fail closed）。

## 3. 验证结果

| 检查 | 结果 |
| --- | --- |
| `pytest -q` | **1122 passed**（两次运行均全绿，本机约 63–65s） |
| memory 核心 + jobs v2（13 个文件，逐个列出） | 204 passed |
| 入口层：`test_memory_api.py` + `test_memory_cli.py` + `test_memory_mcp.py` + `test_memory_agent_tools.py` | 41 passed（14+7+11+9） |
| `test_memory_api.py` + `test_api_application.py` + `test_ipc_protocol.py` + `test_runtime_remote_application.py` | 44 passed（API/IPC 面） |
| `test_memory_cli.py` + `test_memory_mcp.py` + `test_memory_agent_tools.py` | 27 passed（CLI/MCP/Agent 面） |
| `test_memory_service.py` + `test_memory_api.py` | 24 passed |
| `test_jobs_v2.py` | 19 passed |
| `python -m compileall src/infoworld` | 本轮未单独运行（全量 pytest 已导入全部模块） |
| 桌面 / Rust | 本轮未改 `desktop/`，未重跑 Vitest / cargo；沿用上一轮结果，未在本轮验证 |

说明：PowerShell 不展开 `test_memory_*.py` 通配，所以“204 passed”对应 `docs/modules/memory.md` 中逐个列出的 13 个文件；包含四个入口测试文件的完整记忆套件为 245 项（204+41）。

## 4. 安全回归要点

- secret 与未知安全值在聚合 JOIN、bucket、需求学习、索引与上下文之前 fail closed；记忆总数/unknown 数/错误/游标不泄露 secret 的存在或数量。
- 行为采集默认关闭，关闭时零写入；`query_text` 默认不落库、永不返回；开启后只记开启之后的行为，无历史回填。
- 外部记忆写只接受 `actor="user"`；`memory_feedback`/`memory_forget` 的 IPC 白名单不接受 actor；`origin`/确认元数据由服务端上下文写入。
- 遗忘先写持久抑制（HMAC + key_id）再硬删记忆行，令牌一次性且绑定 operation/target/revision/audience；不删除权威表与 Agent 历史。
- 确认绑定 `(revision, content_hash, evidence_epoch)`，语义/证据/安全变化使旧确认失效；pin 不越过 reject/suppression/证据。
- 审计只写白名单元数据；MCP/Agent 的记忆输出各按字段白名单裁剪，`find` 不含正文、`status` 不含任务 `error_message`。
- MCP 记忆 scope 独立于 `info:read`；未授予时不注册工具，直接调用也拒绝。

## 5. 已知限制

与 `docs/modules/memory.md` 的「已知限制」保持一致：

- 桌面（Rust/React）记忆视图与 DTO 未交付；`memory_*` 只经 IPC/CLI/MCP/Agent 使用，桌面允许列表未加入记忆方法。
- 受控 source-delete 与 security/cloud-change 服务未交付：`EntryService.recompute_evidence` 已实现，但没有触发它的权威服务路径，来源删除/升级 secret 后自动重算的闭环未验收。
- 历史行为回填未实现（`backfill_status` 恒为 `none`）。
- `memory_verify` 只做存在性探测，不 hash、不按资产分片、无暂停续跑；`memory_rebuild` 同步有界执行，不宣称可分片/可恢复。
- P4 本地语义分类未实现：intent 只来自显式入口或确定性映射。
- jobs v2 新任务只填 `item_revision`，`index_generation`/`embedding_generation` 为 `NULL`，完成度按 `unknown` 处理；memory 长任务无暂停/续跑/心跳。
- 派生 demand 不写逐事件 `memory_evidence`；`find` 的 subject 过滤是规范化 JSON 子串匹配，可能同值前缀误匹配。
- 类型 Schema 未实现（`metadata_coverage` 恒 `no_schema`）；`audience="cloud"` 读路径已实现但公共入口不可达。
- Agent 不会自动注入记忆上下文，只有模型主动调用工具；记忆写/遗忘没有 CLI/MCP 入口。
- 未做 5 万 items / 20 万 chunks / 100 GB 基准；未验证多进程并发迁移与大体量 v1→v2 迁移耗时。

## 6. 涉及文件

- 存储与领域：`src/infoworld/storage/database.py`、`src/infoworld/domain/memory.py`、`src/infoworld/domain/errors.py`。
- 记忆模块：`src/infoworld/memory/{__init__,settings,timezones,outbox,audit,permissions,suppression_key,entry_store,confirmations,events,demands,composition,completeness,integrity,entries,evidence,context,snapshots,status,jobs,service}.py`。
- 任务：`src/infoworld/jobs/{models,repository,queue,worker,__init__}.py`。
- 服务与入口：`src/infoworld/services/info_service.py`、`src/infoworld/api/application.py`、`src/infoworld/ipc/protocol.py`、`src/infoworld/ipc/application.py`、`src/infoworld/cli.py`、`src/infoworld/mcp_server.py`、`src/infoworld/agent/{types,registry,tools,service}.py`、`pyproject.toml`（`tzdata`）。
- 测试：`tests/test_memory_{foundation,entry_store,jobs,service,composition,completeness,events,demands,entries,context,snapshots,status,api,cli,mcp,agent_tools}.py`、`tests/test_jobs_v2.py`；并更新 `tests/test_storage_vectors.py`（新库 `schema_version == 5`）、`tests/test_agent_history.py`（v4 历史表在 v5 新库中仍存在）、`tests/test_agent_service.py`（工具数量/策略）中与本轮相关的断言。
- 文档：`docs/modules/memory.md`（新增）、`docs/modules/{storage,jobs,services-api,ipc-runtime,cli,mcp,agent}.md`、`docs/ipc-contract.md`、`README.md`、`docs/implementation-plan.md`、`docs/README.md`、本文件。
