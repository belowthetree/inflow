# 模块：IPC 与常驻核心（ipc-runtime）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`../desktop-contract.md`](../desktop-contract.md)、[`rust-storage.md`](rust-storage.md)。**

> 代码位置：`src/infoworld/ipc/`、`src/infoworld/runtime/`
> 相关设计：[IPC 契约](../ipc-contract.md) §1 进程与生命周期、§2 命名与连接发现、§3 帧格式、§4 JSON-RPC、§5 方法白名单、§7 安全与可靠性验收；[总体设计](../information-butler-design.md) §4 总体架构、§4.1 架构约束

## 职责与边界

- 提供 Windows 命名管道上的 JSON-RPC 2.0 单请求/单响应传输：`ipc/pipe.py`（Win32 层）、`ipc/protocol.py`（帧与分派）、`ipc/server.py`（服务端）、`ipc/client.py`（客户端）。
- 提供常驻核心生命周期：单实例锁、运行目录 ACL、`ApplicationAPI`、IPC 监听、连接文件发布、后台调度的启动与有序停止（`runtime/core.py`）。
- 提供连接发现与路径契约（`runtime/connection.py`、`runtime/paths.py`）、数据目录解析（`runtime/data_dir.py`）、单实例锁（`runtime/single_instance.py`）、目录 ACL（`runtime/acl.py`）、事件驱动 Worker（`runtime/worker.py`）。
- 为 CLI/MCP 提供 `RemoteApplicationAPI`（`ipc/application.py`），让它们在核心运行时复用同一写入者而不是另开数据库。
- 不负责业务规则、SQL、解析、检索与 Agent 编排：所有业务调用都转给 `ApplicationAPI`，本模块不写库。
- 不负责桌面 Rust sidecar 的进程归属与强制终止：Python 侧只提供协议式停止（`core.shutdown`），sidecar 管理见 `implementation-review-round3.md` §5。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/ipc/__init__.py` | 立即导出错误与协议符号，`CoreClient`/`exchange_*`/`IPCServer` 通过 `__getattr__` 惰性解析，避免 runtime↔ipc 导入环（`tests/test_imports.py` 在全新解释器防回归） |
| `src/infoworld/ipc/errors.py` | 稳定错误类型：`CoreIPCError` 及 `FrameError`、`PipeUnavailableError`、`PipeClosedError`、`PipeTimeoutError`、`CoreConnectionFileError`、`CoreAlreadyRunningError`、`CoreClientError`、`InvalidResponseError`，各带 `default_code` |
| `src/infoworld/ipc/protocol.py` | 常量与错误码、`encode_frame`/`decode_frame_body`、`parse_request`、`error_response`、`CoreDispatcher` 与 57 条 `_APP_METHODS` 白名单 |
| `src/infoworld/ipc/pipe.py` | ctypes/overlapped 命名管道：`create_named_pipe`、`accept_named_pipe`、`NamedPipeConnection`（长度帧读写、超时、停止事件） |
| `src/infoworld/ipc/server.py` | `IPCServer`：接受线程 + 每连接线程、并发槽位、读写超时、`core.shutdown` 响应后停接受 |
| `src/infoworld/ipc/client.py` | `CoreClient`：读 `runtime/core.json`、校验响应信封与 ID、`ping`/`status`/`shutdown`、`exchange_raw_bytes` |
| `src/infoworld/ipc/application.py` | `RemoteApplicationAPI`：`ApplicationAPI` 形状的远程门面，`managed_by_core = True`，`invoke()` 返回同一信封 |
| `src/infoworld/runtime/core.py` | `CoreService`：启动/停止顺序、管道名校验、`status_payload`、shutdown 回调 |
| `src/infoworld/runtime/single_instance.py` | `SingleInstanceLock`：`runtime/core.lock` 上的 OS 字节范围锁 |
| `src/infoworld/runtime/connection.py` | `CoreConnectionInfo` 校验、连接文件原子写入、按 token+PID 归属删除 |
| `src/infoworld/runtime/paths.py` | `canonical_data_dir`、`data_dir_fingerprint`、`default_pipe_name`、`runtime_directory`、`lock_path` |
| `src/infoworld/runtime/data_dir.py` | 数据目录优先级、`bootstrap.json` 定位文件读取与原子更新 |
| `src/infoworld/runtime/acl.py` | 运行目录私有 DACL 的应用与回读校验；`restrict_file_to_current_user` 文件级助手 |
| `src/infoworld/runtime/worker.py` | `WorkerScheduler`：`Event` 驱动、批量 drain、`status()` |

## 当前实现

### 核心启动顺序（`CoreService.start`）

1. `SingleInstanceLock(self._data_dir).acquire()`；失败抛 `CoreAlreadyRunningError`，第二个实例不得继续。
2. `secure_runtime_directory(self._data_dir)`：在任何令牌落盘前把 `runtime/` 收紧为当前用户 + SYSTEM，失败即终止启动。
3. 在锁内 `remove_connection_file(self._data_dir)`，把遗留文件视为陈旧（`implementation-review-round2.md` §2）。
4. 构造 `ApplicationAPI(self._data_dir)` 与 `WorkerScheduler(api, interval_seconds=0.5, batch_size=10)`（后者此刻不启动），再用 `new_connection_info(self._pipe_name)` 生成令牌/PID/启动时间并构造 `CoreDispatcher(api, token, status_provider=self.status_payload, notify_jobs_available=scheduler.wake, allow_process_jobs=False)`。
5. 构造 `IPCServer(pipe_name, dispatcher, read_timeout=5.0, write_timeout=5.0, max_connections=16, on_shutdown=self._request_shutdown)` 并 `server.start()`；构造期已校验管道名匹配 `^\\\\\.\\pipe\\infoworld-[0-9a-f]{16}$`，否则抛 `invalid_pipe_name`。
6. 先发布进程内句柄，再 `write_connection_file(...)`（保证读到 `core.json` 的客户端能立刻拿到完整状态），最后 `scheduler.start()` 并置 `_started = True`。
7. 任一步抛出：按 `scheduler.stop()` → `server.stop()` → `api.close()` 回收，删除连接文件，`lock.release()`，再原样抛出。

`serve_forever()` = `start()` + 等 `_shutdown_event` + `finally stop()`；`stop()` 幂等，并发调用者等待 `_stop_finished` 最多 60 秒，顺序为 `server.stop()`（默认 15 秒）→ `scheduler.stop()`（默认 30 秒）→ `api.close()` → `remove_owned_connection_file(token, pid)` → `lock.release()`。

### 单实例与命名管道

- 锁文件为 `runtime/core.lock`：`open("a+b")` 后 Windows 用 `msvcrt.locking(LK_NBLCK, 1)`（其他平台 `fcntl.flock`），最佳努力写入 PID 文本；释放时解锁并关闭但不删除文件，避免与新进程竞争同一路径。
- 管道名 `default_pipe_name` = `\\.\pipe\infoworld-<fingerprint>`；`data_dir_fingerprint` 对 `os.path.normcase(os.path.normpath(str(resolve(data_dir))))` 取 SHA-256 前 16 位小写十六进制。
- `create_named_pipe(..., first_instance=True)`：`FILE_FLAG_FIRST_PIPE_INSTANCE` 让已存在实例（陈旧或被抢占）时创建直接失败；同时带 `PIPE_REJECT_REMOTE_CLIENTS`、byte 模式、64 KiB 缓冲。
- `IPCServer._run`：取得 `BoundedSemaphore(max_connections)` 槽位后才 `accept_named_pipe`（0.2 秒超时，可被停止事件打断）；成功后把当前实例交给 handler 线程并立即新建下一个实例，新建失败则停止接受而不是自旋。服务端关闭连接用 `CloseHandle` 而非 `DisconnectNamedPipe`，避免丢弃客户端尚未读取的响应字节。
- 客户端 `NamedPipeConnection.open`：`CreateFileW(share=0, OPEN_EXISTING, FILE_FLAG_OVERLAPPED)`；对 `PIPE_BUSY`/`FILE_NOT_FOUND`/`SEM_TIMEOUT` 用 `WaitNamedPipeW`（100 毫秒切片）重试到截止时间，`ACCESS_DENIED` 立即报 `pipe_access_denied`。

### 帧与 JSON-RPC

- 帧 = 4 字节无符号大端长度 + UTF-8 JSON，上限 `MAX_FRAME_BYTES = 8 * 1024 * 1024`；零长度、超限、非 UTF-8、非 JSON 对象与 `NaN`/`Infinity` 一律拒绝；`encode_frame` 用 `ensure_ascii=False`、紧凑分隔符、`allow_nan=False`。
- 读写都走 overlapped I/O，带 deadline 与可选 Win32 manual-reset 停止事件；超时用 `CancelIoEx` 取消后转成 `PipeTimeoutError`/`PipeClosedError`（停止事件触发时为 `pipe_stopped`）。
- 错误码：`-32700` parse error、`-32600` invalid request、`-32601` method not found、`-32602` invalid params、`-32603` internal error、`-32000` application error、`-32001` unauthorized；`error.data` 为 `{code, message, details[, operation]}`。
- `parse_request`：`id` 必须是字符串或非布尔整数；`jsonrpc` 必须为 `"2.0"`；`method` 非空且不超过 200 字符；`params` 缺省 `{}`、非对象返回 `-32602`；缺失/空令牌返回 `-32001`。每次连接只处理一请求一响应；`IPCServer` 对无法编码的响应退回 `error_response`，对未预期异常统一返回 `internal_error`，从不输出 traceback、SQL、路径或令牌。

### 方法白名单与鉴权

- 核心方法 `ping`、`core.status`、`core.shutdown` 在 `_dispatch` 中手写分支（`_CORE_METHODS` 只有定义、未被引用）；其余 **57 条**应用方法来自 `_APP_METHODS` 的 `allowed`/`required` 集合。既有 42 条方法的 allowed/required 未放宽，`_CORE_METHODS` 也未变化；新增的 15 条是持久记忆方法。
- 记忆方法（必填项加粗）：`memory_get_overview`（`read_mode/audience/as_of`）、`memory_get_composition`（`dimension/from_time/to_time/include_deleted/audience`）、`memory_get_completeness`（`expectation/include_items/limit/audience`）、`memory_list_demands`（`windows/limit/audience`）、`memory_find`（`kind/status/origin/intent/query/subject/pinned/derived/limit/cursor/audience`）、`memory_read`（**`ref`**/`offset/limit/audience`）、`memory_upsert`（**`kind/title/content`**/`intent/subject/entry_id/expected_revision/actor`）、`memory_feedback`（**`entry_id/action/expected_revision`**）、`memory_forget`（**`entry_id/expected_revision/confirmation_token`**）、`memory_rebuild`（`mode/include_forgotten/suppression_id/confirmation_token`）、`memory_status`（无）、`get_memory_settings`（无）、`update_memory_settings`（**`settings`**）、`memory_request_confirmation`（**`operation`**/`target_id/expected_revision`）、`memory_list_audit`（`limit/operation`）。
- 11 个采集入口的 allowed 集新增可选 `action_id`：`capture_text`、`capture_file`、`capture_url`、`update_item`、`get`、`search`、`search_details`、`search_hybrid`、`ask`、`agent_ask`、`agent_start`；未新增必填项，旧客户端不传仍然兼容。
- 记忆方法的传输层只做白名单与必填校验，参数语义/上限由 `MemoryService` 校验；`memory_*` 错误码原样进入 `error.data.code`，不映射成 `invalid_params`。
- 未知参数 → `-32602`（`details.field="params"`）；缺必填参数 → `-32602`（`details.field` 为排序后第一个缺失字段）；未知方法 → `-32601`。
- `process_jobs` 虽在白名单内，但当 `allow_process_jobs=False`（`CoreService` 默认）时按 `-32601` 处理，普通核心不向桌面开放内部调度入口。
- 鉴权：`CoreDispatcher` 要求令牌至少 32 字符，每个请求用 `hmac.compare_digest` 比较；失败统一返回 `unauthorized`，不透露正确令牌或连接文件内容。
- `capture_file` 与 `retry_job` 成功后调用 `notify_jobs_available`（即 `scheduler.wake`），唤醒失败不会让已提交的请求失败。

### 连接发现

- 文件为 `<data_dir>/runtime/core.json`，字段固定为 `protocol_version`、`pipe_name`、`token`、`pid`、`started_at`；令牌来自 `secrets.token_urlsafe(48)`，时间戳为带时区的 UTC 微秒 ISO 字符串。
- 写入：`secure_runtime_directory` → 临时文件 `.core.<pid>.<12 位随机 hex>.tmp` → JSON + 换行 + `fsync` → 尽力 `chmod 0600` → `os.replace`；异常时删除临时文件并抛 `connection_file_write_failed`。
- 读取：文件缺失 → `core_not_running`；不可读/JSON 损坏 → `invalid_connection_file`；`CoreConnectionInfo.from_dict` 校验协议版本必须为 1、管道名形态、令牌长度 ≥32、`pid > 0`、`started_at` 非空。
- 删除：`remove_connection_file` 无条件删除，只在持有实例锁的启动/失败回滚阶段调用；`remove_owned_connection_file(token, pid)` 仅在 PID 相同且令牌 `hmac.compare_digest` 相同才删除，避免误删新实例文件。
- 客户端：`CoreClient.__init__` 校验 `protocol_version == PROTOCOL_VERSION`；`_parse_response` 再校验 `jsonrpc`、ID 回显、`result`/`error` 恰有其一、错误码为整数，失败抛 `InvalidResponseError`；`from_data_dir` 的 `token`/`pipe_name` 注入参数仅供测试，生产入口只传 `data_dir`。

### sidecar 停止

- 协议式停止由 `core.shutdown` 完成：`CoreDispatcher` 只接受严格布尔 `true` 的 `{"confirm": true}`，返回 `{"stopping": true}` 并置 `shutdown_requested`；`IPCServer._handle_connection` 先完整写出响应帧，再在 `finally` 中置停止、唤醒停止事件并调用 `on_shutdown`（`CoreService._request_shutdown` 置 `_shutdown_event`），随后 `serve_forever` 走有序 `stop()`。
- 客户端侧为 `CoreClient.shutdown()`，固定发送 `{"confirm": True}`；`core stop` 子命令在缺少 `--yes` 时不会读取连接文件（见 [cli 模块](cli.md)）。
- 自有 sidecar 的归属判断（连接文件 PID 是否为子进程或其派生进程）、5 秒等待与超时强制终止位于 Rust `CoreManager::shutdown_owned_core`，不在本模块；Python 侧只保证「先响应、后停止」和契约顺序（`implementation-review-round3.md` §5）。

### 数据目录解析

- `resolve_data_dir` 的优先级：显式参数 → `INFOWORLD_DATA_DIR` → `bootstrap.json` 定位文件 → 默认根（`INFOWORLD_HOME` 或 `~/.infoworld`）；返回 `DataDirResolution(data_dir, default_data_dir, configured_data_dir, source)`，`source ∈ {explicit, environment, settings, default}`，`can_update` 只对 `settings`/`default` 为真，避免显式或环境指定的目录被设置页覆盖。
- 定位文件为默认根下的 `bootstrap.json`（`{"version": 1, "data_dir": "..."}`），缺失、版本不符或损坏一律视为不存在，不阻塞打开默认库；相对路径按默认根解析。
- `update_bootstrap_data_dir` 先校验目标目录存在且可写（`mkstemp` 探针，立即删除），再用临时文件 + `fsync` + `os.replace` 只改定位文件；不移动、复制或删除旧数据。

### ACL 强化

- 目录 SDDL 为 `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;<当前用户 SID>)`：受保护 DACL（停止继承父目录），仅 SYSTEM 与当前用户完全控制，`OICI` 让新建子项继承。
- 应用后重新读取 DACL 校验：必须 `protected`、允许项恰为这两个 SID、且无拒绝项；任一不满足抛 `CoreIPCError(code="runtime_acl_error")`，核心不发布令牌。
- 调用点为 `CoreService.start`（发布令牌之前）与 `write_connection_file`（幂等，防止其他入口绕过），见 `implementation-review-round3.md` §3；`restrict_file_to_current_user` 另外提供文件级 `D:P(A;;FA;;;SY)(A;;FA;;;<sid>)` 并校验无继承项/拒绝项，由 `storage/secrets.py` 用于密钥文件，核心运行时不调用。
- 非 Windows 平台目录强化是空操作（`_read_directory_acl` 返回空 `DirectoryAcl`），文件助手退化为 `chmod 0600`；命名管道本身不可用，核心实际只在 Windows 运行。

### Worker 调度

- `WorkerScheduler(api, interval_seconds=0.5, batch_size=10, stop_timeout=30.0)` 在 daemon 线程 `infoworld-worker-scheduler` 中循环：`_wake.wait(interval)` → 清除事件 → `_drain()`。
- `_drain()` 反复调用 `api.process_jobs(max_jobs=batch_size)`；整批做满就立即再跑一轮，不满则回到等待，避免固定轮询延迟。
- 单轮异常不杀线程：记录 `passes`、`last_error="internal_error"`、`last_run_at` 后返回，等下一次唤醒或超时重试。
- `status()` 返回 `running`、`interval_seconds`、`batch_size`、`passes`、`jobs_processed`、`last_run_at`、`last_error`，`core.status` 直接内联；请求线程从不执行同步解析，文件收入只入库并入队后由唤醒或定时唤醒推进（`implementation-review-round2.md` §2）。

### 状态载荷与远程适配

- `CoreService.status_payload()`：`protocol_version`、`pid`、`started_at`、`uptime_seconds`（3 位小数）、`pipe_name`、`scheduler.status()`、`jobs`、`index`；`jobs` 覆盖 6 个状态并带 `truncated=False`，`job_counts()` 抛异常时补 `available=False`；`jobs` 计数来自 `api.job_counts()`（`JobRepository.count_by_status` 的 `GROUP BY status` 精确计数，第二轮「每种状态最多读 500 条」已移除，见 `implementation-review-round3.md` §5），`index` 来自 `api.index_status()`，不可用时为 `{"available": False}`。
- `RemoteApplicationAPI` 把每个公开方法映射成一个 IPC 方法名，`invoke(operation, ...)` 与 `ApplicationAPI.invoke` 返回同一 `{"ok": ...}` 信封；本轮同步新增 15 个记忆方法（与 `ApplicationAPI` 同名、逐字段透传），`CoreClientError`/`CoreIPCError` 都转成 `InfoWorldError` 并保留 `code`/`details`/`operation`。
- 保留 `process_jobs` 以维持接口形状，但普通核心会以 `method_not_found` 拒绝，CLI 依 `managed_by_core` 提前短路；`close()` 是空操作（每次请求都是新管道连接），可安全配合 `with`。
- `invoke` 对 `_` 前缀或不可调用属性、以及 `AttributeError`/`TypeError`/`ValueError` 一律映射为 `method_not_found`，其他异常映射为 `internal_error`。

### 稳定错误码（`ipc/errors.py` 与各模块显式 code）

- 锁：`core_already_running`、`instance_lock_error`；ACL：`runtime_acl_error`；连接文件：`core_not_running`、`invalid_connection_file`、`unsupported_protocol_version`、`connection_file_write_failed`、`connection_file_remove_failed`。
- 管道：`invalid_pipe_name`、`pipe_create_failed`、`pipe_event_failed`、`named_pipe_unsupported`、`pipe_unavailable`、`pipe_access_denied`、`pipe_closed`、`pipe_timeout`、`pipe_stopped`、`pipe_io_error`。
- 帧：`empty_frame`、`frame_too_large`、`invalid_encoding`、`invalid_json`、`invalid_payload`；客户端：`invalid_response`、`application_error`（错误响应缺少 `data.code` 时的回退）；分派：`unauthorized`、`method_not_found`、`invalid_params`、`confirmation_required`、`internal_error`。
- 记忆：`memory_not_found`、`memory_snapshot_not_found`、`memory_invalid_query`、`memory_invalid_ref`、`memory_cursor_expired`、`memory_scope_changed`、`memory_revision_conflict`、`memory_source_changed`、`memory_confirmation_required`、`memory_disabled`、`memory_suppressed`、`memory_action_conflict`、`memory_suppression_key_missing`、`memory_cloud_denied`；由记忆门面定义，IPC 原样放进 `error.data.code`，不降级为 `invalid_params`。
- 所有异常都是 `CoreIPCError` 子类，消息与 `details` 不承载令牌、连接文件内容、traceback、SQL 或绝对路径；`runtime/__init__.py` 同样用 `__getattr__` 惰性导出 `CoreService`/`WorkerScheduler`。

### 超时与并发默认值

`IPCServer`：`read_timeout`/`write_timeout` 5.0 秒、`max_connections` 16（同时是管道实例上限，硬上限 255）、`accept_timeout` 0.2 秒、`stop()` 15.0 秒；`CoreService`：`worker_interval` 0.5 秒、`worker_batch_size` 10、并发停止等待 60.0 秒；`WorkerScheduler.stop_timeout` 30.0 秒；`NamedPipeConnection` 读写/打开默认 5.0 秒；`CoreClient` 默认 5.0 秒（CLI 复用核心 30.0 秒，`core status`/`core stop` 3.0 秒）。

## 不变量与安全约束

- 单实例、单写入者：同一规范化数据目录只能有一个核心持有 `runtime/core.lock`；第二个 `start()` 抛 `CoreAlreadyRunningError`，绝不并行运行两个 Worker（[IPC 契约](../ipc-contract.md) §1、§7）。
- 连接文件发布即代表已可服务：监听先起、句柄先发布，再写 `core.json`；客户端不得在文件存在时回退为第二数据库写入者。
- 令牌：每次启动重新生成；每请求恒定时间比较；不写日志、错误详情或命令行；`CoreConnectionInfo.token` 为 `repr=False`（`implementation-review-round2.md` §4.2）。
- 令牌落盘前提：运行目录 ACL 必须已强化为当前用户 + SYSTEM；无法强化则拒绝发布令牌并终止启动（[IPC 契约](../ipc-contract.md) §2）。
- 原子发布与归属删除：临时文件 + `fsync` + `os.replace`，运行目录不残留 `.core.*.tmp`；退出时只删除 PID 与令牌都与自身相符的连接文件。
- 停止顺序固定：停接受新请求 → 停调度并接受当前阶段完成 → 关闭 `ApplicationAPI` → 删除自有连接文件 → 释放实例锁。
- `core.shutdown` 的响应先完整写出再触发停止，避免关闭自己的响应通道（`implementation-review-round2.md` §2）。
- 传输边界：帧 ≤8 MiB 且零长度/非对象/非 UTF-8/NaN 全拒绝，错误响应不含 traceback、令牌、SQL 或绝对路径；管道只接受本机客户端（`PIPE_REJECT_REMOTE_CLIENTS`），并用 `first_instance` 防止被抢占的管道静默接管客户端。

## 已知限制

- Worker 停止等待有上限：`WorkerScheduler.stop_timeout=30.0`，超时后 `stop()` 返回 `False`，`CoreService.stop` 不检查该返回值就继续关闭 `ApplicationAPI`（`implementation-review-round2.md` §2 保留限制；代码现状）。
- 运行目录 ACL 仅覆盖 Windows，非 Windows 下强化为 no-op，且命名管道不可用（`pipe.py` 抛 `named_pipe_unsupported`）；核心实际是 Windows-only。
- 连接文件是唯一发现机制：`core status`/`core stop` 固定 3 秒客户端超时且不重试，核心启动中或繁忙时只会得到 `pipe_unavailable`/`pipe_timeout`（代码现状）。
- 强制退出/崩溃时没有 Job Object 兜底清理子进程，只覆盖正常退出；Rust 阻塞 I/O 的线程取消也未实现（`implementation-review-round3.md` §8，桌面客户端侧）。
- 未验证：桌面 GUI 关闭窗口后自有核心按契约顺序退出的真实路径（`implementation-review-round3.md` §6、§8 明确需人工验收）。
- 未验证：生产 sidecar 打包（PyInstaller/固定 exe）、签名与 Tauri `externalBin` 的发布形态（`implementation-review-round3.md` §8）。
- 与设计差异：`update_item` 的传输白名单额外允许 `actor` 参数（`ipc/protocol.py::_APP_METHODS`），[IPC 契约](../ipc-contract.md) §5 未列出该参数。
- 与设计差异：`core.status` 实际还返回 `pipe_name` 与 `index`（契约 §5 只概括为协议版本、PID、运行时间、调度状态和队列计数），属补充字段而非冲突。
- `memory_request_confirmation` 的传输白名单不含 `audience`，因此远程只能拿到 local 受众的一次性令牌；需要 cloud 受众只能走受信进程内路径。
- `memory_feedback`/`memory_forget` 的传输白名单不接受 `actor`，避免外部冒充 `agent`/`rule`；actor 固定为门面的 `user`（`memory_rebuild` 为 `system`）。
- 桌面允许列表本轮没有加入任何记忆方法：`memory_*` 只经 IPC/CLI/MCP/Agent 使用，Rust 桥接与桌面 UI 无对应视图。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_ipc_protocol.py` | 帧往返与 8 MiB 上限、非对象/非 UTF-8/空帧拒绝、请求校验（id/jsonrpc/params/token）、`ping` 与错误令牌（响应不含令牌）、未知方法与畸形帧不泄漏、应用方法参数校验与领域错误码、未预期异常→`internal_error`、`core.shutdown` 需 `confirm is True` 且响应后停止、`process_jobs` 可被隐藏、`list_details`/`search_details` 白名单 |
| `tests/test_ipc_pipe.py` | 真实命名管道往返（ping/capture/search/list/status）、后台 Worker 不需 `process_jobs` 即解析文件、错误令牌/未知方法/缺参/隐藏方法、五类畸形帧、连接文件字段与无临时文件残留、第二实例被拒且首个仍健康、静默连接被读超时关闭、`core.shutdown` 后删文件并停止接受、重启保留文档且不重复任务、陈旧连接文件在锁下被替换、`kill` 后重启恢复、8 并发客户端、Rust 风格同步 I/O 客户端互通、RAG/模型提供商/Agent 流式与历史往返 |
| `tests/test_runtime_core.py` | 指纹与默认管道名稳定、连接文件 8 组坏字段参数化校验、`CoreConnectionInfo` 往返且 `repr` 不含令牌、`start`/`stop` 幂等 |
| `tests/test_runtime_acl.py` | 私有 DACL 创建与强制幂等、目录内新文件继承私有 ACL、共享数据目录下连接文件仍私有、真实 `CoreService.start()` 后 `runtime/` 自动私有（非 Windows 跳过） |
| `tests/test_runtime_cli.py` | `core status` 不隐式启动核心、`core serve/status/stop` 全链路、`stop` 缺 `--yes` 被拒、停止后连接文件消失 |
| `tests/test_runtime_remote_application.py` | CLI 复用核心（禁止本地 `ApplicationAPI`）、聚合详情 DTO、解析设置往返、后台解析与 `core.status` 计数、`process` 报告托管、远程领域错误码 |
| `tests/test_memory_api.py` | 15 个记忆方法进入传输白名单且必填项与固定契约一致；11 个采集入口允许 `action_id`；`RemoteApplicationAPI` 覆盖全部记忆方法并透传；真实 dispatch 的记忆往返；记忆错误码不降级为 `invalid_params`（细节见 [持久记忆](memory.md)） |
| `tests/test_imports.py` | 全新解释器逐个导入 `runtime.connection`、`runtime.acl`、`runtime.core`、`ipc.client`、`ipc.server`、`cli`、`mcp_server`，防止 runtime↔ipc 导入环回归 |

## 变更记录

- 2026-11-27：`_APP_METHODS` 由 42 条增至 57 条（新增 15 个持久记忆方法及必填项），11 个采集入口允许可选 `action_id`，`RemoteApplicationAPI` 同步 15 个记忆方法；未放宽既有方法权限、`_CORE_METHODS` 不变；涉及 `src/infoworld/ipc/protocol.py`、`src/infoworld/ipc/application.py`、`tests/test_memory_api.py`；验证：`pytest -q tests/test_memory_api.py` → 14 passed，`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

