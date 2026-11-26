# 第三轮编码与审查记录

> 日期：2026-11-26  
> 基线提交：`645f273 feat: add resident core, IPC transport, and real desktop bridge`  
> 范围：IW-7 原生验证准备、运行目录 ACL 强化、核心聚合只读 DTO、sidecar 优雅停止  
> 子代理模型：`opencode-go/deepseek-v4.1-flash`

## 1. 审查结论

本轮补齐了第二轮遗留的三个可独立验证的发布前事项：

1. **运行目录 ACL 强化**：核心启动时把 `runtime/` 显式限制为当前用户 + SYSTEM，无法强化则拒绝发布令牌。
2. **核心聚合只读 DTO**：新增 `list_details` / `search_details`，桌面列表与搜索各自一次 IPC 往返，移除逐条 `get` 的 N+1。
3. **自有 sidecar 优雅停止**：桌面退出时先通过 `core.shutdown` 请求核心按契约顺序退出，超时才终止子进程；开发用 venv 启动器的 PID 差异也能正确识别。

同时准备了隔离的 Rust/Cargo 环境，`cargo check --all-targets`、`cargo test`、`cargo build` 全部通过，并用真实 Python 核心完成了 Rust 客户端端到端往返。

**仍未完成**：Tauri 窗口的人工交互验收（收入/搜索/详情/悬浮球/退出）和生产 sidecar 打包签名。自动化窗口关闭未触发可判定的 `RunEvent::Exit` 生命周期，因此不能宣称桌面退出路径已验收。

## 2. Rust/Cargo 环境

环境原本只有 Visual Studio 2022 Community（MSVC 14.44.35207）和 Windows SDK 10.0.26100.0，没有 Rust。为避免污染用户全局环境，工具链安装在仓库外的独立目录：

```powershell
$toolchain = 'E:\Project\InfoWorld-toolchain'
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:CARGO_HOME = "$toolchain\cargo"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"

rustc --version   # rustc 1.100.0 (0ef1bc386 2026-11-09)
cargo --version   # cargo 1.100.0 (3acc79c0c 2026-11-05)
```

安装方式为官方 `rustup-init.exe`，`--profile minimal --default-toolchain stable-x86_64-pc-windows-msvc`，未修改系统 PATH 或用户环境变量。

生成的 `desktop/src-tauri/Cargo.lock` 已纳入版本控制，固定 432 个依赖的解析结果。

## 3. 运行目录 ACL 强化

新增 `src/infoworld/runtime/acl.py`：

- 通过 ctypes 调用 `OpenProcessToken` / `GetTokenInformation` 取得当前用户 SID，构造 SDDL：
  `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;<current-user>)`
  - `D:P`：受保护 DACL，不再继承父目录；
  - `OICI`：目录与新建子项继承；
  - 仅 SYSTEM 和当前用户获得完全控制。
- 使用 `ConvertStringSecurityDescriptorToSecurityDescriptorW` + `SetFileSecurityW` 应用，随后重新读取 DACL 校验“受保护 + 仅两个 SID + 无拒绝项”。
- 失败抛出稳定 `runtime_acl_error`，核心在发布 `runtime/core.json` 之前终止启动。
- `write_connection_file` 与 `CoreService.start` 都调用强化逻辑，防止其他入口绕过。

测试 `tests/test_runtime_acl.py`（4 项）：

- 目录被创建且 ACL 受保护、仅当前用户与 SYSTEM；
- 重复强化幂等；
- 目录内新建文件（含连接文件）继承私有 ACL，不含 Users / Authenticated Users；
- 真实 `CoreService.start()` 后运行目录自动私有。

集成过程中发现一个既有的导入顺序缺陷：`infoworld.ipc.__init__`  eager 导入 `client`，而 `client` 又导入 `infoworld.runtime.connection`；当调用方先导入 `runtime.connection` 或 `runtime.acl` 时会形成包初始化循环。已把 `ipc.__init__` 改为 eager 导出 errors/protocol、惰性解析 `CoreClient`/`IPCServer`，并新增 `tests/test_imports.py` 在全新解释器中逐个导入入口模块，防止回归。

## 4. 核心聚合只读 DTO

方法：

| 方法 | 参数 | 结果 |
| --- | --- | --- |
| `list_details` | 同 `list` | `items` 为详情负载，保持列表顺序 |
| `search_details` | 同 `search` | `items` 为详情负载，保持搜索排名并去重 |

实现要点：

- `InfoService.list_details` / `search_details` 在单个读事务内完成条目查询与关联记录组装。
- `ItemRepository.list_by_ids` 以及 Source/Asset/Document/Revision 的 `list_for_items` 使用 `IN (...)` 批量读取，一个页面固定 5 次查询，与条目数量无关。
- IPC 白名单新增两个方法；`RemoteApplicationAPI` 同步补齐，CLI/MCP 也可复用。
- Rust `api::search_items` 空查询调用 `list_details`、非空查询调用 `search_details`，一次往返完成一页；`get_item` 仍用于详情刷新，`capture_text` 仍补一次 `get` 获取完整详情。

验证：

- Python：新增服务、API、协议、远程 API 用例，覆盖顺序、分页、过滤、文档/来源/资产装配与 secret 拒绝。
- Rust：`core::api` 2 项测试覆盖聚合 DTO 顺序与缺失 `items` 错误。

