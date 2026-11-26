# InfoWorld 桌面端（IW-6）

Windows 优先的 Tauri 2 + React + TypeScript 桌面壳。本轮把桌面桥接从占位错误切换为真实的本地核心接入：Rust 通过 Windows 命名管道 JSON-RPC 调用 Python 常驻核心，React 只依赖 `DesktopBridge` 接口。

桌面端**不访问 SQLite、不导入 Python Repository、不执行 Shell 字符串**。所有数据读写都经过 `src-tauri/src/core/**` 的 IPC 客户端。

## 运行

环境要求：Node.js 20.19+（本次使用 Node 24.16 / npm 10.9）。只有执行 Tauri 原生构建时才需要 Rust stable、Cargo 和 Windows C++ 构建工具。

```bash
npm install
npm run dev        # Vite 开发服务器 http://127.0.0.1:1420
npm test           # Vitest + Testing Library
npm run test:watch
npm run typecheck
npm run build      # tsc --noEmit + Vite production build
npm run tauri:dev  # 需要 cargo/rustc，本环境未安装，未执行
npm run tauri:build
```

浏览器中运行 `npm run dev` 仍使用 `MockDesktopBridge`（主窗口 `/`，悬浮球 `/floating.html`）；Tauri WebView 中自动使用 `TauriDesktopBridge` 并连接真实核心。

### 本地核心配置

数据目录与 Python 核心使用同一规则：

- 优先读取 `INFOWORLD_DATA_DIR`；
- Windows 默认 `%LOCALAPPDATA%\InfoWorld\data`；
- 其他平台默认 `~/.local/share/InfoWorld/data`。

连接文件固定为 `<data_dir>/runtime/core.json`。

开发模式有两种方式让桌面端找到核心：

1. **先手动启动核心**（推荐用于调试）：

   ```powershell
   infoworld core serve --data-dir "$env:LOCALAPPDATA\InfoWorld\data"
   ```

   桌面端会优先读取现有连接文件并 `ping`，不会重复启动核心。

2. **由桌面端启动固定 sidecar**：设置 `INFOWORLD_CORE_EXECUTABLE` 指向一个可执行文件（例如 editable 安装生成的 `.venv\Scripts\infoworld.exe`）：

   ```powershell
   $env:INFOWORLD_CORE_EXECUTABLE = "E:\Project\InfoWorld\.venv\Scripts\infoworld.exe"
   ```

   该可执行文件会被直接以固定参数调用：

   ```text
   <INFOWORLD_CORE_EXECUTABLE> core serve --data-dir <DIR>
   ```

   这是参数数组，不是 Shell 字符串；路径中的空格会被安全处理。配置的路径必须存在且是可执行程序，不支持 `.cmd`/PowerShell 脚本。

未配置可执行文件、也没有已运行核心时，桌面端返回明确错误（提示启动核心或配置环境变量），不再统一返回旧的“核心尚未接入”占位。

生产 sidecar 解析接口位于 `src-tauri/src/core/manager.rs` 的 `sidecar_candidates`：打包后应在 Tauri resource 目录放置 `bin/infoworld-core.exe`（或 `infoworld-core.exe`），未来可在 `tauri.conf.json` 中改为正式 `externalBin`。当前没有真实 sidecar 二进制，也未修改打包配置。

## 真实核心桥接

| 文件 | 作用 |
| --- | --- |
| `src-tauri/src/core/connection.rs` | 读取并校验 `<data_dir>/runtime/core.json`：协议版本 1、`\\.\pipe\infoworld-<16位小写十六进制>`、至少 32 字节令牌；不记录令牌 |
| `src-tauri/src/core/client.rs` | 4 字节大端长度 + UTF-8 JSON 帧；8 MiB 上限；连接/读写超时；请求 ID；令牌放入请求体；响应与错误校验 |
| `src-tauri/src/core/api.rs` | `capture_text` / `list` / `search` / `get` 的桌面白名单调用与列表详情补齐 |
| `src-tauri/src/core/dto.rs` | 核心蛇形字段到桌面驼峰 DTO 的映射 |
| `src-tauri/src/core/manager.rs` | 优先连接已有核心；不可用时启动受控 sidecar；只终止自己启动的子进程 |
| `src-tauri/src/core/error.rs` | 可序列化的稳定错误码与中文消息 |
| `src-tauri/src/bridge.rs` | Tauri 异步命令；使用 `spawn_blocking` 执行阻塞管道德读写 |
| `src/bridge/TauriDesktopBridge.ts` | 调用 Tauri 命令、映射 Rust 结构化错误、声明 `local-core` 运行模式 |

