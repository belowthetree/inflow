# 模块：桌面桥接（desktop-tauri）

> 代码位置：`desktop/src-tauri/src/`
> 相关设计：[IPC 契约](../ipc-contract.md) §6、[多提供商设置](../ui-multi-provider-design.md) §5、[流式回答](../agent-streaming-design.md) §4、[历史会话](../agent-history-design.md) §5

## 职责与边界

- 只做桥接：Tauri 命令 → `CoreManager` → Windows 命名管道 JSON-RPC → Python 常驻核心，并把核心蛇形负载映射为驼峰 DTO。
- 负责连接发现与校验、帧编解码、请求/读写超时、RPC 错误映射、sidecar 解析与受控启动、退出时的优雅停止。
- 明确不负责：不实现任何业务规则（检索、排序、解析、分类、Agent 编排、模型调用、密钥存储、数据目录迁移都在核心），不打开 SQLite、不导入 Python 代码、不拼接 Shell 字符串。
- 不读写用户文件：`capture_file` 只做“绝对路径 + 存在 + 普通文件”校验后把路径交给核心；`pick_files` 只返回用户在系统对话框里显式选择的路径。
- 秘密只在私有参数与内存中出现：带 `api_key` 的输入类型不实现 `Debug`/`Serialize`，`CoreConnection` 不实现 `Debug`，令牌与密钥不写日志、错误消息或命令行。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `desktop/src-tauri/src/main.rs` | 二进制入口，release 下隐藏控制台窗口，调用库 `run()` |
| `desktop/src-tauri/src/lib.rs` | 构建 Tauri 应用、注册 26 个命令、`setup` 注入 `CoreManager`、`RunEvent::Exit` 调 `shutdown_owned_core` |
| `desktop/src-tauri/src/bridge.rs` | Tauri 命令层：异步命令 + `spawn_blocking`、`pick_files`（Win32 多选对话框）、`open_main_window` |
| `desktop/src-tauri/src/core/mod.rs` | 核心客户端模块声明与 `CoreManager` 重导出 |
| `desktop/src-tauri/src/core/api.rs` | 桌面白名单高层调用：收入、聚合列表/搜索、详情、任务、Agent、模型、存储、解析 |
| `desktop/src-tauri/src/core/client.rs` | 命名管道帧编解码、请求 ID/令牌、超时工作线程、`ping`/`shutdown`、RPC 错误映射 |
| `desktop/src-tauri/src/core/connection.rs` | 数据目录解析（环境变量/`bootstrap.json`）与 `runtime/core.json` 校验 |
| `desktop/src-tauri/src/core/dto.rs` | 核心蛇形 → 桌面驼峰 DTO 映射与核心入参构造 |
| `desktop/src-tauri/src/core/error.rs` | `CoreError { code, message, details? }` 与六个稳定错误码构造器 |
| `desktop/src-tauri/src/core/manager.rs` | 连接复用、sidecar 解析/启动/等待/停止，`sidecar_candidates` |
| `desktop/src-tauri/tauri.conf.json` | 两个窗口的尺寸与透明置顶、CSP、打包目标（配置，不在 `src/` 下） |
| `desktop/src-tauri/capabilities/main.json`、`floating.json` | 主窗口与悬浮球的最小权限（配置，不在 `src/` 下） |
| `desktop/src-tauri/Cargo.toml` | Rust 版本与依赖（`tauri`、`serde`、`serde_json`、`windows-sys`），release 精简配置 |

## 当前实现

### 命令清单与参数形状

- `lib.rs` 注册的命令与 `DesktopBridge` 方法同名：`capture_text`、`capture_file`、`search_items`、`get_item`、`list_jobs`、`job_counts`、`cancel_job`、`retry_job`、`agent_ask`、`agent_start`、`agent_events`、`agent_cancel`、`list_agent_sessions`、`get_agent_session`、`get_model_settings`、`save_model_providers`、`update_model_provider_key`、`list_models`、`test_model`、`get_storage_settings`、`update_storage_settings`、`get_parsing_settings`、`update_parsing_settings`、`parsing_status`、`pick_files`、`open_main_window`。
- 除 `open_main_window` 外均为 `async` 命令，用 `tauri::async_runtime::spawn_blocking` 执行阻塞管道请求，避免占用 UI 线程；`open_main_window` 同步执行 `unminimize` / `show` / `set_focus`。
- 入参：`CaptureTextInput { text, title?, securityLevel? }`（camelCase 反序列化，无 tags）；`capture_file(path)`；`search_items(query, limit?)`；`agent_*`、`*_model_*`、`storage`、`parsing` 使用 `dto.rs` 中的结构。
- 本地校验：`get_agent_session` 拒绝空白 `session_id`；`api.rs` 拒绝空问题、空 run id、空会话 id 与非绝对/不存在/非文件的收入路径，均不连接核心。

### 连接发现与数据目录