## 5. sidecar 优雅停止

`CoreManager::shutdown_owned_core` 改为：

1. 取出本进程启动的 `Child`；
2. 读取并校验 `runtime/core.json`，仅当 PID 等于子进程，或子进程的派生进程（venv 控制台启动器会再启动真正的 Python 进程）时才发送 `core.shutdown {"confirm": true}`；
3. 最多等待 5 秒让核心按契约顺序停止（停监听、停 Worker、关数据库、删连接文件、释放锁）；
4. 仍未退出才 `kill`，作为兜底。

实现细节：

- `CoreConnection` 新增 `pid` 字段并做范围校验，用于归属判断。
- `client::shutdown` 使用 2 秒连接 / 5 秒读写超时，避免退出时长时间阻塞。
- 进程归属通过 `CreateToolhelp32Snapshot` 构建 PID→父 PID 表，最多回溯 32 层；新增 `windows-sys` 直接依赖（仅 Windows）。
- 只关闭自己启动的核心：连接文件 PID 既不是子进程也不是其后代时，只终止子进程，不向外部核心发送关闭请求。

原生端到端测试 `core::manager::tests::sidecar_round_trip_and_graceful_shutdown`（`#[ignore]`，需显式运行）：

```powershell
$env:INFOWORLD_CORE_EXECUTABLE = "E:\Project\InfoWorld\.venv\Scripts\infoworld.exe"
cargo test -- --ignored sidecar_round_trip
```

实际结果：`1 passed`。测试通过真实命名管道完成文本收入、搜索、详情读取，并在 `shutdown_owned_core` 后确认 `runtime/core.json` 已被核心删除（说明是协议式停止而非强制终止）。

### 状态计数

`core.status` 的 `jobs` 计数改为 `GROUP BY status` 的单次精确查询（`JobRepository.count_by_status`），移除第二轮记录中“每种状态最多读取 500 条”的限制；未知状态按 0 处理，`truncated` 字段保留且恒为 `false`。

## 6. 原生编译与启动验证

在 `desktop/src-tauri/`：

```powershell
cargo check --all-targets   # 通过，无警告
cargo test                  # 6 passed（不含 ignored 原生用例）
cargo build                 # 生成 target/debug/infoworld-desktop.exe
```

Tauri 应用启动验证：启动 Vite 开发服务器后运行 debug 可执行文件，指定临时数据目录和 `INFOWORLD_CORE_EXECUTABLE`：

- 主窗口和悬浮球窗口均被创建（窗口标题分别为「InfoWorld 信息管家」「InfoWorld 悬浮球」）；
- 页面加载后首个列表请求经 Tauri `invoke` → `CoreManager` → Python sidecar 成功执行，`runtime/core.json` 出现且 `ping` 正常；
- 说明「React → Tauri 命令 → Rust 管理器 → 真实 Python 核心」的数据路径已打通。

**退出生命周期未判定通过**：自动化向窗口发送关闭消息后，Tauri 进程没有稳定退出（`RunEvent::Exit` 回调未观察到），因此无法确认退出时优雅停止 sidecar 的真实 GUI 路径；测试残留进程与连接文件已手工清理。该场景需要人工点击窗口关闭按钮或托盘退出验证。

## 7. 验证汇总

| 检查 | 结果 |
| --- | --- |
| `python -m compileall -q src` | 通过 |
| `pytest -q` | **309 passed** |
| `git diff --check` | 通过 |
| `npm test`（desktop） | 4 文件 / 23 项通过 |
| `npm run build`（desktop） | 通过（本轮未改前端） |
| `cargo check --all-targets` | 通过，无警告 |
| `cargo test` | 6 passed |
| `cargo build` | 通过 |
| 原生 sidecar 往返（ignored） | 1 passed |

## 8. 剩余事项

| 事项 | 状态 |
| --- | --- |
| 人工验证主窗口收入/搜索/详情与悬浮球 | 待完成（需可见桌面会话） |
| 人工验证关闭窗口后自有核心按序退出、外部核心不被终止 | 待完成 |
| 生产 sidecar 打包（PyInstaller/固定 exe）、签名与 Tauri `externalBin` | 未开始 |
| Windows 右键菜单 `IExplorerCommand` PoC | 未开始 |
| 强制退出/崩溃时用 Job Object 兜底清理子进程 | 未实现（当前只覆盖正常退出） |
| Rust 阻塞 I/O 的线程取消 | 未实现（超时后线程可能滞留到进程退出） |

## 9. 本轮新增/修改文件（供审查）

- 核心：`src/infoworld/runtime/acl.py`（新增）、`runtime/connection.py`、`runtime/core.py`、`services/info_service.py`、`storage/repositories.py`、`jobs/repository.py`、`jobs/queue.py`、`api/application.py`、`ipc/application.py`、`ipc/protocol.py`、`ipc/__init__.py`。
- 测试：`tests/test_runtime_acl.py`、`tests/test_imports.py`（新增），以及服务、API、协议、远程 API 用例的补充。
- 桌面：`desktop/src-tauri/src/core/{api,client,connection,dto,manager}.rs`、`Cargo.toml`、`Cargo.lock`。
- 文档：`README.md`、`desktop/README.md`、`docs/ipc-contract.md`、`docs/implementation-plan.md`、本文件。
