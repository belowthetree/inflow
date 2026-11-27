# InfoWorld 桌面端（IW-6）

Windows 优先的 Tauri 2 + React + TypeScript 桌面壳。本轮把桌面桥接从占位错误切换为真实的本地核心接入：Rust 通过 Windows 命名管道 JSON-RPC 调用 Python 常驻核心，React 只依赖 `DesktopBridge` 接口。

桌面端**不访问 SQLite、不导入 Python Repository、不执行 Shell 字符串**。所有数据读写都经过 `src-tauri/src/core/**` 的 IPC 客户端。

## 运行

环境要求：Node.js 20.19+（本次使用 Node 24.16 / npm 10.9）。Tauri 原生构建需要 Rust stable、Cargo 和 Windows C++ 构建工具；本轮已在仓库外的独立目录安装 Rust 1.100.0（MSVC 14.44 / Windows SDK 10.0.26100），不修改系统 PATH：

```powershell
$toolchain = '<仓库外的工具链目录>'
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:CARGO_HOME = "$toolchain\cargo"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"
```

```bash
npm install
npm run dev        # Vite 开发服务器 http://127.0.0.1:1420
npm test           # Vitest + Testing Library
npm run test:watch
npm run typecheck
npm run build      # tsc --noEmit + Vite production build
npm run tauri:dev  # 需要 cargo/rustc；本轮已通过 cargo build，GUI 交互待人工验收
npm run tauri:build
```

浏览器中运行 `npm run dev` 仍使用 `MockDesktopBridge`（主窗口 `/`，悬浮球 `/floating.html`）；Tauri WebView 中自动使用 `TauriDesktopBridge` 并连接真实核心。

仓库根目录的一键启动器 `run.bat` 会自动完成上述环境准备并执行 `npm run tauri:dev`；`run.bat check` 只做环境自检。详见根目录 `README.md`。

### 本地核心配置

数据目录与 Python 核心使用同一规则：

1. 显式 `--data-dir`；
2. `INFOWORLD_DATA_DIR` 环境变量；
3. 默认根目录下 `bootstrap.json` 中配置的活动目录；
4. `~/.infoworld`（Windows 即 `%USERPROFILE%\.infoworld`）。

`INFOWORLD_HOME` 可覆盖默认根目录，便于测试或便携部署。应用设置中可以修改活动目录；保存只更新定位配置，不自动迁移数据，重启后生效。数据库、对象库、独立密钥存储和运行文件默认都在活动目录中。

连接文件固定为 `<data_dir>/runtime/core.json`。

开发模式有两种方式让桌面端找到核心：

1. **先手动启动核心**（推荐用于调试）：

   ```powershell
   infoworld core serve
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
| `src-tauri/src/core/api.rs` | 收入、列表/搜索、详情、Agent 对话、模型设置、存储设置与任务等桌面白名单调用；列表与搜索各一次聚合请求 |
| `src-tauri/src/core/dto.rs` | 核心蛇形字段到桌面驼峰 DTO 的映射 |
| `src-tauri/src/core/manager.rs` | 优先连接已有核心；不可用时启动受控 sidecar；只终止自己启动的子进程，退出前先请求核心优雅停止 |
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
| `tags` | `Item.tags` 原样映射（核心本地规则生成的关键词标签）；未分类时为 `[]`，不虚构标签 |
| `category` | `Item.category`（核心本地分类的展示类别，如“文档”“笔记”）；未分类时缺省 |
| `format` | `Item.format`（归一化小写 token，如 `pdf`/`markdown`/`text`）；未知格式或 URL 条目缺省 |
| `jobId` | 文本收入为 `null`；文件收入为真实解析任务 ID，正文在后台解析完成后出现 |

行为约定：

- `searchItems` 空查询（仅空白也视为空）走 `list_details`，非空查询走 `search_details`。
- 核心聚合 DTO 在一次 IPC 请求中返回条目及其来源、资产和文档；桌面端不再逐条调用 `get`，N+1 已移除。`get` 仅用于刷新单条详情和收入后的完整详情。
- `getItem` 遇到核心 `item_not_found` 返回 `null`；其他错误照常抛出。
- `captureText` 调用 `capture_text`，并优先读取 `get` 的完整详情；若保存成功但后续详情读取暂时失败，使用核心返回的条目与本次提交文本构造结果，避免误报“未保存”。
- `captureFile` 只接受拖放事件给出的单个绝对路径；Rust 侧校验路径存在且是普通文件，然后调用核心 `capture_file`（`storage_mode=managed`）。文件正文由后台 Worker 解析，返回的条目在解析完成前 `content` 为空。

### 文件拖放收入

主窗口支持把文件直接拖入窗口收入：

- 监听 Tauri 原生 `tauri://drag-drop` 事件（`src/hooks/useFileDrop.ts`），一次最多 20 个文件，去重后逐个收入。
- 只使用用户显式投放的绝对路径；不提供目录、通配符、远程路径或任意路径输入。
- 文件进入核心对象库后立即出现在列表，`jobId` 指向后台解析任务；约 2.5 秒后自动刷新列表与详情，显示解析出的正文。
- 解析失败不会丢文件：条目、原始资产和来源保留，任务记录稳定错误码；界面显示首个错误。
- 浏览器 Mock 预览没有本机文件访问能力，`captureFile` 会明确拒绝，不伪装成功。
- 当前支持格式：文本/Markdown/JSON/HTML/PDF/DOCX/XLSX/PPTX；图片与扫描 PDF 走 OCR（默认 Windows 自带 OCR），音视频走可配置的 ASR 引擎。

