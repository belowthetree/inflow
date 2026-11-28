# 模块：桌面桥接（desktop-tauri）

> 代码位置：`desktop/src-tauri/src/`
> 相关方案：[Rust 核心重写](../rust-core-rewrite-plan.md) §8 M1.5、[第十轮审查](../implementation-review-round10.md)
> 状态：**M1.5 嵌入式单核心已交付（2026-11-28）**；旧命名管道客户端仅作 M7 删除前的参考，数据 command 不可达。

## 职责与边界

- 当前桥接只做：Tauri command → `Arc<IwCore>` → 进程内 Rust 用例核心。文本收入、列表/搜索、详情不再经过 Python sidecar、命名管道、令牌或 `runtime/core.json`。
- `lib.rs` 负责启动装配与窗口生命周期；`bridge.rs` 负责 `spawn_blocking`、参数限幅和未移植能力拒绝，不实现检索、分类、索引等业务规则。
- `iw-core::dto` 与 `iw-core::IwError` 是这三条命令的唯一 DTO/错误契约；不再经过旧 `core/dto.rs` 的 snake→camel 映射。
- 旧 `desktop/src-tauri/src/core/**` 暂时保留编译与测试，便于 M7 前核对并删除；`pub mod core` 只是避免切换后旧入口 dead_code 的过渡可见性，不是 UI 数据入口。

## 关键文件

| 文件 | 当前作用 |
| --- | --- |
| `desktop/src-tauri/src/lib.rs` | `setup` 创建并管理 `Arc<IwCore>`，注册 26 个 command，保留窗口退出钩子 |
| `desktop/src-tauri/src/bridge.rs` | 三条嵌入式 command、21 条统一拒绝、文件选择与主窗口唤起 |
| `desktop/src-tauri/Cargo.toml`、`Cargo.lock` | 新增唯一核心路径依赖 `iw-core = { path = "../../crates/iw-core" }` |
| `desktop/src-tauri/src/core/**` | 旧 IPC/DTO/sidecar 参考实现；本轮没有生产数据路径，M7 删除 |
| `crates/iw-core/src/{core,dto}.rs` | 嵌入式 facade 与三条命令的真实 DTO/错误来源 |
| `desktop/src-tauri/tauri.conf.json` | 主窗口/悬浮球、CSP 与打包配置 |

## 当前实现

### 启动与单核心不变量

- `setup` 首先执行 `IwCore::open(None)?`，内部按 `resolve_data_dir → prepare_data_dir → Db::open → ensure_current` 启动；失败直接让 setup 失败，**没有 Python 回退**。
- 旧 `CoreManager` 仍 manage，仅因为未移植 command 的 `State` 类型仍存在；它不接收任何可执行数据闭包，退出时 `owned_child` 恒为空，清理为 no-op。
- 两套核心默认都使用 `<data>/infoworld.db`，因此本轮刻意不让“新三命令走 Rust、旧命令继续 Python”的混合模式出现，避免双写和 schema 冲突。

### Command 清单

| 类别 | 命令 | 当前行为 |
| --- | --- | --- |
| 嵌入式数据 | `capture_text`、`search_items`、`get_item` | `State<Arc<IwCore>>` + `spawn_blocking`，直接返回 `iw-core` DTO 或 `IwError` |
| 纯窗口 | `pick_files`、`open_main_window` | 保留原生多选与主窗口唤起；选择文件后 `capture_file` 仍会明确报未移植 |
| 未移植数据（21） | `capture_file`、jobs、Agent、模型、存储、解析设置 | 统一在 `run_blocking` 立即返回 `unsupported_operation`，不执行旧 `CoreManager` 闭包 |

### 参数、返回与错误

- `capture_text(input)` 直接调用 `IwCore::capture_text`；返回 `CaptureTextResult`，文本 `jobId=null`。
- `search_items(query, limit)` 先 trim：空查询调用 `list(limit.unwrap_or(50).clamp(1,200), 0)`；非空查询调用 `search(trimmed, limit.unwrap_or(50).clamp(1,100))`。`query` 返回 trim 后文本，`total` 为本页条数。
- `get_item(id)` 直接调用核心；非法 UUID 为 `validation_error(field=item_id)`，不存在/软删除为 `Ok(None)`。
- 三条命令的 join 失败映射为不含路径的 `internal_error`。核心错误保留原始稳定码与 `details`，不映射为旧 `invalid_input/not_found/core_error` 等传输类别。
- `run_blocking` 对旧命令只接收并丢弃闭包，直接返回 `CoreError { code: "unsupported_operation", ... }`；不调度 worker，不伪造空任务列表、默认设置或成功结果。