### 协议实现

- 每个请求单独连接，发送一帧后读取一帧并关闭。
- 帧格式严格为 `4-byte unsigned big-endian length N + N bytes UTF-8 JSON`；长度为零、超过 8 MiB、非对象 JSON 均拒绝。
- 请求包含 `jsonrpc: "2.0"`、唯一字符串 `id`、白名单 `method`、`params` 对象和 `infoworld_token`。
- 连接超时 3 秒，单次读写超时 30 秒；命名管道繁忙（Windows 错误 231/121）会在连接期限内短暂重试。
- 校验响应的 `jsonrpc`、回显 `id`、`result`/`error`；把核心域错误映射为：
  - `invalid_input`：校验、查询或安全策略错误；
  - `not_found`：条目/任务不存在；
  - `unauthorized`：令牌错误或核心重启；
  - `core_unavailable`：无连接文件、管道不可达、启动失败或超时；
  - `ipc_error`：畸形帧/响应、协议或方法不匹配；
  - `core_error`：其他应用或存储错误。
- 令牌只存在于连接文件与内存中的请求体，不写入 Rust 日志、错误消息或命令行。

### 数据映射

| 桌面字段 | 核心来源 |
| --- | --- |
| `id` / `title` | `Item.id` / `Item.title` |
| `primaryType` | `Item.primary_type` |
| `securityLevel` | `Item.security_level` |
| `revision` | `Item.current_revision` |
| `createdAt` / `updatedAt` | `Item.created_at` / `Item.updated_at`（ISO UTC 字符串） |
| `content` | 最高修订号 `Document.canonical_text`；无文档时为空字符串，条目仍保留 |
| `source.kind` | 第一个 `Source.kind`（`text`/`file`/`url`） |
| `source.location` | 第一个 `Source.uri` |
| `source.label` | 文本“手动输入”、文件原始名、URL 主机名 |
| `saveMode` | 第一个 `Asset.storage_mode`；无资产时 `inline` |
| `tags` | 始终 `[]`，核心尚未实现分类标签，不虚构模型标签 |
| `jobId` | 文本收入为 `null`，不伪装后台任务 |

行为约定：

- `searchItems` 空查询（仅空白也视为空）走 `list`，非空查询走 `search`。
- 由于 v1 的 `list`/`search` 只返回条目摘要，桥接层对可见页逐条调用 `get` 补齐正文和来源；数量受桌面页上限约束。数据量增大后应由核心提供聚合 DTO，避免 N+1。
- `getItem` 遇到核心 `item_not_found` 返回 `null`；其他错误照常抛出。
- `captureText` 调用 `capture_text`，并优先读取 `get` 的完整详情；若保存成功但后续详情读取暂时失败，使用核心返回的条目与本次提交文本构造结果，避免误报“未保存”。

### 进程生命周期

1. 若连接文件存在且格式有效，先 `ping` 已有核心；成功则复用它，绝不启动第二个核心。
2. 连接文件存在但管道不可达时视为陈旧文件，尝试启动受控 sidecar。
3. 启动后轮询连接文件与 `ping`，最多等待 12 秒；子进程提前退出或超时会给出明确错误并清理本次启动的子进程。
4. 桌面退出时只 `kill` 当前进程通过 `INFOWORLD_CORE_EXECUTABLE` / resource sidecar 启动的 `Child`。已有核心没有对应 `Child`，不会被终止。
5. 子进程使用固定参数、空 stdin/stdout/stderr 和 Windows `CREATE_NO_WINDOW`；不拼接 Shell。

## 界面与桥接层

