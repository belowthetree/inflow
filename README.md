<div align="center">

<img src="desktop/src-tauri/icons/128x128@2x.png" width="80" height="80" alt="inflow" />

<h1>信息流 · inflow</h1>

<p><strong>Windows 优先、本地优先的个人多模态信息管家与 AI 工作台</strong></p>

<p>
单一进程内 Rust 核心（<code>inflow-core</code>）驱动 Tauri 2 桌面工作台、CLI 与 MCP 服务，<br />
全部数据持久化于本地 SQLite，无外部运行时或常驻 sidecar 守护进程。
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react&logoColor=black" alt="React 19" />
  <img src="https://img.shields.io/badge/SQLite-WAL%20%2B%20FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" alt="SQLite WAL + FTS5" />
  <img src="https://img.shields.io/badge/Platform-Windows-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Platform Windows" />
</p>

<p>
  <strong>简体中文</strong> · <a href="./README.en.md">English</a>
</p>

<p>
  <a href="#核心特性">核心特性</a> ·
  <a href="#架构概览">架构概览</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#cli-与-mcp">CLI 与 MCP</a> ·
  <a href="#隐私与数据存储">隐私与数据存储</a> ·
  <a href="#项目结构">项目结构</a> ·
  <a href="#文档与当前状态">文档与状态</a>
</p>

</div>

<div align="center">
  <img src="docs/assets/poster-zh.jpg" alt="信息流 · inflow 宣传海报" />
</div>

---

## 核心特性

- **Search-First 桌面工作台**
  以居中搜索框为唯一主入口，输入即触发本地 FTS5 全文、向量与实体语义混合召回；按 `Enter` 生成带引用的 Perplexity 风格 AI 推荐与双轨富图文视图，配合左侧搜索历史抽屉、`Alt+Space` 全局快速搜索浮窗、桌面双面片拖放磁贴与多格式预览模态窗（`inflow-asset://` 缩略图、音视频、PDF、3D 快照、文件夹内联展开与密码按需解密）。

- **全格式本地解析与纯 Rust 3D 快照**
  原生支持文本 / Markdown / JSON / HTML、PDF（文本层 + Windows OCR）、Office（DOCX / XLSX / PPTX）、图片 OCR 与音视频 ASR（`whisper-cli` + `ffmpeg`）；内置纯 Safe Rust 解析器与 2× SSAA CPU 软件光栅化渲染管线，零外部依赖生成 `.fbx` / `.glb` / `.gltf` / `.obj` / `.stl` / `.3mf` 棚拍预览快照。

- **混合 RAG、流水线与持久记忆**
  支持内置 ONNX 本地嵌入（`bge-small-zh-v1.5` / `bge-m3` / `all-MiniLM-L6-v2`，可选 Windows DirectML GPU 加速）、离线哈希回退及 Ollama / OpenAI 兼容模型（支持分提供商配置思考强度）。持久化任务队列驱动五阶段流水线（语义分类 → 动态关联 → 叙事归纳 → 实体向量索引 → 文件夹语义解读），并结合用户可控的持久记忆系统。

- **感知电源状态的实时文件监控**
  基于 Windows 原生 `ReadDirectoryChangesW` 实现低开销监控，支持句柄合并与防抖、OneDrive 占位符防误水合、Win32 EcoQoS 与 AC / 电池 / 省电多档调度；采用非破坏性同步策略，外部文件删除或移走仅将条目标记为 `missing`，绝不销毁已沉淀信息。

- **可脚本化 CLI 与最小权限 MCP 服务**
  单一 `inflow` 二进制提供稳定的 `--json` 信封与退出码（`0–5`），并内置 `stdio` MCP 服务（19 个工具：15 个信息工具 + 4 个只读记忆工具）；默认以只读模式启动，提问、写入、LLM 与记忆读取权限均需显式开关授予。

- **本地优先的隐私与安全边界**
  SQLite WAL 与 SHA-256 内容寻址对象库落盘于受严格 Windows ACL（当前用户 + `SYSTEM`）保护的数据目录；模型密钥与密码保险箱条目通过 Windows DPAPI（`CurrentUser`）加密封存，`private` 条目与原始密码明文永不离开本机。