- `default_data_dir()`：`INFOWORLD_DATA_DIR` → `INFOWORLD_HOME`（缺省 `~/.infoworld`）下 `bootstrap.json`（必须 `version=1` 且 `data_dir` 非空）→ 该根目录本身；`~` 展开、相对路径按根目录/当前目录规范化，损坏或版本不符的 bootstrap 被忽略。
- 桌面端自身没有 `--data-dir` 参数，因此界面显示 `source=explicit` 只出现在核心由外部以 `--data-dir` 启动的场景。
- `ensure_connection()` 在启动互斥锁内执行：连接文件存在则读取并 `ping`，成功即复用，绝不启动第二个核心；文件有效但管道不可达时视为陈旧文件，尝试启动受控 sidecar。
- `core.json` 校验：`protocol_version=1`、管道名 `\\.\pipe\infoworld-<16 位小写十六进制>`、令牌 32–256 字节且仅含 `[A-Za-z0-9-_=]`、`pid>0`；任何失败返回 `core_unavailable`，错误消息不复述文件内容。

### 传输与协议

- 每请求单独连接：发送一帧后读一帧并关闭；帧为 4 字节大端长度 + UTF-8 JSON。
- 拒绝：零长度或 >8 MiB 的响应帧、非对象 JSON、缺 `result`、`id` 不匹配、`jsonrpc != "2.0"`、请求自身超过 8 MiB。
- 超时：连接 3s、单次读写 30s；`agent_ask` 300s、`list_models` 60s、`test_model` 90s；`agent_start`/`agent_events`/`agent_cancel` 用默认超时。
- 管道繁忙（Windows 错误 121/231）在连接期限内每 20ms 重试，其他错误立即 `core_unavailable`。
- `ping` 要求 `pong=true` 且 `protocol_version=1`；`shutdown` 发送 `core.shutdown {"confirm": true}` 并要求返回 `stopping=true`。
- RPC 错误映射：`-32001`→`unauthorized`，`-32601`/`-32700`/`-32600`→`ipc_error`；域码 `validation_error|invalid_query|invalid_url|invalid_params|security_violation|secret_not_supported`→`invalid_input`，`item_not_found|job_not_found|agent_session_not_found|agent_run_not_found`→`not_found`，`service_closed`→`core_unavailable`，其余→`core_error`。

### 侧车进程管理与生命周期

- `resolve_executable()`：优先 `INFOWORLD_CORE_EXECUTABLE`（文件必须存在），否则遍历 `sidecar_candidates`（resource `bin/infoworld-core.exe`、resource 根、exe 目录及其 `core/` 子目录）。
- 启动参数固定为 `<exe> core serve --data-dir <DIR>`，以参数数组传递；stdin/stdout/stderr 为 null，Windows 追加 `CREATE_NO_WINDOW`；若已有 `owned_child`，新子进程立即被 kill 并回收。
- 启动后每 100ms 轮询 `core.json` + `ping`，最长 12s；子进程提前退出返回 `core_unavailable` 并清理，超时同样清理后才报错。
- 退出（`RunEvent::Exit`）只处理本进程启动的 `owned_child`：先确认 `core.json` 的 pid 等于该子进程或是其派生子进程（venv 控制台启动器的情况），再发送 `core.shutdown`，最多等 5s，仍未退出才 `kill` + `wait`。
- 已退出的子进程句柄会在下次启动前清理；连接文件不属于自有子进程时不发送停止请求，外部核心永不终止。

### DTO 映射与错误映射

- 条目：`primary_type→primaryType`（未知归 `other`）、`security_level→securityLevel`（未知归 `secret`，失败关闭）、`current_revision→revision`，`created_at/updated_at` 原样；`content` 取修订号最大的 `documents[].canonical_text`，无文档时为空串但保留条目。
- 来源与资产：第一个 `sources[]` 决定 `kind`，`uri→location`；`label` 文件取 `assets[0].original_name` 再退回文件名、URL 取主机名、文本为“手动输入”；`assets[0].storage_mode→saveMode`，缺省 `inline`。
- 分类与格式：`tags` 过滤空串后映射，`category` 与 `format` 取可选文本（`format` 缺失或为 `null` 时为 `None`，序列化为 camelCase `format`）；任务映射 `item_id/item_title/max_attempts/error_code/error_message`，`progress` 夹到 0–100，`max_attempts` 至少 1。
- Agent：`citations` 映射为 `{index,itemId,documentId,chunkId,title,sourceLocator,snippet}`；事件 `text/phase/name/ok` 可选，未知 `type` 原样透传；`AgentRunPage`/`AgentAskResult` 缺必需字段报 `ipc_error`。
- 会话：`AgentSessionList`/`AgentSessionDetail` 与消息字段原样映射，消息 `citations` 复用 `map_agent_citation`。
- 模型与存储：`ModelSettings{activeProvider,available,providers[]}` 嵌套映射，读取 DTO 不含密钥；`StorageSettings` 六个字段原样映射，`update_storage_settings` 只改核心 `bootstrap.json`，本进程的 `data_dir` 不变。
- 聚合与兜底：空查询走 `list_details`（limit 夹 1–200，默认 50），非空走 `search_details`（limit 夹 1–100）；`SearchItemsResult.total` 取本页条目数。`capture_text`/`capture_file` 成功后尝试 `get` 取完整详情，该次读取失败时用本次提交的文本/路径构造条目，避免把已成功的收入报成失败。
- 错误出口：数据命令返回 `CoreError`，Tauri 序列化为 `{code,message,details?}`，由 TS `mapInvokeError` 再映射为 `DesktopBridgeError`；`open_main_window` 返回 `Result<(), String>`，属非结构化错误，前端按 `core_unavailable` 处理。

