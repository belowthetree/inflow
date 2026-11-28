# InfoWorld 桌面端（M1.5）

Windows 优先的 Tauri 2 + React + TypeScript 桌面壳。当前真实 Tauri 使用**进程内嵌入式 Rust 核心**：`invoke` → `Arc<IwCore>` → `iw-storage`，不再启动 Python sidecar、读取 `runtime/core.json` 或使用命名管道。

## 当前能力边界

> M2 的 `iw-jobs` 队列、进程锁和 WorkerPool 已交付并通过真实多进程/崩溃恢复测试，但真实 parse/embed/memory handler 与桌面任务中心尚未接线；本节描述的桌面能力不因 M2 底座完成而扩大。

- 已验收：文本收入、列表、条目详情、搜索，以及关闭重开后的持久化。
- 保留的纯窗口能力：原生文件多选、悬浮球唤起主窗口。
- 其余 21 个数据 command（文件收入、任务、Agent、模型、存储与解析设置）尚未移植，统一返回 `unsupported_operation`；界面不会伪造成功，也不会回退 Python。
- 浏览器开发预览和 Vitest 仍使用明确标识的 `MockDesktopBridge`，内存数据不落盘；Mock 的 Agent/设置/文件行为不代表真实后端已恢复。

旧 `src-tauri/src/core/**` 仅保留到 M7 作参考并继续编译测试。`pub mod core` 是过渡可见性，不是新的公共数据入口。

## 环境与运行

要求 Node.js 20.19+、Rust stable/Cargo 和 Windows C++ 构建工具。仓库使用仓库外工具链，不修改系统 PATH：

```powershell
$toolchain = 'E:\Project\InfoWorld-toolchain'  # 按实际路径调整
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:CARGO_HOME = "$toolchain\cargo"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"
```

```powershell
cd desktop
npm install
npm run dev          # 浏览器 Mock：http://127.0.0.1:1420，悬浮球 /floating.html
npm run tauri:dev    # 真实 Tauri + 嵌入式 IwCore
```

也可分别启动 `npm run dev`，再在 `desktop/src-tauri` 执行 `cargo run`。debug 模式需要 Vite devUrl；仅直接运行 debug exe 而不启动 Vite 会显示连接拒绝。生产前端由 `npm run build` 生成到 `desktop/dist/`。

仓库根 `run.bat` 仍是一键开发入口；其 Python 环境分支将在 M8 删除。

### 数据目录

解析顺序沿用 `iw-storage::paths`：显式参数 → `INFOWORLD_DATA_DIR` → 默认根 `bootstrap.json` → `INFOWORLD_HOME` 或 `%USERPROFILE%\.infoworld`。启动执行 `prepare_data_dir`，创建布局并把 ACL 强化到当前用户 + SYSTEM，失败则 setup 失败，没有 Python 回退。

测试/演示务必使用隔离目录，不要写真实用户库：

```powershell
$env:INFOWORLD_DATA_DIR = 'E:\Project\InfoWorld\target\desktop-demo-data'
$env:INFOWORLD_HOME = 'E:\Project\InfoWorld\target\desktop-demo-home'
```

数据目录切换与旧库兼容/迁移不属于 M1.5；重写计划明确开发期旧库可重建。禁止同时让 Python 与 Rust 核心写同一个 `infoworld.db`。

## 桥接与生成类型

| 文件 | 当前职责 |
| --- | --- |
| `src-tauri/src/lib.rs` | `IwCore::open(None)?`、`Arc<IwCore>` 装配、26 个 command 注册与窗口生命周期 |
| `src-tauri/src/bridge.rs` | 三条嵌入式 command、21 条统一拒绝、文件选择与主窗口唤起 |
| `src/bridge/TauriDesktopBridge.ts` | `invoke` 同名转发、原样保留稳定错误码、声明当前能力边界 |
| `src/bridge/types.ts` | 本轮 DTO re-export generated；Mock 输入和未迁移类型暂留 |
| `src/bridge/generated/` | `iw-core::dto` 生成的 TypeScript，禁止手改 |
| `src/hooks/useLibrary.ts` | 列表/搜索防抖、选中详情、文本收入状态机 |