- **全局快速采集（默认开启）**
  支持桌面全局划词弹出「添加为信息 / 添加网页」非激活胶囊（含终端黑名单与密码框自动避让、全文仅暂存本地内存）、Chromium/Firefox MV3 浏览器扩展（[`extensions/browser-clipper/`](extensions/browser-clipper/README.md)）右键图片/选中文字/网页经 `inflow native-host` 入库，以及系统右键菜单「添加到信息流」（Windows 资源管理器多选与空白处 / macOS `NSServices` 与 Finder 快速操作；「设置 → 采集与集成」可随时独立开关与定制）。

---

## 架构概览

桌面端、CLI 与 MCP 共享同一个进程内用例门面 `IwCore`（`crates/inflow-core`），所有业务规则、权限校验、事务索引与任务编排均收口于 Rust 核心；前端类型由 `crates/inflow-core/src/dto.rs` 通过 `ts-rs` 确定性生成，保证跨端契约单一可信。

```mermaid
flowchart LR
  Desktop["桌面端 (Tauri 2 + React)"] --> Core
  CLI["CLI (inflow)"] --> Core
  MCP["MCP Server (rmcp stdio)"] --> Core
  Core["inflow-core (进程内 Rust 核心)"]
  Core --> Store["SQLite WAL + FTS5 & 对象库"]
  Core --> Vault["DPAPI 保险箱 (secrets.json)"]
  Core --> Engine["解析 · 3D 快照 · 监控 · 任务 · 流水线"]
  Core --> AI["混合 RAG & Agent (ONNX / Ollama / OpenAI)"]
```

---

## 快速开始

### 环境要求

- **操作系统**：Windows 10 / 11 (x64)
- **Node.js**：`20.19+`
- **Rust**：`stable` (MSVC) + Windows C++ 生成工具

> 工具链查找不会修改系统 `PATH`：优先使用 `PATH` 中的 `cargo`，或自动识别 `INFOWORLD_TOOLCHAIN` 环境变量 / 仓库同级目录 `..\InfoWorld-toolchain` 下的独立工具链。

### 常用入口（推荐）

仓库根目录的 `run.bat` 与 `build.bat` 封装了日常开发、检查与打包流程：

| 命令 | 说明 |
| --- | --- |
| `run.bat` / `run.bat app` | 快速启动 Tauri 桌面（复用最新 debug 核心；源码变更或缺失时自动执行开发构建） |
| `run.bat dev` | 完整 Tauri 开发模式（`npm run tauri:dev`，实时监听 Rust 源码变化） |
| `run.bat browser` | 浏览器内存 Mock 预览（`http://127.0.0.1:1420`，浮窗 `/floating.html`，数据不持久化） |
| `run.bat check` | 运行完整门禁：Rust workspace（fmt / clippy / test）+ 前端 `npm test` 与 `typecheck` |
| `run.bat build` | 暂存原生资源并执行 `npm run tauri:build`，构建 NSIS / MSI 安装包 |
| `build.bat` / `build.bat full` | 构建 NSIS + MSI 安装包并生成便携 zip（设置 `NO_OPEN=1` 可禁止完成后打开目录） |
| `build.bat installer` | 仅构建 NSIS 与 MSI 安装包 |
| `build.bat portable` | 不重新编译，仅使用现有 release 产物重打便携 zip |

<details>
<summary>手动命令、TS 类型导出与 Release 原生依赖说明</summary>

#### 手动运行检查与构建

```powershell
# 可选：若使用独立工具链目录（未加入全局 PATH）
$toolchain = (Resolve-Path '..\InfoWorld-toolchain').Path
$env:CARGO_HOME = "$toolchain\cargo"
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"

# 1. Rust workspace 门禁（rustfmt + clippy -D warnings + cargo test）
cmd /c scripts\check.cmd

# 2. 桌面 Rust 独立 workspace 测试
cd desktop\src-tauri
cargo test

# 3. 前端测试、类型检查与构建
cd desktop
npm install
npm test
npm run typecheck
npm run build
```

#### 重新生成前端 TypeScript 类型

