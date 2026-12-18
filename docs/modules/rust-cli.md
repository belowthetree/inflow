# 模块：CLI 与 MCP（inflow-cli）

> 代码位置：`crates/inflow-cli/`（二进制 `inflow`）
> 状态：**M7 已交付（2026-11-29），外部订阅 Phase 1–4 与双语 CLI 演进中（2026-12-19）**；M8 删除 Python 实现后，本文件取代原 Python `cli.md` / `mcp.md` 作为当前状态。

## 职责与边界

- `inflow-cli` 是一个独立的 `inflow` 二进制，复用 `IwCore`：参数解析、展示与进程退出码在本 crate，**所有业务写入与读取都在 `inflow-core`**，不直接打开 SQLite、不绕过 facade。
- 两个入口：普通 CLI（clap 子命令，含隐藏内部子命令 `inflow native-host`）与 `inflow mcp serve --stdio`（rmcp stdio）。MCP 分支与 `native-host` 分支禁止随意的 stdout 业务打印，协议流之外只允许 stderr。
- 不提供 `core serve/status/stop` 常驻核心生命周期命令；单条命令直接打开同一数据库，并发写由 WAL/`BEGIN IMMEDIATE`/租约保证。
- 不开放任意 SQL、Shell、删除、秘密读取；`add` 类命令只保存任务，后台处理由 `process` 或桌面默认 Worker 完成。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/main.rs` | 入口；先处理 MCP stdio（独占 stdout），再跑普通 CLI |
| `src/cli/**` | `args`（clap 命令树与参数，含全局 `--lang` 与隐藏 `NativeHost`）、`messages`（零依赖双语文案、`--lang` > `INFOWORLD_LANG` > `LC_ALL`/`LC_MESSAGES`/`LANG` > OS > `en` 解析与中文 `clap` 帮助树覆盖）、`dispatch`（入口/退出码/错误上报，打开 `IwCore` 后写入 `runtime_locale`）、`native_host`（WebExtensions `u32 LE` + UTF-8 JSON 原生宿主、分片重组、`Ping` 先行探活与 `StartupLock` 协调的在线 `IFW1`/离线 `IwCore::open` 投递、65s 图像直链超时、不重复落库保护及向后兼容的 `messageKey`/`messageParams` 本地化字段）、`present`（人读/`--json` 呈现）、按域命令模块 `capture`/`retrieval`/`jobs`/`index_rag`/`agent`/`memory`/`entities`/`models` |
| `src/contracts.rs` | 稳定 JSON 信封（`ok/data`、`ok/error`）与退出码映射 |
| `src/mcp/**` | `policy`（scope/权限/预算，含 5,500 字检索上限）、`inputs`（工具入参 DTO）、`tools`（19 个工具实现与 `McpImageOutcome`）、`wire`（分页正文/JSON 形状）、`budget`（输出裁剪）、`tests` |
| `src/mcp_server.rs` | 官方 `rmcp` stdio server、19 个工具注册（含 `info_view_image` 图片内容块）与结构化拒绝 |
| `tests/cli.rs`、`tests/mcp_stdio.rs` | 真实二进制顺序/并行调用、stdio 握手与权限测试 |
| `scripts/{cloud-live-check,cloud-live-mcp-verify}.mjs`、`crates/inflow-core/examples/cloud_live_setup.rs` | 可选真实云端 CLI/MCP 验收：从真实库副本准备全新隔离库，CLI 执行 process/retry/ask，MCP stdio 验证设置、五工序详情、写入与 LLM 问答；报告只含状态/计数，不含秘密或模型原文 |

## 当前实现

### CLI

- 19 个顶层命令 / 59 个叶子：`add`、`add-text`、`add-url`、`search`、`ask`、`show`、`list`、`jobs`、`retry`、`cancel`、`process`、`index {status,rebuild,vectors,pending}`、`rag {status,settings,configure}`、`agent {ask,audit}`、`memory {status,overview,composition,completeness,demands,find,read,settings,update-settings,audit,clear-behavior}`、`entities {search}`、`models {status,list,download,import,use}`、`subscription {list,discover,test,add,add-email,add-webpage,add-maildir,sync,enable,disable,remove,runs,import-opml,export-opml,digest {list,add,run,enable,disable,remove,runs}}`、`mcp serve`。
- `subscription` 命令组支持 `--lang` 与 `--json` 双语信封；HTTP 与 IMAP 凭据均仅通过环境变量（`--token-env` / `--password-env`）或标准输入（`--token-stdin` / `--password-stdin`）读取，不在命令行参数传明文密钥。`add` 别名 `add-feed`（仅用于 Feed），`add-email` 新增只读 IMAP 邮件订阅（支持 `--preset`、`--host`/`--port`/`--security`、`--mailbox`、`--lookback-days`、`--attachment-policy`、`--allow-sender`/`--block-sender`/`--require-list-unsubscribe` 及 `--send-imap-id`），`add-webpage` 新增无 RSS 网页变更监控订阅（支持 `--selector`、`--exclude-selector`、`--change-mode {update_in_place,snapshot_per_change}`、`--no-diff`、`--min-change-chars`、HTTP 认证环境变量/标准输入与关键词/私网策略），`add-maildir` 新增本地 Maildir / `.eml` 目录只读订阅（支持 `--no-subfolders`、`--lookback-days`、`--initial-max-items`、`--attachment-policy`、`--save-inline-images`、`--no-skip-auto-submitted` 及发件人/关键词过滤，拒绝凭据），`test` 支持 `--kind {rss_atom,json_feed,web_page,local_maildir}` 与 `--selector`，`disable`/`enable` 别名 `pause`/`resume`，默认新建策略为 `normal + cloud_allowed`（传 `--security-level private` 时由核心强制锁定 `local_only`）；`digest {list,add,run,enable,disable,remove,runs}` 管理 AI 定期订阅简报计划并生成带可点击 `Item` ID 溯源的 Markdown 简报（遵循 `private => local_only` 与未配置/离线大模型时本地抽取回退；MCP 维持只读零变更边界）。
- `memory clear-behavior [--confirm <TOKEN>]`（T5.1）：不带 `--confirm` 只向 core 申请一次性 token（`operation=memory_clear_behavior_history`，`memory_scope` 目标），打印 token、过期时间与“带 `--confirm <token>` 重新执行”提示；带 token 调用 `memory_clear_behavior_history` 并打印 `events / derived_demands / kept_entries`。空 token 为 `validation_error`（退出码 4），无效/过期/已用 token 为 `memory_confirmation_required`（退出码 5）且不删数据；`--json` 走既有信封，不新增 MCP 工具。
- `rag configure --embedding-provider` 新增 `builtin_onnx`（应用内 ONNX）：要求模型已下载到 `<data>/models/embeddings/<id>`，维度由目录固定；CLI 目前不提供内置模型下载/删除命令，这些操作在桌面设置页完成。`--embedding-device auto|cpu` 设置内置 ONNX 的推理设备（缺省 auto），非法值由 clap 以用法错误拒绝；该命令经 `update_rag_settings` 同步 ensure/重建向量代际。
- 全局选项：`--data-dir <DIR>`、`--json`、`--lang <LOCALE>`（`system` / `zh-CN` / `en`；非法值返回 `usage_error` 退出码 `2`；优先级：`--lang` > `INFOWORLD_LANG` > `LC_ALL` > `LC_MESSAGES` > `LANG` > `preferred_ui_languages()` > `en`）。
- 成功 `--json`：stdout `{"ok":true,"data":...}`；失败：stderr `{"ok":false,"error":{"code","message","details","operation?"}}`。
- 退出码：`0` 成功、`1` 执行失败、`2` 用法错误、`3` 未找到、`4` 输入/校验、`5` 权限/策略拒绝（映射见 `contracts::exit_code_for`）。
- `add`/`add-text`/`add-url` 在任务仍 pending 时按当前语言输出 `pending_job_hint_for`（均保留 `` `inflow process` `` 字面量）；`process` 显式跑一次前台 Worker pass；不自动启动常驻 worker。
- `add-url` 只保存 URL 元数据，不联网抓取。
- `entities search --query <Q> --kind <category|tag|narrative> [--limit N]`：把查询嵌入后与流水线写下的分类 / 标签 / 叙事实体向量比对；`--kind` 大小写不敏感、非法值由 core 返回 `validation_error`（退出码 4），`--limit` 1–20、默认 10。人类可读每行 `score  kind  key  title (item_count)`，空结果打印 `No entities.`；`--json` 走既有信封。

### MCP

- **20 个工具**：16 个 info（`info_search`、`info_ask`、`info_job_status`、`info_get`、`info_update`、`info_capture`、`info_job_details`、`info_pipeline_settings_get`、`info_pipeline_settings_update`、`info_narratives_list`、`info_narratives_for_item`、`info_relations_for_item`、`info_entity_search`、`info_folder_entries`、`info_view_image`、`info_subscriptions_list`）+ 4 个只读 memory（`memory_status`、`memory_overview`、`memory_find`、`memory_read`）。其中 `info_subscriptions_list` 通过专用最小投影结构仅返回订阅名称、类型、启停与同步状态/错误码及调度器摘要，绝不暴露源 URL / 网页 CSS 选择器及排除规则 / 本机 Maildir 路径 / IMAP 主机与邮箱文件夹、凭据状态、关键词或发件人过滤规则、安全/云策略、默认分类/标签或原始错误正文。
- **检索优化与预览边界（2026-12-10）**：`info_search`（保持 `results` 顶层键）按 `item_id` 去重合并匹配信号 `match`，省略 `document_id`/`chunk_id`/空值，补充 `kind`/`source`/`folder`（含匹配子项）与 `previews` 句柄，按结果数自适应 snippet 上限（360/220/140）受限于 `5,500` 字紧凑上限；`info_get` 支持 `offset`/`max_text_chars` 分页并返回 `folder`/`previews`；`info_folder_entries` 浏览或过滤文件夹子项（limit 1–50、offset）；`info_view_image` 返回无 base64 的结构化元数据与 `rmcp::model::ContentBlock::image`（bounded JPEG，`detail=low/high`）。MCP 边界固定 `allow_local_only = false`，拒绝 `local_only`/`private`/`secret` 图片并屏蔽其预览句柄。
- `info_capture`/`info_update` 接受 `cloud_policy`（普通条目缺省 `cloud_allowed`，可显式传 `local_only`；`private` 条目缺省且恒为 `local_only`，不能被放宽成 `cloud_allowed`，否则 `validation_error(field=cloud_policy, reason=private_requires_local_only)`），`info_get`/`info_capture` 的 item 字段会返回当前值；CLI `add`/`add-text`/`add-url` 提供 `--cloud-policy`。CLI/MCP 只透传，默认值由 core 决定。
- 默认只读；`info_ask` 需 `--allow-ask`，写工具（`info_capture`、`info_update`、`info_pipeline_settings_update`）需 `--allow-write`，LLM 生成需 `--allow-llm`，记忆只读工具需 `--allow-memory-read`；`--no-read` 关闭读工具。`memory:write` scope 可授予但当前版本没有写工具。
- 新增只读工具直接映射 core facade：`info_job_details` 返回 `{job, pipeline}`（非流水线 `pipeline=null`，含全部 stage attempts 与最新日志）；`info_pipeline_settings_get` 返回 settings+definitions；`info_narratives_list`（limit 1-200/默认 20）与 `info_narratives_for_item`；`info_relations_for_item` 返回无向关联与证据。按 item 的两个工具要求 item 存在，未知返回 `item_not_found`。
- `info_entity_search` 映射 `IwCore::semantic_entity_search`：`kind` 仅 `category`/`tag`/`narrative`（大小写不敏感，其余 `validation_error` 且 `details["field"]="kind"`），`limit` 1–20、默认 10（越界 `validation_error`，`details["field"]="limit"`），空白 `query` 由 core 返回 `invalid_query`；输出裁剪为 `{query,kind,total,hits:[{kind,key,score,title,summary,item_count}]}`（`score` 保留 3 位小数，不返回 `provider_id`/`model`/`dimensions`/`degraded*`）。
- `info_pipeline_settings_update` 接受与 get 返回相同的 `settings` 对象，经 `PipelineSettings` 严格反序列化与 `desktop_update_pipeline_settings` 校验；未知 stage/option、错误类型、越界均返回 `validation_error` 且零写入。
- 输出/正文/搜索预算：`max_output_chars` 默认 16,000（下限 256），正文 8,000，搜索 limit 20；`memory_find` limit 100、`memory_read` limit 8,000/offset 1,000,000。
- 越权调用返回结构化 `{ok:false,error}`（`scope_not_allowed`、`memory_scope_not_allowed` 等），不执行工具；`list_tools` 只列出已授权工具。
- stdio 用 `rmcp` 行分隔 JSON 帧；业务日志走 stderr，`main.rs` 在锁定 stdio 前先接管 MCP 分支。
- **阻塞边界（2026-12-09 实机修复）**：`InflowServer` 持有 `Arc<IwCore>`；`info_ask`、`info_search`、`info_entity_search` 可能进入远端 blocking chat/embedding provider，整次工具调用（权限、预算与 core facade）经 `tokio::task::spawn_blocking` 执行。JoinError/panic 映射为固定、无路径的 `internal_error` 工具结果，不挂起、不回显 panic；其余工具保持同步分发。
- 第 18 轮已在 DSH desktop（`@deepseek-ai/dsh-mcp-client`，stdio）中作为真实外部客户端接入并验证 `initialize`/`tools/list`/`tools/call` 与重连；配置型 bundle 位于 `.dsh/bundles/inflow-mcp/`（默认读写日常库，工作区外二进制副本以规避 DSH 子进程沙箱）。

## 不变量与安全约束

1. CLI/MCP 业务只经 `IwCore` facade；禁止直接 SQL/对象库读写或第二写入者。
2. 默认只读；写/问/LLM/记忆 scope 必须显式授予，环境变量等价开关与命令行一致。
3. 稳定 JSON 形状与退出码不随命令漂移；错误码原样透传，不回退成通用错误。
4. 秘密与绝对路径不进入 stdout、错误、审计或日志；`--json` 也不返回密钥。
5. MCP stdout 只允许协议消息；任何业务打印走 stderr，避免污染传输。

## 已知限制

- 没有常驻核心/`core *` 命令；跨进程并发写依赖 SQLite 锁与任务租约，不提供守护进程。
- MCP 只支持 stdio；HTTP/SSE 传输未实现。
- `memory:write` 无工具；CLI 只提供记忆设置、审计与 `memory clear-behavior` 三个管理入口，遗忘/取消抑制等仍限 API 能力。
- 真实外部 MCP 客户端未进入仓库自动化门禁；第 18 轮已用 DSH desktop 手工验证真实客户端，stdio 测试仍用协议帧模拟。
- 叙事形成依赖真实模型；2026-12-01 已在隔离目录复用现有 provider 验证项目/旅行/同一 item 多叙事/增长/拆分。`cloud_policy` 已可通过 MCP `info_capture`/`info_update` 与 CLI `add*` 的 `--cloud-policy` 逐条关闭（默认允许，旧条目由 core 迁移）；模型偶发非 JSON 已改为可重试。
- 真实 LLM/嵌入远端调用依赖用户配置，默认自动化只用本地 mock/脚本 provider；`scripts/cloud-live-check.mjs` 提供显式 opt-in 的真实云端验收，必须传入隔离工作目录，正常测试套件不访问真实用户库。

## 测试

| 范围 | 位置 | 覆盖 |
| --- | --- | --- |
| CLI 契约 | `src/contracts.rs` | JSON 信封形状、退出码分类、pending 提示 |
| CLI 端到端 | `tests/cli.rs` | 真实二进制收入/列表/搜索/详情/任务/设置/错误码/`--json` |
| MCP 策略 | `src/mcp.rs` | 权限矩阵、scope 解析、预算、工具集合、job 详情/设置/叙事/关联/实体检索工具 |
| MCP stdio | `tests/mcp_stdio.rs`、`mcp_server.rs` 内联 | 握手、`tools/list`、`tools/call`、越权拒绝、stdout 纯协议、新工具真实子进程 round-trip；multi_thread runtime 中 `info_ask` 从 blocking pool 返回并复用 runtime，panic 任务映射为固定无路径 `internal_error` |

M7 主代理实测：`cargo test -p inflow-cli` **57 passed / 0 failed**；全仓 **1491 passed / 0 failed / 0 ignored**；CLI 18 组顺序/并行真实进程调用通过。

2026-12-09 `E:\Asset\model` 修复验收：真实库副本保持保存配置 1024/max，CLI `process` 通过代码的必交工具最低 4096 预算使 `folder_synthesis=succeeded` 并写入 135 字概览；安全报告 `target/easset-model-diagnosis.json`，真实源库未修改。workspace **127 suites / 2099 passed / 0 failed / 5 ignored**、桌面 Rust **45 passed**、前端 **464 passed** + typecheck/build 全绿。

2026-12-09 叙事工具化后：pipeline **170 passed**、CLI/MCP **69 passed**、workspace **127 suites / 2097 passed / 0 failed / 5 ignored**、桌面 Rust **45 passed**、前端 **464 passed** + typecheck/build。真实 `max` 已验证普通/多条目 `submit_narratives` 与文件夹五工序成功，但 MCP 笔记受持续 provider error 影响；隔离 `high` 完整 CLI/MCP 验收 `ok=true`、零重试，报告 `target/cloud-live-narrative-tool-high-20261209-131555/report.json`。

2026-12-09 断言修复后：core **322 passed / 0 failed / 5 ignored**，CLI/MCP **69 passed / 0 failed**，`scripts/check.cmd` 的 rustfmt、workspace clippy `-D warnings` 与 `cargo test --workspace` 全部通过（**127 suites / 2092 passed / 0 failed / 5 ignored**）。MCP job details/settings 均严格断言五道工序，并显式核对 `definitions[4] = folder_synthesis`。

真实云端验收使用以下入口（路径仅为占位，工作目录必须不存在）：

```powershell
cargo build -p inflow-cli --locked
cargo build -p inflow-core --example cloud_live_setup --locked
node scripts/cloud-live-check.mjs `
  --binary target/debug/inflow.exe `
  --setup target/debug/examples/cloud_live_setup.exe `
  --source-data-dir <SOURCE_DATA_DIR> `
  --work-dir <NEW_ISOLATED_WORK_DIR>
```

脚本允许模型 `invalid_json` 走队列自身的 `retry_wait`，并在终态可重试的 `invalid_json` / `validation_error` / `llm_provider_error` 失败时最多执行两次 CLI `retry`；其它失败立即终止。源库副本在准备后删除，真实源库不被直接打开或修改。`cloud-live-mcp-verify.mjs` 可从已完成流水线的隔离库恢复 MCP 搜索/实体/LLM 问答验收，报告显式标记 resumed，避免为了无关的叙事随机失败反复调用模型。

**2026-12-09 实机结果**：真实 `opencode_go / deepseek-v4.1-flash`，源库档位 `max` 保持不变，隔离库使用 `high`。CLI 处理 6 个任务、文件夹概览写回 80 字、LLM 问答 `answered` 且 1 条引用；MCP 13 个授权工具、文件夹五工序全部 succeeded（含 `submit_folder_analysis`）、MCP 笔记分类/叙事 succeeded、混合搜索 2 条、实体检索 3 条，LLM 问答 `answered` 且 2 条引用，stdio 正常退出且 stderr 为空。合并报告：`target/cloud-live-green-20261209-104959/acceptance-final.json`（`ok=true`，`verification.resumed=true`，MCP 详情已重新读取）。对照中 `max` 档位的叙事文本 JSON 多次耗尽自动与两次显式重试，属于保留的模型稳定性限制。

## 变更记录

- 2026-12-19（外部订阅机制 Phase 4 — `add-webpage` / `add-maildir`、`test --kind` 与 MCP 脱敏覆盖）：`crates/inflow-cli` 将 `subscription` 子命令树扩至 **19 顶层 / 59 叶子**，新增 `subscription add-webpage`（CSS 主/排除选择器、变化模式、`--no-diff`、`--min-change-chars`、HTTP auth env/stdin 与过滤策略）与 `subscription add-maildir`（`--no-subfolders`、回溯天数/批量上限、附件与发件人/关键词过滤、无凭据入参），扩展 `subscription test --kind {rss_atom,json_feed,web_page,local_maildir} [--selector ...]` 与 `zh-CN`/`en` 双语帮助；补充 `info_subscriptions_list_redacts_webpage_and_local_maildir_details` 校验网页 URL/CSS 选择器与本机 Maildir `rootPath` 均不出现在 MCP 只读响应中，以及 `cli_subscription_webpage_and_local_maildir_lifecycle` 端到端测试。涉及 `crates/inflow-cli/{src/{cli/{args,dispatch,messages,subscriptions}.rs,mcp/tests.rs},tests/subscriptions.rs}`。

- 2026-12-16（多语言支持 Phase 5 — `native_host.rs` 结构化 `messageKey`/`messageParams`）：在 `NativeResponse` 新增可选 `message_key`（`messageKey`）与 `message_params`（`messageParams`，`#[serde(default, skip_serializing_if = "Vec::is_empty")]`），新增 `NativeResponse::error_with_key` 与 `online_capture_message_key`，在 `OfflineCaptureOutcome` 记录 `message_key`，覆盖 `run_session` 帧/解析错误、`handle_ping`、`handle_image_{begin,chunk,commit}`、离线/在线 `Capture{Image,ImageUrl,Text,Url}` 及 `desktop_ipc_error` / `desktop_starting`，同时完整保留既有中文 `message` 字段以兼容旧版扩展；新增单测 `responses_include_message_keys_and_omit_empty_message_params` 并在超时测试补齐 `message_key` 断言（且由 `extensions/browser-clipper/protocol.test.mjs` 跨文件校验所有 `native*` 键均存在于 `_locales/en/messages.json`）。涉及 `crates/inflow-cli/src/cli/native_host.rs`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-cli --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-cli --locked` **5 suites / 82 passed / 0 failed**（lib 42 + main 0 + `cli.rs` 26 + `mcp_stdio.rs` 14 + doc-tests 0）。

- 2026-12-16（多语言支持 Phase 4 — CLI `--lang`、环境变量优先级与双语帮助/输出）：`cli/args.rs` 新增全局 `--lang <LOCALE>`；新增零依赖 `cli/messages.rs` 实现参数预扫（遇 `--` 停止）、`--lang` > `INFOWORLD_LANG` > `LC_ALL`/`LC_MESSAGES`/`LANG`（忽略 `C`/`POSIX`/`system` 并剥离 `.UTF-8`/`@modifier`）> `preferred_ui_languages()` > `en` 解析（非法 `--lang` 返回退出码 `2` 并列出 `system, zh-CN, en`）及 `localize_command`（`zh-CN` 覆盖根命令、全局参数与全部子命令 `about`）；`cli/dispatch.rs` 在解析前本地化 `clap::Command`，打开 `IwCore` 后调用 `core.set_runtime_locale(locale)`，人类可读错误前缀本地化；`contracts.rs` 新增 `pending_job_hint_for`（保留 `pending_job_hint` 默认中文与双语 `` `inflow process` `` 字面量）；`present.rs` 及 `capture`/`jobs`/`retrieval`/`entities`/`agent`/`index_rag`/`models`/`memory` 支持双语人类可读输出，`--json` 信封键、退出码（`0–5`）、枚举值、RFC 3339 时间戳与 MCP 协议（保持英文）严格不变；`tests/cli.rs` 进程内辅助在未显式指定 `--lang` 时前置 `--lang en`（子进程用例注入 `INFOWORLD_LANG=en`）并新增 `cli_locale_flag_env_help_and_invalid_value`。涉及 `crates/inflow-cli/{src/{contracts.rs,cli/**},tests/cli.rs}`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-cli --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-cli --locked` **4 suites / 81 passed / 0 failed**（lib 41 + main 0 + `cli.rs` 26 + `mcp_stdio.rs` 14；注：因同批 `inflow-core` `webpage.rs` 先行失败中止，未单独执行 `inflow-cli` doc-tests）。

- 2026-12-16（`quick_capture_review.md` 审查修复）：`cli/native_host.rs` 改为 `Ping` 先行探活并提高 `capture_image_url` 超时至 `65s`；在 `Ping` 已确认在线或遇到 `TransportError`/`desktop_ipc_error` 后绝不静默回退离线写入，离线打开 `IwCore` 前持有 `StartupLock`（5s）并二次 `Ping` 复核，新增 `post_write_timeout_surfaces_ipc_error_without_offline_duplicate_write` 回归测试。涉及 `crates/inflow-cli/src/cli/native_host.rs`；验证：`cmd /c scripts\check.cmd` → `inflow-cli` **4 suites / 78 passed / 0 failed**。

- 2026-12-16（全局快速采集 Phase 3A）：引入 `base64.workspace = true`，在 `cli/args.rs`/`cli/dispatch.rs`/`cli/native_host.rs` 新增隐藏内部子命令 `inflow native-host`（同步自动识别 Chromium `chrome-extension://...` 与 Firefox 扩展传入路径；处理 `u32 LE`+UTF-8 JSON Native Messaging 协议、多帧图片分片重组及离线回退不拉起 `start_worker()`）；涉及 `crates/inflow-cli/{Cargo.toml,src/{cli/{args,dispatch,mod,native_host}.rs,lib.rs,main.rs}}`；验证：`cmd /c scripts\check.cmd` → `inflow-cli` **4 suites / 77 passed / 0 failed**（真实 Chrome/Edge/Firefox 拉起测试待实机验收）。

- 2026-12-12（项目更名「信息流 / inflow」）：包名 `iw-cli` → `inflow-cli`、二进制 `infoworld` → `inflow`、MCP server 名 `infoworld` → `inflow`、工具前缀 `mcp__infoworld__` → `mcp__inflow__`；`INFOWORLD_*` 环境变量与 legacy Python 引用保留。涉及 `crates/inflow-cli/`、`.dsh/bundles/inflow-mcp/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-09（`submit_narratives` 实机验收）：复用隔离 CLI/MCP harness，源库 `max` 不变。`high` 完整运行 `ok=true`、零显式重试，CLI 5 jobs + MCP 2 jobs、文件夹五工序、MCP 笔记叙事、搜索 2、实体 3、CLI/MCP LLM 问答（1/2 引用）通过且 stderr clean；`max` 的普通/多条目工具与文件夹五工序亦成功，但持续 provider error 的 MCP 笔记不记为全量通过。验收脚本允许对终态 `invalid_json` / `validation_error` / `llm_provider_error` 最多两次显式 CLI retry，其他错误立即失败。

- 2026-12-09（真实云端 CLI/MCP 验收通过）：在隔离合成库使用真实 `opencode_go/deepseek-v4.1-flash`（源 `max` 不变、测试 `high`），CLI process/show/ask 与 MCP 五工序详情、文件夹工具、搜索、实体检索、LLM 问答和正常关闭全部通过；MCP 问答 2 条引用、stderr 无 runtime panic。新增可恢复验收脚本，最终 `acceptance-final.json` 为 `ok=true` 并明确 resumed 证据边界。`max` 叙事 JSON 稳定性限制已记录。

- 2026-12-09（失败断言与 MCP 实机阻塞修复）：CLI/MCP 五工序断言同步并显式核对 `folder_synthesis`；实机 `info_ask(mode=llm)` 发现 async worker 内 blocking Reqwest runtime drop panic，`InflowServer` 改持 `Arc<IwCore>`，`info_ask` / `info_search` / `info_entity_search` 整次调用迁入 `tokio::task::spawn_blocking`，panic/JoinError 固定映射无路径 `internal_error`。新增 multi_thread runtime 复用与 panic 脱敏回归。新增 `scripts/cloud-live-check.mjs` 与 `cloud_live_setup` 隔离真实云端验收入口。验证：CLI/MCP **69 passed / 0 failed**、workspace **127 suites / 2092 passed / 0 failed / 5 ignored**、桌面 Rust **45 passed**、前端 **464 passed** + typecheck/build。

- 2026-12-08（普通文本/文件/URL 默认允许云端处理）：同步核心默认值变更，更新 CLI `add`/`add-text`/`add-url` 的 `--cloud-policy` 帮助说明与 MCP `info_capture`/`info_update` 工具及入参描述（普通条目缺省 `cloud_allowed`，`private` 恒为 `local_only`）；`tests/cli.rs` 默认断言同步为 `cloud_allowed` 并保留显式 `local_only` 断言。涉及 `crates/inflow-cli/{src/{cli/args,mcp/inputs,mcp_server}.rs,tests/cli.rs}`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-cli --no-deps --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-cli --test cli` **25 passed / 0 failed**、`--test mcp_stdio` **12 passed / 1 既有失败**（`mcp_stdio.rs:754` 旧 4/5 工序计数断言，与本次改动无关）。

- 2026-12-04（M3 T3.4）：`info_capture` / `info_update` 的工具描述改为「`cloud_policy` 默认 `local_only`（原 `cloud_allowed`），`private` 条目不能被放宽成 `cloud_allowed`（`validation_error(field=cloud_policy, reason=private_requires_local_only)`）」；CLI `--cloud-policy` 帮助文字与 `mcp/inputs.rs` 字段说明保持既有 `local_only (default)`。CLI/MCP 只透传，不新增参数、不改行为；`tests/cli.rs` 的默认断言改为 `local_only`，`mcp_stdio.rs` 仍显式使用 `cloud_allowed`/`local_only` 覆盖两条路径。涉及 `crates/inflow-cli/src/{mcp_server.rs,cli/args.rs}`、`tests/cli.rs`；验证：`cargo test -p inflow-cli` **67 passed / 0 failed / 0 ignored**、clippy `-D warnings` 与 fmt 干净。

- 2026-12-04：T5.1 新增叶子命令 `inflow memory clear-behavior [--confirm <TOKEN>]`（18 顶级 / 37 → 38 叶子）：不带 `--confirm` 仅申请一次性 `memory_clear_behavior_history` token 并打印 token/过期时间/确认提示，带 token 才调用 core 清除行为历史并打印 `events/derived_demands/kept_entries`；错误/过期/已用 token 原样透传 `memory_confirmation_required`（退出码 5），不新增 MCP 工具。涉及 `crates/inflow-cli/src/cli/{args,dispatch,memory}.rs`、`crates/inflow-cli/tests/cli.rs`；验证：`cargo test -p inflow-cli` **67 passed / 0 failed**（lib 29 + cli 25 + mcp_stdio 13）、`cargo clippy -p inflow-memory -p inflow-core -p inflow-cli --all-targets -- -D warnings` 干净、`cargo fmt --all --check` 通过。

- 2026-12-04：语义层接入 MCP 与 CLI（设计文档 T1.2）：新增只读工具 `info_entity_search`（`INFO_TOOL_NAMES` 12 → 13，工具总数 16 → 17）与 `inflow entities search`（18 顶级 / 37 叶子），两者都只调用 `IwCore::semantic_entity_search`；MCP 侧校验 kind/limit 并裁剪输出（`score` 3 位小数，不返回 provider/model/dimensions/degraded），CLI 侧人类可读为 `score  kind  key  title (item_count)`、空结果 `No entities.`。涉及 `crates/inflow-cli/src/{mcp/{policy,inputs,tools,mod,tests},mcp_server,cli/{args,dispatch,mod,entities}}.rs`、`crates/inflow-cli/tests/{cli,mcp_stdio}.rs`；验证：`cargo test -p inflow-cli` **66 passed / 0 failed**（lib 29 + cli 24 + mcp_stdio 13）、`cargo clippy -p inflow-cli --all-targets -- -D warnings` 干净、`cargo fmt -p inflow-cli -- --check` 通过。

- 2026-12-03：MCP 流水线设置/任务详情适配第 4 道 `semantic_index` 工序（settings 读/写与 job details stages 断言），无新增 CLI/MCP 工具。涉及 `crates/inflow-cli/src/mcp/tests.rs`、`crates/inflow-cli/tests/mcp_stdio.rs`；验证：`cargo test -p inflow-cli` 通过、workspace **1710 passed / 0 failed**。

- 2026-12-03：`rag configure` 新增 `--embedding-device auto|cpu`，把设备写入 `embedding.device` 并复用核心校验/重建；测试覆盖 cpu 生效与非法值用法错误。涉及 `crates/inflow-cli/src/cli/{args,index_rag}.rs`、`tests/cli.rs`；验证：`scripts\check.cmd` **1695 passed / 0 failed**。
- 2026-12-02：`rag configure --embedding-provider` 新增 `builtin_onnx` 取值，转发核心的目录维度校验；内置模型下载/删除仍只在桌面设置页。涉及 `crates/inflow-cli/src/cli/args.rs`；验证：`cargo check --workspace --all-targets` 通过（CLI 测试见全量门禁）。

- 2026-12-01：架构优化 Phase 0+1：`inflow-cli` 只依赖 `inflow-core`（删除 `inflow-domain`/`inflow-jobs`/`inflow-memory`/`inflow-parsing`/`inflow-rag` 与未用 `tempfile`）；`cli.rs` 2590 行拆为 `cli/**`，`mcp.rs` 3143 行拆为 `mcp/**`；修正 `info_search`/`info_capture`/`info_update` 描述中过期的 `type` 与 `local_only` 默认值。涉及 `crates/inflow-cli/Cargo.toml`、`crates/inflow-cli/src/**`；验证：`cargo test -p inflow-cli` **64 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）、前端 **149 passed** + typecheck、桌面 Rust **16 passed**。
- 2026-12-01：云端默认改为允许（新条目/CLI/MCP 默认 `cloud_allowed`，可显式 `local_only`；旧条目由 core 迁移）；CLI/MCP 行为不变，仅默认值变化。涉及 `crates/inflow-core/src/{core,cloud_migration}.rs`；验证：workspace **1647 passed**、`inflow-cli` 测试通过。
- 2026-12-01：MCP `info_capture`/`info_update` 与 CLI `add*` 新增 `cloud_policy` 入口；`info_get` 返回真实 `cloud_policy`；模型非 JSON 输出在流水线改为可重试（CLI 只消费结果）。涉及 `crates/inflow-core/src/{dto,core,agent}.rs`、`crates/inflow-cli/src/{cli,mcp,mcp_server}.rs`、`crates/inflow-storage/src/repositories.rs`、`desktop/src/bridge/generated/{CaptureTextInput,LibraryItem}.ts`；验证：`cargo test -p inflow-cli` **64 passed**、`scripts\check.cmd` 通过、全 workspace **1627 passed / 0 failed / 0 ignored**，前端 115 + typecheck、桌面 Rust 14。
- 2026-12-01：在隔离目录复用现有 provider 完成真实模型叙事验证（项目/旅行/同一 item 多叙事/增长/拆分，MCP 读取通过）；记录 item `cloud_policy` 无公开入口与模型偶发 `invalid_json`。涉及本文件；验证：MCP + `inflow process`，证据 `target/mcp-round18/V11-model/`。
- 2026-11-30：MCP 工具从 10 扩到 16（12 info + 4 memory）：新增 `info_job_details`、`info_pipeline_settings_get/update`、`info_narratives_list`、`info_narratives_for_item`、`info_relations_for_item`（新增 core facade `relations_for_item`）；设置写入走 write scope，非法值零写入。涉及 `crates/inflow-core/src/pipeline.rs`、`crates/inflow-cli/src/{mcp,mcp_server}.rs`、`crates/inflow-cli/tests/mcp_stdio.rs`；验证：`cargo test -p inflow-core pipeline` 11 passed、`cargo test -p inflow-cli` 62 passed、`scripts\check.cmd` 通过、全 workspace 101 suites **1611 passed / 0 failed / 0 ignored**；第 18 轮 V09/V10 重验通过，V11 仍受限（叙事形成无模型）。
- 2026-11-30：第 18 轮真实 MCP 验证 V01–V12 完成（8 通过 / 4 受限）；新增 DSH 配置型 bundle `.dsh/bundles/inflow-mcp/` 并安装到 desktop profile（`mcp__inflow__*`），确认 job 详情/流水线设置/叙事关联仍无 MCP 工具。涉及 `.dsh/bundles/inflow-mcp/**`；验证：`target/mcp-round18/harness/run_cases.py` V01–V06 通过、V07/V08 通过、V09–V12 受限。
- 2026-11-29：M7 交付 clap 16 顶级/31 叶子与 rmcp 10 工具、权限/预算、真实 stdio；M8 T1 删除 Python `cli.py`/`mcp_server.py` 后，本文件成为 CLI/MCP 当前状态文档。涉及 `crates/inflow-cli/**`、`docs/modules/{cli,mcp}.md`（归档）；验证：`cargo test -p inflow-cli` 57 passed，全仓 1491 passed（M7 基线；M8 T1 复跑见 round17）。