三条嵌入式命令：

- `capture_text`：返回 `CaptureTextResult`，文本 `jobId=null`。
- `search_items`：trim 后空查询走 `list`（默认 50、上限 200），非空走 `search`（默认 50、上限 100）；`total` 为本页条数。
- `get_item`：非法 UUID 返回 `validation_error`，不存在/软删除返回 `null`。

三条命令均通过 `spawn_blocking` 调用核心，返回 generated DTO 或原始 `IwError {code,message,details}`。前端保留 `validation_error`、`unsupported_operation`、`secret_not_supported` 等稳定码；只有空 code 回退 `core_error`，非结构化异常回退 `core_unavailable`。

### 重新生成 TypeScript

从仓库根执行：

```powershell
cargo run -p iw-core --bin export
```

默认输出 `desktop/src/bridge/generated/`。受限 Windows 测试进程可能只能写 `target/`，可先显式输出，再由外层 shell 复制发布：

```powershell
cargo run -p iw-core --bin export -- E:\Project\InfoWorld\target\ts-export
```

`iw-core` 的导出测试会在两个临时目录真实生成，检查确定性和类型形状，并逐字比对 checked-in 产物。不要手改 generated。

## 未移植命令的拒绝保证

`src-tauri/src/bridge.rs::run_blocking` 是所有 21 条旧数据命令的单一收口：它直接返回 `unsupported_operation`，不调度 worker、不执行旧 `CoreManager` 闭包。`bridge::guard_tests` 用 `AtomicBool` 证明闭包未执行。

纯窗口能力不受影响；但用户选择或拖入文件后，`capture_file` 会如实返回未移植，而不是显示“已收入”。

## 验证结果（2026-11-28）

主代理实际执行：

```text
# 根 workspace
scripts\check.cmd
rustfmt / clippy 通过；316 passed / 0 failed

# desktop/src-tauri
cargo fmt --all --check       通过
cargo clippy --all-targets -- -D warnings
                              0 警告
cargo test                    59 passed / 0 failed / 1 ignored
cargo build                   通过

# desktop
npm test -- --configLoader runner --pool=threads
                              12 文件 / 86 passed / 0 failed
npm run typecheck             0 错误
npm run build                 通过（51 modules）
```

ignored 是旧 `sidecar_round_trip_and_graceful_shutdown`，需要 Python 核心，本轮未运行，不能计入嵌入式验收。

### 真实 WebView 竖切

在独立 `target/m15-gui-data-*` 数据目录中，主代理通过 Windows UI Automation 操作真实 Tauri：

1. 打开“文件检索”，输入唯一标题与正文并点击“收入信息库”；
2. 断言出现保存反馈、列表条目与详情正文；
3. 搜索唯一关键词并断言命中；
4. 关闭该进程，使用同一隔离目录重启；
5. 再次断言列表、详情与搜索均命中；
6. 断言 `infoworld.db` 存在，且没有 `runtime/core.json`。

全部通过。截图保存为 `target/m15-after-capture.png` 与 `target/m15-after-restart.png`，测试脚本为 `target/m15-gui-flow.ps1`。这些是一次性验证产物，不是生产代码。

## 尚未验证 / 后续

- M2–M7：恢复文件收入、任务、解析、RAG、Agent、记忆、CLI/MCP 和设置；旧 IPC 文件在 M7 删除。
- setup 打开失败、blocking worker join 失败的 GUI 呈现；窗口退出生命周期、文件拖放、Agent 与设置等真实交互。
- 生产 NSIS/MSI、签名、WebView2 分发与干净机器验收。
- `npm test` 的 configLoader 与 Vite dynamic-import 提示为既有警告，本轮未为消除提示改配置。