所有桌面端 DTO 均由 `crates/inflow-core/src/dto.rs` 通过 `ts-rs` 导出至 `desktop/src/bridge/generated/`（禁止手改）：

```powershell
cargo run -p inflow-core --bin export
```

#### 原生打包依赖（`whisper-cli` 与 `pdfium.dll`）

- **音频/视频 ASR**：Tauri `externalBin` 需要**单文件静态链接**的 `whisper-cli.exe`（官方动态链接发布包附带外部 DLL，无法直接打包）。请自行编译并放置于 `desktop\src-tauri\binaries\whisper-cli-x86_64-pc-windows-msvc.exe`（或通过 `INFOWORLD_WHISPER_CLI` 指定路径）：

  ```bat
  cmake -S whisper.cpp -B build -G "NMake Makefiles" -DCMAKE_BUILD_TYPE=Release ^
    -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF
  cmake --build build --target whisper-cli
  ```

- **PDF 解析与渲染**：开发期依赖 `pdfium.dll`（位于应用同目录或通过 `IW_PDFIUM_DLL` 指定完整路径）。

</details>

---

## CLI 与 MCP

源码目录下可通过 `cargo run -p inflow-cli -- ...` 直接调用（安装版直接使用 `inflow`）：

```powershell
# 收入文本、本地文件与 URL（URL 仅保存元数据，不主动抓取网页）
cargo run -p inflow-cli -- add-text "Q4 预算已由财务审批确认" --title "会议纪要"
cargo run -p inflow-cli -- add "C:\path\to\example.pdf"
cargo run -p inflow-cli -- add-url "https://example.com/spec" --title "参考规范"

# 混合检索、带引用问答与实体语义检索
cargo run -p inflow-cli -- search "预算 确认" --mode hybrid --limit 5
cargo run -p inflow-cli -- ask "预算由谁确认？" --json
cargo run -p inflow-cli -- entities search --query "项目复盘" --kind narrative

# 任务队列与持久记忆状态
cargo run -p inflow-cli -- jobs
cargo run -p inflow-cli -- process
cargo run -p inflow-cli -- memory status
```

### MCP Server (`stdio`)

内置 MCP 服务默认以**只读**模式启动，`stdout` 严格保留给协议帧。按需通过命令行参数或环境变量显式放行能力：

```powershell
# 默认仅只读信息工具
inflow mcp serve --stdio

# 按需启用写入、问答、LLM 生成与记忆读取
inflow mcp serve --stdio --allow-write --allow-ask --allow-llm --allow-memory-read
```

<details>
<summary>MCP 客户端配置示例（JSON）</summary>

```json
{
  "mcpServers": {
    "inflow": {
      "command": "inflow",
      "args": [
        "mcp",
        "serve",
        "--stdio",
        "--allow-ask",
        "--allow-llm",
        "--allow-memory-read"
      ]
    }
  }
}
```

</details>

### 常用环境变量

| 变量 | 用途 |
| --- | --- |
| `INFOWORLD_DATA_DIR` | 显式指定活动数据目录（优先级高于 `bootstrap.json`） |
| `INFOWORLD_HOME` | 覆盖默认根位置（默认 `%USERPROFILE%\.infoworld`） |
| `INFOWORLD_TOOLCHAIN` | 指定独立 Rust 工具链根目录（包含 `cargo\bin\cargo.exe`） |
| `INFOWORLD_MCP_ALLOW_WRITE` | 等价于 `--allow-write`（值为 `1` / `true` / `yes` / `on`） |
| `INFOWORLD_MCP_ALLOW_ASK` | 等价于 `--allow-ask` |
| `INFOWORLD_MCP_ALLOW_LLM` | 等价于 `--allow-llm` |
| `INFOWORLD_MCP_ALLOW_MEMORY_READ` | 等价于 `--allow-memory-read` |
| `IW_PDFIUM_DLL` | 指定本机 `pdfium.dll` 的完整路径 |

---

## 隐私与数据存储

