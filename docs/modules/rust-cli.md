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
| `src/cli.rs` | clap 命令树、dispatch、人读/`--json` 输出、add pending 提示 |
| `src/contracts.rs` | 稳定 JSON 信封（`ok/data`、`ok/error`）与退出码映射 |
| `src/mcp.rs` | `McpPolicy`、scope/权限矩阵、输出预算、工具名集合（传输无关） |
| `src/mcp_server.rs` | 官方 `rmcp` stdio server、10 个工具注册与结构化拒绝 |
| `tests/cli.rs`、`tests/mcp_stdio.rs` | 真实二进制顺序/并行调用、stdio 握手与权限测试 |

## 当前实现

### CLI

- 16 个顶层命令 / 31 个叶子：`add`、`add-text`、`add-url`、`search`、`ask`、`show`、`list`、`jobs`、`retry`、`cancel`、`process`、`index {status,rebuild,vectors,pending}`、`rag {status,settings,configure}`、`agent {ask,audit}`、`memory {status,overview,composition,completeness,demands,find,read,settings,update-settings,audit}`、`models {status,list,download,import,use}`、`mcp serve`。
- 全局选项：`--data-dir <DIR>`、`--json`。
- 成功 `--json`：stdout `{"ok":true,"data":...}`；失败：stderr `{"ok":false,"error":{"code","message","details","operation?"}}`。
- 退出码：`0` 成功、`1` 执行失败、`2` 用法错误、`3` 未找到、`4` 输入/校验、`5` 权限/策略拒绝（映射见 `contracts::exit_code_for`）。
- `add`/`add-text`/`add-url` 在任务仍 pending 时提示“运行 `infoworld process` 或启动桌面处理”；`process` 显式跑一次前台 Worker pass；不自动启动常驻 worker。
- `add-url` 只保存 URL 元数据，不联网抓取。

### MCP

- 10 个工具：`info_search`、`info_ask`、`info_job_status`、`info_get`、`info_update`、`info_capture`、`memory_status`、`memory_overview`、`memory_find`、`memory_read`。
- 默认只读；`info_ask` 需 `--allow-ask`，写工具需 `--allow-write`，LLM 生成需 `--allow-llm`，记忆只读工具需 `--allow-memory-read`；`--no-read` 关闭读工具。`memory:write` scope 可授予但当前版本没有写工具。
- 输出/正文/搜索预算：`max_output_chars` 默认 16,000（下限 256），正文 8,000，搜索 limit 20；`memory_find` limit 100、`memory_read` limit 8,000/offset 1,000,000。
- 越权调用返回结构化 `{ok:false,error}`（`scope_not_allowed`、`memory_scope_not_allowed` 等），不执行工具；`list_tools` 只列出已授权工具。
- stdio 用 `rmcp` 行分隔 JSON 帧；业务日志走 stderr，`main.rs` 在锁定 stdio 前先接管 MCP 分支。
- 第 18 轮已在 DSH desktop（`@deepseek-ai/dsh-mcp-client`，stdio）中作为真实外部客户端接入并验证 `initialize`/`tools/list`/`tools/call` 与重连；配置型 bundle 位于 `.dsh/bundles/infoworld-mcp/`（隔离数据目录 + `--allow-write`），结果见 [`../mcp-verification-round18.md`](../mcp-verification-round18.md) §7。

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
- 真实外部 MCP 客户端未进入仓库自动化门禁；第 18 轮已用 DSH desktop 手工验证真实客户端（`docs/mcp-verification-round18.md` §7 V08），stdio 测试仍用协议帧模拟。
- 第 18 轮验证确认仍缺任务详情（`get_job_details` 等价）、流水线设置、关联/叙事只读工具；V09–V11 因此标受限，不能用直接读库替代。
- 真实 LLM/嵌入远端调用依赖用户配置，自动化只用本地 mock/脚本 provider。

## 测试

| 范围 | 位置 | 覆盖 |
| --- | --- | --- |
| CLI 契约 | `src/contracts.rs` | JSON 信封形状、退出码分类、pending 提示 |
| CLI 端到端 | `tests/cli.rs` | 真实二进制收入/列表/搜索/详情/任务/设置/错误码/`--json` |
| MCP 策略 | `src/mcp.rs` | 权限矩阵、scope 解析、预算、工具集合 |
| MCP stdio | `tests/mcp_stdio.rs` | 握手、`tools/list`、`tools/call`、越权拒绝、stdout 纯协议 |

M7 主代理实测：`cargo test -p iw-cli` **57 passed / 0 failed**；全仓 **1491 passed / 0 failed / 0 ignored**；CLI 18 组顺序/并行真实进程调用通过。

## 变更记录

- 2026-11-30：第 18 轮真实 MCP 验证 V01–V12 完成（8 通过 / 4 受限）；新增 DSH 配置型 bundle `.dsh/bundles/infoworld-mcp/` 并安装到 desktop profile（`mcp__infoworld__*`），确认 job 详情/流水线设置/叙事关联仍无 MCP 工具。涉及 `.dsh/bundles/infoworld-mcp/**`、`docs/mcp-verification-round18.md`；验证：`target/mcp-round18/harness/run_cases.py` V01–V06 通过、V07/V08 通过、V09–V12 受限。
- 2026-11-29：M7 交付 clap 16 顶级/31 叶子与 rmcp 10 工具、权限/预算、真实 stdio；M8 T1 删除 Python `cli.py`/`mcp_server.py` 后，本文件成为 CLI/MCP 当前状态文档。涉及 `crates/iw-cli/**`、`docs/modules/{cli,mcp}.md`（归档）；验证：`cargo test -p iw-cli` 57 passed，全仓 1491 passed（M7 基线；M8 T1 复跑见 round17）。