### 进程生命周期

1. 若连接文件存在且格式有效，先 `ping` 已有核心；成功则复用它，绝不启动第二个核心。
2. 连接文件存在但管道不可达时视为陈旧文件，尝试启动受控 sidecar。
3. 启动后轮询连接文件与 `ping`，最多等待 12 秒；子进程提前退出或超时会给出明确错误并清理本次启动的子进程。
4. 退出时只处理当前进程通过 `INFOWORLD_CORE_EXECUTABLE` / resource sidecar 启动的 `Child`：先校验连接文件 PID 是该子进程或其派生进程（venv 控制台启动器会再启动真正的 Python 进程），再发送 `core.shutdown {"confirm": true}`，最多等待 5 秒让核心按顺序释放 Worker、数据库和锁；仍未退出才 `kill`。已有核心没有对应 `Child`，不会被终止。
5. 子进程使用固定参数、空 stdin/stdout/stderr 和 Windows `CREATE_NO_WINDOW`；不拼接 Shell。

## 界面与桥接层

| 文件 | 作用 |
| --- | --- |
| `src/bridge/types.ts` | `LibraryItem`、Agent、模型/存储设置、收入/搜索 DTO、`CoreCommandErrorPayload` 等 |
| `src/bridge/DesktopBridge.ts` | 桌面唯一数据接口、`DesktopBridgeError`、稳定错误码 |
| `src/bridge/MockDesktopBridge.ts` | 纯内存实现，仅用于浏览器预览和前端测试 |
| `src/bridge/TauriDesktopBridge.ts` | 真实 Tauri 命令调用、Rust 错误映射、`local-core` 自述 |
| `src/bridge/createDesktopBridge.ts` | 根据 `__TAURI_INTERNALS__` 选择 Tauri 或 Mock |
| `src/platform/tauriWindow.ts` | 悬浮窗尺寸调整和原生拖动 |
| `src/hooks/useLibrary.ts` | 列表、搜索、选中详情、收入的轻量状态机 |
| `src/hooks/useJobs.ts` | 任务中心轮询、进行中/失败计数、完成回调 |
| `src/hooks/useFileDrop.ts` | 监听 Tauri 原生拖放事件、收入文件选择器路径、刷新详情 |
| `src/hooks/useParsingSettings.ts` | OCR/ASR 设置的读取、保存与引擎状态检测 |
| `src/hooks/useProviderStorageSettings.ts` | 多提供商模型设置（保存提供商、独立密钥、在线获取模型、连接测试）与活动/待重启数据目录的读写 |
| `src/components/AgentPanel.tsx` | Agent 消息、历史会话、引用、流式增量轮询、工具活动与停止生成 |
| `src/components/TaskCenter.tsx` | 后台任务面板：进度、失败原因、取消与重试 |
| `src/components/SettingsDialog.tsx` | 设置对话框：模型提供商面板、数据存储及 OCR/ASR 设置 |
| `src/lib/fileDrop.ts` | 拖放/选择路径去重、数量上限、逐个收入与错误汇总（可独立测试） |

`TauriDesktopBridge.info` 现在声明：

```ts
storage: "local-core";
persistence: true;
```

这只表示运行模式是真实本地核心。**连接失败仍然抛错**：列表读取显示错误与重试，收入显示失败，不会出现伪造的“已保存”。

主窗口：

- 左侧导航提供 **Agent 对话**、**文件检索** 两个页签；任务中心与设置位于侧栏底部。
- Agent 页支持流式增量回复（`agent_start` + `agent_events` 短轮询）、工具活动状态、停止生成、失败/重试、新对话、Enter 发送及引用跳转；“历史会话”下拉可查看并切换到核心持久化的历史对话，继续在同一会话提问。
- 文件检索页保留快速收入、列表、搜索、详情、空/加载/错误状态。
- 支持把 PDF / DOCX / XLSX / PPTX / HTML 等文件拖入窗口收入，也提供“选择文件…”原生多选对话框；显示投放提示层和后台解析状态。
- 任务中心展示解析进度、尝试次数、失败原因，并支持取消、重试和定位条目。
- 设置分为模型提供商、数据存储和解析引擎：模型页是提供商卡片列表（参考 deepseek-harness），支持多个提供商、独立 Base URL/密钥/模型行、设为当前与删除确认；每个提供商可“获取模型”“测试连接”，密钥只写；目录保存后重启生效；OCR/ASR 保留引擎可用性检测。
- 文本来源不再显示内部 `inline:` 地址；本机文件路径默认折叠，点击“显示本机路径”才展开。
- 详情展示核心分类类别与标签。
- 浏览器预览继续显示 Mock 的内存数据提示。