- **数据目录与解析优先级**：默认存储于 `%USERPROFILE%\.infoworld`（包含 `infoworld.db`、内容寻址 `objects/`、加密 `secrets.json` 与按需下载的 `models/`）。目录解析顺序为：`--data-dir` → `INFOWORLD_DATA_DIR` → 默认根目录下的 `bootstrap.json` → `INFOWORLD_HOME` 或 `%USERPROFILE%\.infoworld`。
- **分级云端策略（`cloud_policy`）**：普通条目默认标记为 `cloud_allowed` 以支持语义流水线，收入时或详情页中可随时在桌面、CLI（`--cloud-policy local_only`）或 MCP 中切换为仅本地处理；`security_level=private` 条目强制锁定为 `local_only` 且不可被放宽。
- **密钥零泄露设计**：模型提供商 API Key 与密码保险箱条目均经 Windows DPAPI（`CurrentUser`）加密并由只写接口托管；原始密码明文绝不写入文档索引、向量库、提示词、日志或网络请求，仅在受控详情模态窗按需解密展示。
- **安全切换数据位置**：在桌面「设置 → 数据存储」中切换目录仅校验可写性并更新 `bootstrap.json`（重启生效），绝不自动覆盖、迁移或删除原有数据；当 CLI 或环境变量覆盖数据目录时，界面会锁定修改以防误操作。

---

## 项目结构

```text
crates/
  inflow-domain/     # 领域枚举、ID、稳定错误码、上限校验与脱敏原语
  inflow-storage/    # SQLite WAL / FTS5 / 向量表、对象库、DPAPI 保险箱与平台 ACL
  inflow-core/       # 唯一应用用例门面 IwCore、监控与节能引擎、ts-rs DTO 导出
  inflow-jobs/       # 持久化任务队列、租约心跳、进程锁与 WorkerPool
  inflow-pipeline/   # 五阶段可扩展流水线（分类 / 关联 / 叙事 / 实体索引 / 文件夹解读）
  inflow-parsing/    # 多格式文档解析、Windows OCR、whisper ASR 与纯 Rust 3D 快照
  inflow-rag/        # 内置 ONNX / 哈希 / 远端 Embedding、RRF 混合检索与问答服务
  inflow-agent/      # 工具注册与风险策略、有界工具调用循环、流式事件与会话历史
  inflow-memory/     # 持久记忆、行为信号采集、需求加权、候选偏好与快照维护
  inflow-cli/        # inflow 可执行文件：CLI 子命令与 rmcp stdio MCP 服务
  inflow-testkit/    # 隔离测试库与集成测试辅助原语
desktop/             # Tauri 2 + React 19 + TypeScript 桌面壳（src-tauri 独立 workspace）
  src/bridge/generated/  # inflow-core 自动生成的 TypeScript 契约类型
docs/                # 模块文档、桌面跨端契约与界面设计规范
scripts/             # Rust 门禁脚本（check.*）、打包准备与验收工具
run.bat              # 统一开发入口（app / dev / browser / check / build）
build.bat            # 统一打包入口（full / installer / portable）
```

---

## 文档与当前状态

| 文档 | 内容 |
| --- | --- |
| [`docs/README.md`](docs/README.md) | 文档总索引、模块划分与维护规范 |
| [`docs/desktop-contract.md`](docs/desktop-contract.md) | Tauri 桌面跨层契约、`inflow-asset://` 协议与 DTO 边界 |
| [`docs/ui-design-spec.md`](docs/ui-design-spec.md) | 桌面界面视觉规范（「晨雾」浅色 / 「石墨」深色） |
| [`docs/modules/rust-cli.md`](docs/modules/rust-cli.md) | `inflow` CLI 命令集与 MCP 权限 / 工具矩阵 |
| [`docs/modules/desktop-ui.md`](docs/modules/desktop-ui.md) | 桌面工作台页面、交互状态与前端架构说明 |

> [!NOTE]
> **项目当前状态（Pre-1.0 · Windows 优先）**
> 本项目仍处于积极演进期：构建产物尚未配置代码签名，完整音频/视频 ASR 打包需自行提供静态编译的 `whisper-cli.exe`，本地 ONNX 嵌入模型与 Whisper 模型均在首次使用时按需下载；干净 Win11 安装包实机验收与 CI 自动化流水线仍在完善中，详见 [`docs/desktop-contract.md`](docs/desktop-contract.md)。
