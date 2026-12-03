# 模块：CLI 与 MCP（iw-cli）

> 代码位置：`crates/iw-cli/`（二进制 `infoworld`）
> 相关方案：[`../rust-core-rewrite-plan.md`](../rust-core-rewrite-plan.md) §8 M7、[`../implementation-review-round16.md`](../implementation-review-round16.md)
> 状态：**M7 已交付（2026-11-29）**；M8 删除 Python 实现后，本文件取代原 Python `cli.md` / `mcp.md` 作为当前状态。

## 职责与边界

- `iw-cli` 是一个独立的 `infoworld` 二进制，复用 `IwCore`：参数解析、展示与进程退出码在本 crate，**所有业务写入与读取都在 `iw-core`**，不直接打开 SQLite、不绕过 facade。
- 两个入口：普通 CLI（clap 子命令）与 `infoworld mcp serve --stdio`（rmcp stdio）。MCP 分支禁止 stdout 业务打印，协议流之外只允许 stderr。
- 不提供 `core serve/status/stop` 常驻核心生命周期命令；单条命令直接打开同一数据库，并发写由 WAL/`BEGIN IMMEDIATE`/租约保证。
- 不开放任意 SQL、Shell、删除、秘密读取；`add` 类命令只保存任务，后台处理由 `process` 或桌面默认 Worker 完成。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/main.rs` | 入口；先处理 MCP stdio（独占 stdout），再跑普通 CLI |
| `src/cli/**` | `args`（clap 命令树与参数）、`dispatch`（入口/退出码/错误上报）、`present`（人读/`--json` 呈现）、按域命令模块 `capture`/`retrieval`/`jobs`/`index_rag`/`agent`/`memory`/`models` |
| `src/contracts.rs` | 稳定 JSON 信封（`ok/data`、`ok/error`）与退出码映射 |
| `src/mcp/**` | `policy`（scope/权限/预算）、`inputs`（15 个工具入参 DTO）、`tools`（16 个工具实现）、`wire`（JSON 形状）、`budget`（输出裁剪）、`tests` |
| `src/mcp_server.rs` | 官方 `rmcp` stdio server、16 个工具注册与结构化拒绝 |
| `tests/cli.rs`、`tests/mcp_stdio.rs` | 真实二进制顺序/并行调用、stdio 握手与权限测试 |

## 当前实现

### CLI

- 17 个顶层命令 / 36 个叶子：`add`、`add-text`、`add-url`、`search`、`ask`、`show`、`list`、`jobs`、`retry`、`cancel`、`process`、`index {status,rebuild,vectors,pending}`、`rag {status,settings,configure}`、`agent {ask,audit}`、`memory {status,overview,composition,completeness,demands,find,read,settings,update-settings,audit}`、`models {status,list,download,import,use}`、`mcp serve`。
- `rag configure --embedding-provider` 新增 `builtin_onnx`（应用内 ONNX）：要求模型已下载到 `<data>/models/embeddings/<id>`，维度由目录固定；CLI 目前不提供内置模型下载/删除命令，这些操作在桌面设置页完成。`--embedding-device auto|cpu` 设置内置 ONNX 的推理设备（缺省 auto），非法值由 clap 以用法错误拒绝；该命令经 `update_rag_settings` 同步 ensure/重建向量代际。
- 全局选项：`--data-dir <DIR>`、`--json`。
- 成功 `--json`：stdout `{"ok":true,"data":...}`；失败：stderr `{"ok":false,"error":{"code","message","details","operation?"}}`。
- 退出码：`0` 成功、`1` 执行失败、`2` 用法错误、`3` 未找到、`4` 输入/校验、`5` 权限/策略拒绝（映射见 `contracts::exit_code_for`）。
- `add`/`add-text`/`add-url` 在任务仍 pending 时提示“运行 `infoworld process` 或启动桌面处理”；`process` 显式跑一次前台 Worker pass；不自动启动常驻 worker。
- `add-url` 只保存 URL 元数据，不联网抓取。

### MCP

- 16 个工具：12 个 info（`info_search`、`info_ask`、`info_job_status`、`info_get`、`info_update`、`info_capture`、`info_job_details`、`info_pipeline_settings_get`、`info_pipeline_settings_update`、`info_narratives_list`、`info_narratives_for_item`、`info_relations_for_item`）+ 4 个只读 memory（`memory_status`、`memory_overview`、`memory_find`、`memory_read`）。
- `info_capture`/`info_update` 接受 `cloud_policy`（默认 `cloud_allowed`，可显式 `local_only`），`info_get`/`info_capture` 的 item 字段会返回当前值；CLI `add`/`add-text`/`add-url` 提供 `--cloud-policy`。
- 默认只读；`info_ask` 需 `--allow-ask`，写工具（`info_capture`、`info_update`、`info_pipeline_settings_update`）需 `--allow-write`，LLM 生成需 `--allow-llm`，记忆只读工具需 `--allow-memory-read`；`--no-read` 关闭读工具。`memory:write` scope 可授予但当前版本没有写工具。
- 新增只读工具直接映射 core facade：`info_job_details` 返回 `{job, pipeline}`（非流水线 `pipeline=null`，含全部 stage attempts 与最新日志）；`info_pipeline_settings_get` 返回 settings+definitions；`info_narratives_list`（limit 1-200/默认 20）与 `info_narratives_for_item`；`info_relations_for_item` 返回无向关联与证据。按 item 的两个工具要求 item 存在，未知返回 `item_not_found`。
- `info_pipeline_settings_update` 接受与 get 返回相同的 `settings` 对象，经 `PipelineSettings` 严格反序列化与 `desktop_update_pipeline_settings` 校验；未知 stage/option、错误类型、越界均返回 `validation_error` 且零写入。
- 输出/正文/搜索预算：`max_output_chars` 默认 16,000（下限 256），正文 8,000，搜索 limit 20；`memory_find` limit 100、`memory_read` limit 8,000/offset 1,000,000。
- 越权调用返回结构化 `{ok:false,error}`（`scope_not_allowed`、`memory_scope_not_allowed` 等），不执行工具；`list_tools` 只列出已授权工具。
- stdio 用 `rmcp` 行分隔 JSON 帧；业务日志走 stderr，`main.rs` 在锁定 stdio 前先接管 MCP 分支。
- 第 18 轮已在 DSH desktop（`@deepseek-ai/dsh-mcp-client`，stdio）中作为真实外部客户端接入并验证 `initialize`/`tools/list`/`tools/call` 与重连；配置型 bundle 位于 `.dsh/bundles/infoworld-mcp/`（默认读写日常库，工作区外二进制副本以规避 DSH 子进程沙箱），结果见 [`../mcp-verification-round18.md`](../mcp-verification-round18.md) §7/§9。

## 不变量与安全约束

1. CLI/MCP 业务只经 `IwCore` facade；禁止直接 SQL/对象库读写或第二写入者。
2. 默认只读；写/问/LLM/记忆 scope 必须显式授予，环境变量等价开关与命令行一致。
3. 稳定 JSON 形状与退出码不随命令漂移；错误码原样透传，不回退成通用错误。
4. 秘密与绝对路径不进入 stdout、错误、审计或日志；`--json` 也不返回密钥。
5. MCP stdout 只允许协议消息；任何业务打印走 stderr，避免污染传输。

## 已知限制

- 没有常驻核心/`core *` 命令；跨进程并发写依赖 SQLite 锁与任务租约，不提供守护进程。
- MCP 只支持 stdio；HTTP/SSE 传输未实现。
- `memory:write` 无工具，CLI 也无可写记忆命令之外的管理入口（更新设置、遗忘等仍限 API 能力）。
- 真实外部 MCP 客户端未进入仓库自动化门禁；第 18 轮已用 DSH desktop 手工验证真实客户端（`docs/mcp-verification-round18.md` §7 V08、§9 重验），stdio 测试仍用协议帧模拟。
- 叙事形成依赖真实模型；2026-12-01 已在隔离目录复用现有 provider 验证项目/旅行/同一 item 多叙事/增长/拆分（`docs/mcp-verification-round18.md` §10）。`cloud_policy` 已可通过 MCP `info_capture`/`info_update` 与 CLI `add*` 的 `--cloud-policy` 逐条关闭（默认允许，旧条目由 core 迁移）；模型偶发非 JSON 已改为可重试。
- 真实 LLM/嵌入远端调用依赖用户配置，自动化只用本地 mock/脚本 provider。

## 测试

| 范围 | 位置 | 覆盖 |
| --- | --- | --- |
| CLI 契约 | `src/contracts.rs` | JSON 信封形状、退出码分类、pending 提示 |
| CLI 端到端 | `tests/cli.rs` | 真实二进制收入/列表/搜索/详情/任务/设置/错误码/`--json` |
| MCP 策略 | `src/mcp.rs` | 权限矩阵、scope 解析、预算、工具集合、job 详情/设置/叙事/关联工具 |
| MCP stdio | `tests/mcp_stdio.rs` | 握手、`tools/list`、`tools/call`、越权拒绝、stdout 纯协议、新工具真实子进程 round-trip |

M7 主代理实测：`cargo test -p iw-cli` **57 passed / 0 failed**；全仓 **1491 passed / 0 failed / 0 ignored**；CLI 18 组顺序/并行真实进程调用通过。

## 变更记录

- 2026-12-03：`rag configure` 新增 `--embedding-device auto|cpu`，把设备写入 `embedding.device` 并复用核心校验/重建；测试覆盖 cpu 生效与非法值用法错误。涉及 `crates/iw-cli/src/cli/{args,index_rag}.rs`、`tests/cli.rs`；验证：`scripts\check.cmd` **1695 passed / 0 failed**。
- 2026-12-02：`rag configure --embedding-provider` 新增 `builtin_onnx` 取值，转发核心的目录维度校验；内置模型下载/删除仍只在桌面设置页。涉及 `crates/iw-cli/src/cli/args.rs`；验证：`cargo check --workspace --all-targets` 通过（CLI 测试见全量门禁）。

- 2026-12-01：架构优化 Phase 0+1：`iw-cli` 只依赖 `iw-core`（删除 `iw-domain`/`iw-jobs`/`iw-memory`/`iw-parsing`/`iw-rag` 与未用 `tempfile`）；`cli.rs` 2590 行拆为 `cli/**`，`mcp.rs` 3143 行拆为 `mcp/**`；修正 `info_search`/`info_capture`/`info_update` 描述中过期的 `type` 与 `local_only` 默认值。涉及 `crates/iw-cli/Cargo.toml`、`crates/iw-cli/src/**`；验证：`cargo test -p iw-cli` **64 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）、前端 **149 passed** + typecheck、桌面 Rust **16 passed**。
- 2026-12-01：云端默认改为允许（新条目/CLI/MCP 默认 `cloud_allowed`，可显式 `local_only`；旧条目由 core 迁移）；CLI/MCP 行为不变，仅默认值变化。涉及 `crates/iw-core/src/{core,cloud_migration}.rs`；验证：workspace **1647 passed**、`iw-cli` 测试通过。
- 2026-12-01：MCP `info_capture`/`info_update` 与 CLI `add*` 新增 `cloud_policy` 入口；`info_get` 返回真实 `cloud_policy`；模型非 JSON 输出在流水线改为可重试（CLI 只消费结果）。涉及 `crates/iw-core/src/{dto,core,agent}.rs`、`crates/iw-cli/src/{cli,mcp,mcp_server}.rs`、`crates/iw-storage/src/repositories.rs`、`desktop/src/bridge/generated/{CaptureTextInput,LibraryItem}.ts`；验证：`cargo test -p iw-cli` **64 passed**、`scripts\check.cmd` 通过、全 workspace **1627 passed / 0 failed / 0 ignored**，前端 115 + typecheck、桌面 Rust 14。
- 2026-12-01：按第 18 轮清单 §10 在隔离目录复用现有 provider 完成真实模型叙事验证（项目/旅行/同一 item 多叙事/增长/拆分，MCP 读取通过）；记录 item `cloud_policy` 无公开入口与模型偶发 `invalid_json`。涉及 `docs/mcp-verification-round18.md`；验证：MCP + `infoworld process`，证据 `target/mcp-round18/V11-model/`。
- 2026-11-30：MCP 工具从 10 扩到 16（12 info + 4 memory）：新增 `info_job_details`、`info_pipeline_settings_get/update`、`info_narratives_list`、`info_narratives_for_item`、`info_relations_for_item`（新增 core facade `relations_for_item`）；设置写入走 write scope，非法值零写入。涉及 `crates/iw-core/src/pipeline.rs`、`crates/iw-cli/src/{mcp,mcp_server}.rs`、`crates/iw-cli/tests/mcp_stdio.rs`；验证：`cargo test -p iw-core pipeline` 11 passed、`cargo test -p iw-cli` 62 passed、`scripts\check.cmd` 通过、全 workspace 101 suites **1611 passed / 0 failed / 0 ignored**；第 18 轮 V09/V10 重验通过，V11 仍受限（叙事形成无模型）。
- 2026-11-30：第 18 轮真实 MCP 验证 V01–V12 完成（8 通过 / 4 受限）；新增 DSH 配置型 bundle `.dsh/bundles/infoworld-mcp/` 并安装到 desktop profile（`mcp__infoworld__*`），确认 job 详情/流水线设置/叙事关联仍无 MCP 工具。涉及 `.dsh/bundles/infoworld-mcp/**`、`docs/mcp-verification-round18.md`；验证：`target/mcp-round18/harness/run_cases.py` V01–V06 通过、V07/V08 通过、V09–V12 受限。
- 2026-11-29：M7 交付 clap 16 顶级/31 叶子与 rmcp 10 工具、权限/预算、真实 stdio；M8 T1 删除 Python `cli.py`/`mcp_server.py` 后，本文件成为 CLI/MCP 当前状态文档。涉及 `crates/iw-cli/**`、`docs/modules/{cli,mcp}.md`（归档）；验证：`cargo test -p iw-cli` 57 passed，全仓 1491 passed（M7 基线；M8 T1 复跑见 round17）。
