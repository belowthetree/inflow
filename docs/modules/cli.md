# 模块：命令行入口（cli）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-cli.md`](rust-cli.md)。**

> 代码位置：`src/infoworld/cli.py`（控制台脚本 `infoworld`，见 `pyproject.toml` 的 `[project.scripts]`）
> 相关设计：[IPC 契约](../ipc-contract.md) §1 进程与生命周期、§5 方法白名单；[总体设计](../information-butler-design.md) §4 总体架构、§4.1 架构约束

## 职责与边界

- 负责参数解析、输出格式化、稳定退出码与错误信封：`build_parser()` 为每个子命令注册 `set_defaults(handler=...)`，`main()` 调用 handler 并返回退出码。
- 负责选择应用服务实现：`_open_application()` 在连接文件存在时返回 `RemoteApplicationAPI`（命名管道），只有连接文件不存在时才创建进程内 `ApplicationAPI`。
- 不负责业务规则、SQL、解析、检索与 Agent 编排：handler 只把参数转成对 `ApplicationAPI` 同名方法的调用；CLI 从不直接打开 SQLite 或对象库。
- 不负责启动常驻核心（`core status` 只查询）；`core serve` 是唯一启动核心的子命令，且只构造 `CoreService`，不创建第二个 `ApplicationAPI`。
- 不暴露全部应用方法：无 `update_item`、无流式 Agent（`agent_start`/`agent_events`/`agent_cancel`）、无存储/解析设置与提供商密钥子命令（`get_model_settings`/`save_model_providers`/`update_model_provider_key`/`list_models`/`test_model` 仅经 IPC、MCP 或桌面端使用）。
- 不承担桌面 sidecar 的进程管理；`core serve` 只是被桌面当作核心可执行文件调用时的前台入口形状（见 [IPC 契约](../ipc-contract.md) §1）。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/cli.py` | 模块唯一源文件：`build_parser`、17 个顶层子命令、各 `_handle_*`、输出与错误映射、`main` |
| `src/infoworld/api/application.py` | 被复用的服务边界：`ApplicationAPI`、`default_data_dir()`、`error_response()`、`invoke()` |
| `src/infoworld/ipc/application.py` | `RemoteApplicationAPI`：核心运行时 CLI 使用的 `ApplicationAPI` 形状门面，`managed_by_core = True` |
| `src/infoworld/ipc/client.py` | `CoreClient`：`core status` / `core stop` 以及复用核心时的实际传输客户端 |
| `src/infoworld/runtime/core.py` | `core serve` 构造 `CoreService` 并调用 `serve_forever()` |
| `src/infoworld/mcp_server.py` | `mcp serve` 导入 `McpPolicy` 与 `run_stdio(api, policy)` |

## 当前实现

### 子命令与输出契约

顶层命令共 17 个：`add`、`add-text`、`add-url`、`search`、`ask`、`show`、`list`、`jobs`、`retry`、`cancel`、`process`、`index`（`status|rebuild|vectors|pending`）、`rag`（`status|settings|configure`）、`agent`（`ask|audit`）、`memory`（`status|overview|composition|completeness|demands|find|read|settings|update-settings|audit`）、`mcp`（`serve`）、`core`（`serve|status|stop`）。

- `--data-dir DIR` 与 `--json` 同时挂在根解析器与每个叶子命令上；叶子层用 `argparse.SUPPRESS` 作默认值，因此 `add-text --data-dir X --json ...` 与根级写法等价。
- `--data-dir` 缺省值为 `str(default_data_dir())`（即 `resolve_data_dir().data_dir`，优先级与定位文件见 [ipc-runtime 模块](ipc-runtime.md) 的数据目录解析）。
- `--json` 成功输出 `{"ok": true, "data": ...}` 到 stdout（`json.dump(..., ensure_ascii=False, indent=2)` + 换行）；失败输出 `{"ok": false, "error": {"code", "message", "details"[, "operation"]}}` 到 stderr。
- 人类可读模式一律写 stdout，错误写 stderr；`_emit_error` 复用 `ApplicationAPI.error_response`，未预期异常只输出 `internal_error`。
- `_ArgumentParser.error` 抛 `CLIUsageError`；`main` 在真正解析前用 `"--json" in raw_argv` 判断是否输出 JSON 用法错误，返回 `EXIT_USAGE`。

退出码由 `_exit_code_for` 先按异常类型、再按 `InfoWorldError.code` 判定：

| 退出码 | 含义 | 触发条件 |
| --- | --- | --- |
| `0` | 成功 | handler 返回 `EXIT_OK` |
| `1` | 未预期/存储/文件系统/传输失败 | `StorageError`、`OSError`（`filesystem_error`）、`CoreIPCError`（如 `core_not_running`、`pipe_unavailable`）、兜底 `internal_error` |
| `2` | 用法错误 | `CLIUsageError`（含缺少 `--stdio`、缺 `--yes` 的 `confirmation_required`） |
| `3` | 条目、任务或记忆目标不存在 | `ItemNotFoundError`/`JobNotFoundError`，或 `code` 为 `item_not_found`/`job_not_found`/`memory_not_found`/`memory_snapshot_not_found` |
| `4` | 输入校验 | `ValidationError`/`JobStateError`，或 `code` 为 `validation_error`/`invalid_query`/`invalid_url`/`invalid_params`/`job_state_error`/`memory_invalid_query`/`memory_invalid_ref`/`memory_cursor_expired`/`memory_scope_changed`/`memory_revision_conflict`/`memory_source_changed`/`memory_action_conflict` |
| `5` | 策略拒绝 | `SecurityViolationError`/`UnsupportedOperationError`，或 `code` 为 `security_violation`/`secret_not_supported`/`memory_confirmation_required`/`memory_disabled`/`memory_suppressed`/`memory_suppression_key_missing`/`memory_cloud_denied` |

### 子命令到应用服务的映射

| 子命令 | 调用 | 关键参数/默认值 |
| --- | --- | --- |
| `add` | `capture_file` | `path` 位置参数；`--mode managed\|reference`（默认 `managed`）；`--title/--type/--security-level/--source-app` |
| `add-text` | `capture_text` | 位置参数 `text`，值为 `-` 时读 `sys.stdin` |
| `add-url` | `capture_url` | `url`；`--title/--security-level/--source-app` |
| `search` | `search_hybrid` | `--limit 20`、`--mode hybrid\|fts\|vector`（默认 `hybrid`）、`--type/--category/--tag`（可重复）/`--updated-after/--updated-before/--security-level` |
| `ask` | `ask` | `--limit 8`、`--mode auto\|extractive\|llm`（默认 `auto`）、与 `search` 相同的过滤器 |
| `show` | `get` | `item_id`；`--include-deleted` |
| `list` | `list` | `--limit 50`、`--offset 0`、`--type/--security-level/--include-deleted` |
| `jobs` | `list_jobs` | `--status/--item-id`、`--limit 100`、`--offset 0` |
| `retry` / `cancel` | `retry_job` / `cancel_job` | `job_id` |
| `process` | `process_jobs` | `--max-jobs`（可省略）；`managed_by_core` 时短路为 `{"jobs": [], "count": 0, "managed_by_core": true}` |
| `index status` / `rebuild` / `vectors` / `pending` | `index_status` / `rebuild_index` / `rebuild_vector_index` / `index_pending_vectors` | `pending` 有 `--limit 100` |
| `rag status` / `settings` / `configure` | `rag_status` / `get_rag_settings` / `update_rag_settings` | `configure` 把 `--embedding-*` 与 `--llm-*` 组装成 `{"embedding": {...}, "llm": {...}}` 补丁；一个都没有时抛 `ValidationError(..., field="settings")` |
| `agent ask` / `audit` | `agent_ask` / `agent_audit` | `ask`：`--limit 8`、`--mode auto\|llm\|deterministic`、`--session-id`；`audit`：`--session-id`、`--limit 50` |
| `memory status` / `overview` / `composition` / `completeness` / `demands` | `memory_status` / `memory_get_overview` / `memory_get_composition` / `memory_get_completeness` / `memory_list_demands` | `overview`：`--live`（缺省 snapshot）；`composition`：`--dimension primary_type`；`completeness`：`--limit 200` 且固定 `include_items=False`；`demands`：`--limit 50`；全部固定 `audience="local"` |
| `memory find` / `read` | `memory_find` / `memory_read` | `find <query>`（必填）`--kind/--status/--limit 20`；`read <ref>`（必填）`--offset 0/--limit 2000` |
| `memory settings` / `update-settings` / `audit` | `get_memory_settings` / `update_memory_settings` / `memory_list_audit` | `update-settings` 只接受 `--enable-collection`/`--disable-collection`、`--store-query-text`/`--no-store-query-text`、`--half-life-days`，空补丁抛 `validation_error`；`audit --limit 50` |
| `mcp serve` | `McpPolicy` + `run_stdio(api, policy)` | `--stdio` 必填；`--allow-write/--allow-ask/--allow-llm/--no-read`、`--allow-memory-read/--allow-memory-write`、`--max-output-chars 16000` |
| `core serve` / `status` / `stop` | `CoreService.serve_forever()` / `CoreClient.status()` / `CoreClient.shutdown()` | `stop` 需要 `--yes` |

补充行为：

- `search --json` 在结果上补 `payload["results"] = payload.get("hits", [])`，保留历史脚本键；人类可读输出按 `fts_rank`/`vector_rank` 标注通道，`degraded` 时打印 `degraded_reason`。
- `ask` 人类可读输出依次打印答案、引用（含可选 locator）、`mode/status/grounded`，以及 `degraded` 与 `excluded_cloud_items`。
- `show` 人类可读输出取 `max(documents, key=revision)` 的最新规范文本；`add`/`add-text`/`add-url` 在返回 `job_id` 时额外打印 `parse job`。
- `mcp serve` 的写/问/LLM 权限还可由环境变量 `INFOWORLD_MCP_ALLOW_WRITE`、`INFOWORLD_MCP_ALLOW_ASK`、`INFOWORLD_MCP_ALLOW_LLM` 打开，取值为 `_TRUTHY = {"1", "true", "yes", "on"}`（大小写不敏感）；读权限默认开启，`--no-read` 关闭。记忆 scope 另由 `--allow-memory-read`/`--allow-memory-write` 或 `INFOWORLD_MCP_ALLOW_MEMORY_READ`/`INFOWORLD_MCP_ALLOW_MEMORY_WRITE` 打开，**默认不授予**，`--no-read` 也不影响记忆 scope。
- `memory overview` 缺省 `read_mode="snapshot"`：没有 ready 快照时打印 bootstrap 状态与 `use --live` 提示，**不暗中切 live**；只有 `--live` 才在一致读快照上实时计算。所有 `memory` 子命令固定 `audience="local"`，没有 audience 参数。
- `memory find` 零命中不是错误（打印 `No memory entries.` 并返回 0）；`memory read` 的 ref 必须来自 `memory_find`/服务返回，非法 ref 以 `memory_invalid_ref` → 退出码 4 失败。
- `rag configure` 的成功输出复用 `_print_rag_status(payload)`（更新后的完整 RAG 状态），不是补丁回显。
- `rag configure` 的字段映射：`embedding` 侧为 `provider/model/dimensions/base_url/api_key_env`，`llm` 侧为 `provider/model/base_url/api_key_env/temperature/max_tokens`；未提供的 flag 不进入补丁（`None` 被跳过）。

### 实现约定

- 每个 handler 签名为 `(api, args) -> int`，只返回退出码；参数解析错误统一由 `main` 捕获并转成 `usage_error`。
- 过滤器由 `_filter_kwargs(args)` 统一生成（`item_type`、`category`、`tags`、`updated_after`、`updated_before`、`security_level`），`search` 与 `ask` 共用。
- `jobs` 的 `--status`/`--item-id` 与分页参数直接透传，不做本地范围校验；非法值由服务层抛 `ValidationError`，映射为退出码 `4`（有 `list --limit 0` 测试）。
- `add-text` 读取 stdin 时使用 `sys.stdin.read()`，不额外裁剪或规范化文本。
- `--type`、`--security-level` 等字符串参数不做本地枚举校验，交由服务层判定（如 `--type not-a-type` 返回 `validation_error`、退出码 `4`，已有测试）。
- 所有 handler 都在 `_open_application` 的 `with` 块内执行（`core` 命令除外），异常冒泡到 `main` 统一映射。
- `main(argv=None)` 既供 `__main__`（`raise SystemExit(main())`）使用，也供测试直接传参并断言退出码与 stdout/stderr；JSON 输出统一 `ensure_ascii=False`。

### 人类可读输出形状

- `list`：表头 `ID / TYPE / UPDATED / TITLE`，末尾 `"{count} item(s); limit=... offset=..."`；空结果为 `No items.`。
- `jobs`：每行 `id status type progress=N% attempts=a/b item=<item_title 或 item_id>`，有错误时追加 `error: <code>: <message>`；空结果为 `No jobs.`。
- `process`：托管时打印 `Resident core manages ready jobs automatically.`；否则每行 `id status item=... progress=...`；空结果为 `No ready jobs.`。
- `index status`：`Generation/Chunker/Status/Documents/Chunks` 五行；`index rebuild` 打印 `Built generation N (D documents, C chunks)`；`index vectors` 打印 `Built embedding generation N (...)`；`index pending` 打印 `Embedded N chunk(s).` 与可选的 `Still pending: ...`。
- `rag status`：按 `Embedding`、`Vector index`、`Chat`、`Chunk index` 四组输出；`rag settings` 直接以 2 空格缩进 JSON 打印持久化设置。
- `agent ask`：答案（空时 `(no answer)`）、引用、`mode/status/steps`，随后逐条 `- <name> ok=<bool>` 与可选 `error=<code>`；`agent audit` 每行 `created_at tool outcome risk=... session=...`。
- `memory status`：`Schema/Collection/Observing/Outbox/Snapshots/Counts/Coverage` 七行；`memory overview`：`Mode/State/As of/Snapshot/Totals/Complete/Demands/Counts/Coverage`，无快照时三处显示 `- (no ready snapshot; use --live)`；`memory composition`：`Dimension` + 每桶 `key: items/assets/logical_bytes/managed_logical_bytes` + `Totals` + `Coverage`（空桶为 `No buckets.`）；`memory completeness`：`Units/Complete/Items/Coverage`；`memory demands`：`Windows` + 每行 `entry_id status pinned emerging 7d/30d/90d title` + 计数（空为 `No demands.`）。
- `memory find`：每行 `entry_id  ref  status  kind  title`，结尾 `N memory entry(ies); limit=... cursor=...`（空为 `No memory entries.`）；`memory read`：`Entry/Ref/Revision(current|old revision)/Title/Content(length/offset/shown/next_offset)/Audience/Coverage` 后接正文片段；`memory settings` 直接缩进打印设置 JSON；`memory update-settings` 打印 revision 与 collection/store_query_text/half_life_days；`memory audit` 每行 `created_at operation actor=... outcome=... target=...`。
- `core status`：`Protocol/PID/Uptime/Scheduler/Jobs/Index`；`jobs.available` 或 `index.available` 为 `False` 时打印对应 `unavailable`。

### 核心复用选择（`_open_application`）

1. `read_connection_file(data_dir)`：若抛 `CoreConnectionFileError` 且 `code == "core_not_running"`，返回进程内 `ApplicationAPI(data_dir)`；其他读取/校验错误原样抛出。
2. 连接文件存在时构造 `CoreClient(connection, timeout=30.0)` 并 `ping(timeout=3.0)`；核心不可达则 `CoreIPCError` 冒泡到 `main`，以 `EXIT_ERROR` 失败，绝不回退为本地数据库写入者。
3. 成功后返回 `RemoteApplicationAPI(client, data_dir)`，用 `with` 打开（其 `close()` 是空操作，每次请求都是短连接）。
4. `core` 子命令不经过 `_open_application`：`main` 直接 `handler(None, args)`，避免为查询状态而打开第二个 `ApplicationAPI`。

### 核心命令的客户端超时

`core status` 与 `core stop` 都使用 `CoreClient.from_data_dir(args.data_dir, timeout=3.0)`；`core stop` 未带 `--yes` 时先输出 `confirmation_required` 并返回 `EXIT_USAGE`，不会读取连接文件。其余命令通过 `_open_application` 的客户端默认超时（30.0 秒）发送请求；`ping` 单独用 3.0 秒探测可达性。

### 与 IPC 契约的关系

- 复用核心时，`RemoteApplicationAPI` 的每个方法对应一个 IPC 白名单方法名；`core status`/`core stop` 由 `CoreClient.status()`/`shutdown()` 直接发送 `core.status`/`core.shutdown`（参数 `{"confirm": True}`）。
- 领域错误由 `RemoteApplicationAPI._request` 还原成 `InfoWorldError`，保留 `code`/`details`/`operation`，所以远程与本地模式的退出码一致。
- 参数在 IPC 层还会二次校验（未知/缺失参数 → `invalid_params`），CLI 把它映射为退出码 `4`；方法细节见 [IPC 契约](../ipc-contract.md) §4、§5。
- `process` 的托管判断来自 `RemoteApplicationAPI.managed_by_core = True`（类属性），不依赖一次 `process_jobs` 往返。
- `core.status` 的载荷被 `_handle_core_status` 直接消费：`scheduler.running/interval_seconds/passes`、`jobs.*`、`index.active_generation/chunk_count/status`；字段细节见 [ipc-runtime 模块](ipc-runtime.md) 的状态载荷小节。

### 错误与异常处理顺序

`main` 的异常分支依次为：`CoreIPCError` → 包成 `InfoWorldError(code=exc.code, details=exc.details)`；`InfoWorldError` → 直接输出；`OSError` → `filesystem_error`；其余 `Exception` → `internal_error`。`operation` 字段在 `CoreIPCError` 分支为 `args.command`（`core` 子命令为 `core <子命令>`），在 `InfoWorldError` 分支固定为 `args.command`。

## 不变量与安全约束

- CLI 永不直接访问数据库或对象库：所有读写经 `ApplicationAPI` 或 `RemoteApplicationAPI`（[总体设计](../information-butler-design.md) §4.1 单写入者）。
- 连接文件存在即代表核心在运行：不得回退到进程内 `ApplicationAPI`，不可达必须明确报错（`implementation-review-round2.md` §4.5）。
- 只有 `code == "core_not_running"` 才允许本地模式；其他连接文件异常（版本不符、字段非法、不可读）继续报错。
- `core` 子命令不得构造 `ApplicationAPI`，否则会绕过单实例锁并产生竞争的数据库连接。
- `core stop` 是管理操作，必须显式 `--yes` 且携带连接文件中的令牌（令牌由 `CoreClient` 注入，CLI 不打印）。
- 错误输出不得包含 traceback、SQL、绝对路径或令牌；未预期异常统一压成 `internal_error`。
- `mcp serve` 默认只读（`allow_read=True`、写/问/LLM 均关闭），任何提权都需要显式 flag 或环境变量。

## 已知限制

- 核心运行时 `process` 只报告「由核心自动管理」，不提供强制单次执行；`process_jobs` 也不对普通核心开放（`implementation-review-round2.md` §2、§4.5；[IPC 契约](../ipc-contract.md) §1）。
- CLI 缺少流式 Agent、`update_item`、存储/解析设置与提供商密钥子命令（RAG 的 embedding/LLM 设置由 `rag configure`/`rag settings` 覆盖；当前 17 个顶层命令的解析器实测）。
- `memory` 命令组没有 `upsert`/`feedback`/`forget`/`rebuild` 子命令：记忆写入、反馈、遗忘与重建仍只能经服务方法/API；高危操作所需的一次性令牌也没有 CLI 入口。
- `memory find` 的 query 是必填位置参数，无法只按 kind/status 列出条目；`memory overview` 的 `--live` 是唯一实时入口，snapshot 未就绪时不会自动回退。
- 未验证：常驻核心模式下 `memory` 子命令的端到端往返（`RemoteApplicationAPI` 已实现 15 个方法，但 CLI 测试只覆盖进程内 `ApplicationAPI`；依据 IPC 白名单测试判定期望成立）。
- `core status`/`core stop` 客户端超时固定 3.0 秒且不重试，核心启动中或繁忙时只能得到 `pipe_unavailable`/`pipe_timeout` 并以退出码 1 失败；未验证核心执行长任务时的实际等待表现。
- `core serve` 前台运行、无日志落盘；`KeyboardInterrupt` 时直接调用 `service.stop()`。它虽然也注册了 `--json`，但该 flag 在阻塞的 `serve_forever()` 上没有输出效果。
- CLI 的 `search` 子命令调用的是 `search_hybrid`，与 IPC 契约中同名的纯 FTS `search` 方法不是同一入口，脚本迁移时需注意。
- `--security-level secret` 等策略拒绝由服务层判定，CLI 不做本地白名单；人类可读与 `--json` 模式的退出码一致，`--json` 只改变输出格式。
- 未验证：桌面 GUI 关闭窗口经自有 sidecar 触发优雅停止的真实路径——`implementation-review-round3.md` §6、§8 明确该场景仍需人工验收。
- 未验证：Windows 服务/计划任务等非交互方式托管 `core serve` 的行为（当前无对应实现与测试）。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_cli_commands.py` | JSON 信封与 `--json` 位置（根级/子命令级）、`add` 的 managed/reference、stdin 文本、URL 收入、人类可读输出、退出码（校验/未找到/空查询/secret/用法）、Unicode 往返、`INFOWORLD_DATA_DIR` 覆盖、非法 limit 与未知类型、缺失文件、数据目录不可用、`mcp serve` 权限 flag、`index status/rebuild`、`cancel` |
| `tests/test_runtime_cli.py` | `core status` 不隐式启动（`core_not_running` 且不创建连接文件）、`core serve/status/stop` 往返、`stop` 缺 `--yes` 返回用法错误、停止后连接文件被删除 |
| `tests/test_runtime_remote_application.py` | 把 `cli.ApplicationAPI` 换成「一构造就失败」的替身后 CLI 仍可工作（证明复用核心）、远程 `capture_text`/`search`/`add`、`process` 返回 `managed_by_core=True`、`show` 缺条目返回 `EXIT_NOT_FOUND`、远程领域错误码 |
| `tests/test_rag_cli.py` | `search` 的 hybrid `results` 与 `channels`、离线 `ask` 的 `extractive` 模式、`rag status/settings/configure`、向量重建与 `pending`、`agent ask` 确定性计划与 `audit`、空查询返回 `EXIT_INPUT` |
| `tests/test_integration_jobs.py` | `add` → `jobs` → `process` → `search` 的完整文件任务链路，`retry` 的输入错误与「任务不存在」退出码 |
| `tests/test_memory_cli.py`（7） | `memory status` 的 JSON 与人类可读输出、`settings`/`update-settings`/`audit`、空补丁被拒、`find`/`read` 往返与零命中、非法参数与稳定错误码、`overview`/`composition`/`completeness`/`demands` |
| `tests/test_imports.py` | 全新解释器中 `import infoworld.cli` 成功（防导入顺序回归） |

## 变更记录

- 2026-11-27：新增 `memory` 命令组 10 个子命令（顶层命令 16→17）与 `mcp serve --allow-memory-read/--allow-memory-write`，补充 `memory_*` 退出码映射（3/4/5）；`overview` 缺省 snapshot、`--live` 才实时，全部固定 `audience="local"`；涉及 `src/infoworld/cli.py`、`tests/test_memory_cli.py`；验证：`pytest -q tests/test_memory_cli.py` → 7 passed，`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