### 旧代码的机械 lint 修正

为让全量 clippy `-D warnings` 通过，旧模块做了四处无行为变化的修正：字符匹配改数组、`CoreError::core_error` 方法改名 `failure`（序列化 `core_error` 字符串不变）、`sidecar_candidates` 移到测试模块前。没有使用 `#[allow]`。

## 不变量与安全约束

1. 任何数据 command 不得启动或连接 Python sidecar；不得重新形成双核心写同一数据库。
2. 只有 facade 能拥有业务写入；桌面不直接读写 SQLite、不导入 Python Repository、不拼接 Shell。
3. 核心启动失败必须显式失败；不得用 Mock/旧核心掩盖。未移植命令必须返回稳定 `unsupported_operation`。
4. 核心 DTO/错误直接来自 `iw-core`；禁止再增加一套手写 camelCase 映射或吞掉稳定码。
5. 旧 `CoreManager` 的数据闭包不得执行；测试必须持续证明这一点。文件选择和窗口唤起不属于核心数据能力，可独立保留。
6. 密钥与秘密不进入日志、错误或 DTO；文件选择器只返回用户显式选择的路径，不读取文件内容。

## 已知限制

- 21 个数据 command 尚未移植，M2–M7 逐项恢复；文件选择器仍可使用，但文件收入会明确失败。
- 旧 `core/**` 暂时为 `pub`，是 M7 删除前的过渡可见性；需要随旧模块一起移除，不作为长期公共 API。
- 旧 `sidecar_round_trip_and_graceful_shutdown` 仍 `#[ignore]`，需要 Python 核心，本轮未运行；它不是嵌入式核心验收。
- 真实 WebView 只验收了文本收入→列表/详情→搜索→重启持久化；setup 打开失败、blocking join 失败、Agent/设置/文件拖放等 GUI 路径未验证。
- 生产打包、签名、NSIS/MSI 和 M7 的旧 IPC 文件删除尚未执行。

## 测试

| 范围 | 覆盖 |
| --- | --- |
| `bridge::guard_tests` | 手动 poll `run_blocking` 一次即返回 `unsupported_operation`，闭包内 `AtomicBool` 保持 false，未调度 worker |
| `bridge::tests` | 原生多选缓冲区解析：单选、多选、空选择 |
| 旧 `core/api`、`core/dto`、`core/connection` | M7 删除前继续验证旧映射和参数形状，不能作为嵌入式生产路径证明 |
| 旧 `core/manager` | 1 个 Python sidecar e2e 保持 ignored，未执行 |

主代理实际执行：

- `cargo fmt --all --check`：通过。
- `cargo clippy --all-targets -- -D warnings`：0 警告。
- `cargo test`：**59 passed / 0 failed / 1 ignored**，doc-tests 0。
- `cargo build`：通过；隔离数据目录下真实 WebView 收入、列表、详情、搜索和重启持久化全部通过，未生成 `runtime/core.json`。

## 变更记录

- 2026-11-28：M1.5 将 `capture_text`/`search_items`/`get_item` 切入进程内 `IwCore`，其余 21 个数据 command 统一 `unsupported_operation`，旧 sidecar 数据闭包不可达；新增 `iw-core` 路径依赖与 guard 测试，旧模块做机械 lint 修正。涉及 `desktop/src-tauri/Cargo.{toml,lock}`、`src/lib.rs`、`src/bridge.rs`、`src/core/{dto,error,client,manager}.rs`；验证：fmt/clippy 通过，**59 passed / 1 ignored**，真实 WebView 重启竖切通过。
- 2026-11-28：`LibraryItem` DTO 增加 `format: Option<String>` 并映射核心 `format`；修正模块头注释与 README 数据映射表的过期说明；涉及 `desktop/src-tauri/src/core/dto.rs`；验证：`cargo test --offline`（外部 target）→ 58 passed / 1 ignored。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。