| 文件 | 作用 |
| --- | --- |
| `src/bridge/types.ts` | `LibraryItem`、收入/搜索 DTO、`CoreCommandErrorPayload` 等 |
| `src/bridge/DesktopBridge.ts` | 桌面唯一数据接口、`DesktopBridgeError`、稳定错误码 |
| `src/bridge/MockDesktopBridge.ts` | 纯内存实现，仅用于浏览器预览和前端测试 |
| `src/bridge/TauriDesktopBridge.ts` | 真实 Tauri 命令调用、Rust 错误映射、`local-core` 自述 |
| `src/bridge/createDesktopBridge.ts` | 根据 `__TAURI_INTERNALS__` 选择 Tauri 或 Mock |
| `src/platform/tauriWindow.ts` | 悬浮窗尺寸调整和原生拖动 |
| `src/hooks/useLibrary.ts` | 列表、搜索、选中详情、收入的轻量状态机 |

`TauriDesktopBridge.info` 现在声明：

```ts
storage: "local-core";
persistence: true;
```

这只表示运行模式是真实本地核心。**连接失败仍然抛错**：列表读取显示错误与重试，收入显示失败，不会出现伪造的“已保存”。

主窗口：

- 快速收入、列表、搜索、详情、空/加载/错误状态保持原行为。
- 浏览器预览继续显示 Mock 的内存数据提示。

悬浮球：

- 点击唤起主窗口；拖动、展开尺寸原有逻辑不变。
- 快速收入在 Tauri 中走真实 `capture_text`；成功提示“已收入信息库”，失败显示核心错误。

## Tauri 配置与最小权限

- 主窗口：1200×780，最小 880×600，可缩放。
- 悬浮球：96×96，无边框、透明、置顶、跳过任务栏、不可缩放，加载 `floating.html`。
- 生产 CSP：`default-src 'self'`，仅放行 Tauri IPC、样式、字体和 data/asset 图片；开发 CSP 关闭以兼容 Vite HMR。
- 能力配置未放宽：
  - `capabilities/main.json`：仅 `core:window:allow-show`、`allow-set-focus`、`allow-unminimize`。
  - `capabilities/floating.json`：仅 `core:window:allow-start-dragging`、`allow-set-size`。
  - 未启用文件系统、Shell、HTTP、剪贴板等插件权限；真实核心通信由自定义 Rust 命令完成，不需要 fs/shell 插件。

## 测试与构建结果

本次在 `desktop/` 内实际执行：

```text
npm test
Test Files  4 passed (4)
Tests       23 passed (23)

npm run build
✓ tsc --noEmit
✓ 41 modules transformed
✓ built in ~129ms
```

测试覆盖：

- `MockDesktopBridge.test.ts`：原内存桥接行为。
- `App.test.tsx`：主窗口收入、搜索、错误与加载状态。
- `FloatingBall.test.tsx`：悬浮球打开主窗口、快速收入、错误提示。
- `TauriDesktopBridge.test.ts`：命令参数形状、`local-core` 自述、Rust 结构化错误到 `DesktopBridgeError` 的映射、未知错误回退。

## 未验证部分（缺少 Rust 工具链）

当前环境没有 `cargo` / `rustc`，因此以下内容**未编译、未运行验证**：

- `cargo check`、`cargo build`、`npm run tauri:dev`、`npm run tauri:build`、MSI/NSIS 打包；
- `Cargo.lock` 未生成；
- Tauri 2 的 `setup`、`manage`、`app.run(RunEvent::Exit)`、异步 `State` 与 `spawn_blocking` 能否按本实现编译；
- Windows 命名管道同步 `File` 读写与 Python 端 overlapped 服务的实际互通；
- 真实核心连接文件、令牌、错误映射和 DTO 映射的端到端往返；
- 受控 sidecar 启动、12 秒就绪轮询、退出时只杀自有子进程；
- 透明窗口、始终置顶、原生拖动、`setSize` 和高 DPI 行为。

安装 Rust 后应先执行：

```bash
npm run tauri:dev
```

并重点验证：无核心时的错误提示、手动启动核心后的收入/列表/搜索/详情、`INFOWORLD_CORE_EXECUTABLE` 启动路径，以及退出桌面后已有核心仍存活。

前端 Vitest 通过只证明 TypeScript 桥接与 UI 契约；**不能替代 Rust 编译和 Windows 原生验收**。

## 文件边界

本轮只修改 `desktop/**`；未修改 `src/`、`pyproject.toml`、`tests/`、`docs/`，未执行任何 Git 操作。Web 依赖只存在于 `desktop/node_modules`。