悬浮球：

- 点击唤起主窗口；拖动、展开尺寸原有逻辑不变。
- 快速收入在 Tauri 中走真实 `capture_text`；成功提示“已收入信息库”，失败显示核心错误。
- 可直接把文件拖到球体上收入，球体显示投放提示与收入数量，不需要先打开主窗口。

## Tauri 配置与最小权限

- 主窗口：1200×780，最小 880×600，可缩放。
- 悬浮球：96×96，无边框、透明、置顶、跳过任务栏、不可缩放，加载 `floating.html`。
- 生产 CSP：`default-src 'self'`，仅放行 Tauri IPC、样式、字体和 data/asset 图片；开发 CSP 关闭以兼容 Vite HMR。
- 能力配置保持最小：
  - `capabilities/main.json`：`core:window:allow-show`、`allow-set-focus`、`allow-unminimize`，以及文件拖放所需的 `core:event:allow-listen`、`core:event:allow-unlisten`。
  - `capabilities/floating.json`：`core:window:allow-start-dragging`、`allow-set-size`，以及悬浮球文件拖放所需的 `core:event:allow-listen`、`core:event:allow-unlisten`。
  - 未启用文件系统、Shell、HTTP、剪贴板等插件权限；拖放/文件选择器路径由操作系统原生事件提供，Rust 侧校验后才调用核心，界面层不能读取任意文件。

## 测试与构建结果

本轮在 `desktop/` 和 `desktop/src-tauri/` 实际执行：

```text
npm test
Test Files  12 passed (12)
Tests       85 passed (85)

npm run build
✓ tsc --noEmit
✓ Vite production build

cargo fmt -- --check
cargo check --all-targets
Finished dev profile — 通过，无警告

cargo test
57 passed, 1 ignored（含 Agent 流式/历史会话/模型/存储 DTO、多提供商映射、模型发现与连接测试、目录解析、任务、解析设置与既有桥接测试）
```

原生 sidecar 往返测试默认标记 `#[ignore]`，需要已安装的 Python 核心：

```powershell
$env:INFOWORLD_CORE_EXECUTABLE = "E:\Project\InfoWorld\.venv\Scripts\infoworld.exe"
cargo test -- --ignored sidecar_round_trip
# 1 passed
```

该测试通过真实命名管道完成文本收入、搜索、详情读取、确定性 Agent 对话、模型/存储设置读取、HTML 文件收入与后台解析，并验证退出时先发 `core.shutdown`，核心随后删除 `runtime/core.json`（协议式停止而非强制终止）。

Tauri 启动验证：

- 开发模式下主窗口「InfoWorld 信息管家」与悬浮球「InfoWorld 悬浮球」均成功创建；
- 页面加载后的首个列表请求经 `invoke` → `CoreManager` → Python sidecar 成功执行，连接文件出现且 `ping` 正常；
- 说明 React → Tauri → Rust → 真实核心的数据路径已打通。

前端 Vitest 通过只证明 TypeScript 桥接与 UI 契约；Rust 单元测试和原生往返测试覆盖协议、DTO 与 sidecar 生命周期，但**窗口交互与 GUI 退出路径仍需人工验收**。

## 未验证部分

- 主窗口的收入、搜索、详情刷新、**文件拖放**，以及悬浮球的快速收入、拖动、置顶和透明效果的人工验收；
- 关闭主窗口/悬浮球后应用是否按预期退出，以及退出时自有核心是否按序停止、已有外部核心是否保持运行。自动化窗口关闭未稳定触发 `RunEvent::Exit`，因此未判定通过；
- 生产 sidecar 打包（固定 `infoworld-core.exe`）、签名、Tauri `externalBin` 配置与 MSI/NSIS 安装包；
- 强制退出/崩溃场景的 Job Object 兜底清理；
- Rust 阻塞 I/O 超时后线程取消（超时线程可能滞留到进程退出）；
- 高 DPI、多显示器下的透明悬浮窗行为。

## 文件边界

本文件描述 `desktop/**` 的实现与验证。核心侧的运行目录 ACL、聚合只读 DTO、文档解析器和优雅停止协议见仓库根 `README.md` 与 `docs/implementation-review-round4.md`。本轮改动由主代理统一审查并提交。