## 不变量与安全约束

- 只做桥接：核心是唯一业务与持久化入口；Rust 不读 SQLite、不导入 Python、不执行 Shell 字符串。
- 令牌：只存在于内存与请求体，不写日志、错误、命令行；`CoreConnection` 无 `Debug`；连接文件解析失败的消息不含文件内容。
- 密钥：`ModelProviderKeyInput`/`ModelListInput`/`ModelProbeInput` 无 `Debug`/`Serialize`，只进入私有 IPC 参数；所有响应 DTO 与错误消息都不含密钥。
- 收入路径：只接受绝对路径且必须存在、必须是普通文件，目录、相对路径、通配符与远程路径一律 `invalid_input`；桥接层不读取文件内容。
- sidecar：只终止 `owned_child`，且 `core.json` 的 pid 必须等于该子进程或其后代；通过连接文件发现的既有核心不会被终止。
- 退出顺序：先协议 `core.shutdown`，再 5s 有界等待，最后才 `kill`；启动失败或超时也只清理自有子进程。
- 错误如实映射：连接/协议失败不包装成成功；未知域码归 `core_error`，不猜测具体原因。

## 已知限制

- 生产 sidecar 未打包：`tauri.conf.json` 的 `bundle` 没有 `externalBin`，`sidecar_candidates` 只是解析接口，实际运行需 `INFOWORLD_CORE_EXECUTABLE` 或已有核心（`desktop/README.md`「未验证部分」）。
- 强制退出/崩溃场景的 Job Object 兜底清理、阻塞 I/O 超时后的线程取消未验证（`desktop/README.md`）。
- 窗口交互与 GUI 退出路径未人工验收；自动化关闭未稳定触发 `RunEvent::Exit`（`desktop/README.md`）。
- `sidecar_round_trip_and_graceful_shutdown` 默认 `#[ignore]`，需指向已安装核心的 `INFOWORLD_CORE_EXECUTABLE`（`core/manager.rs`）。
- `core/api.rs` 模块头注释仍称桌面白名单只用 `capture_text/list_details/search_details/get`，实际已覆盖 Agent、模型、存储、解析与任务（注释过期，不影响行为，未验证是否会被后续整理修正）。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `desktop/src-tauri/src/core/dto.rs` | 最新文档正文与文本来源、分类与格式字段映射（含 `format` 缺省/`null`/`pdf` 与 camelCase 序列化）、受管文件来源、未知安全级别失败关闭、无文档空正文、解析设置/任务与计数/Agent 回答与引用/`answer=null`/多提供商嵌套映射无秘密/空提供商离线态/补丁与密钥入参/模型列表与探测/存储/流式事件与游标/取消/会话列表与详情，以及缺字段与畸形字段报错 |
| `desktop/src-tauri/src/core/api.rs` | 聚合条目保持核心顺序、缺 `items` 报 `ipc_error`、`capture_file` 必须是绝对存在的文件、Agent 与存储参数使用核心蛇形（`session_id`/`settings.data_dir`）、`agent_start` 只转发提供的可选字段并拒绝空问题、事件/取消参数、会话列表默认页与分页、空会话 id 拒绝 |
| `desktop/src-tauri/src/core/connection.rs` | `INFOWORLD_DATA_DIR` 优先且展开 `~`、`INFOWORLD_HOME` 改默认根、默认 `~/.infoworld`、空白变量安全回退、相对路径与 `..` 规范化、`bootstrap.json` 相对目录按根解析、损坏或版本不符的 bootstrap 被忽略 |
| `desktop/src-tauri/src/core/manager.rs` | `sidecar_round_trip_and_graceful_shutdown`（`#[ignore]`）：真实收入/搜索/详情、确定性 Agent、模型与存储设置、解析设置写入与恢复、HTML 文件受管收入与后台解析，并断言优雅停止后 `runtime/core.json` 已被核心删除 |
| `desktop/src-tauri/src/bridge.rs` | `parse_selection`：单选返回整路径、多选把文件名拼到目录、空选择返回空 |

Rust 单测与源码同文件（`#[cfg(test)]` 模块），无独立测试文件。使用仓库外工具链 `E:\Project\InfoWorld-toolchain` 执行 `cargo test`：58 项通过、0 失败、1 项 ignored（`sidecar_round_trip_and_graceful_shutdown`，需 `INFOWORLD_CORE_EXECUTABLE`），doc-tests 0 项；`cargo fmt --check` 本轮未执行。

## 变更记录

- 2026-11-28：`LibraryItem` DTO 增加 `format: Option<String>` 并映射核心 `format`；修正模块头注释与 README 数据映射表的过期说明；涉及 `desktop/src-tauri/src/core/dto.rs`；验证：`cargo test --offline`（外部 target）→ 58 passed / 1 ignored。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。
