<div align="center">

<img src="desktop/src-tauri/icons/128x128@2x.png" width="80" height="80" alt="inflow" />

<h1>信息流 · inflow</h1>

<p><strong>本地优先、支持 Windows 与 macOS 的个人多模态信息管家与 AI 工作台</strong></p>

<p>
单一进程内 Rust 核心（<code>inflow-core</code>）驱动 Tauri 2 桌面工作台、CLI 与 MCP 服务，<br />
全部数据持久化于本地 SQLite，无外部运行时或常驻 sidecar 守护进程。
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react&logoColor=black" alt="React 19" />
  <img src="https://img.shields.io/badge/SQLite-WAL%20%2B%20FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" alt="SQLite WAL + FTS5" />
  <img src="https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows x64" />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon-000000?style=flat-square&logo=apple&logoColor=white" alt="macOS Apple Silicon" />
  <a href="https://github.com/belowthetree/inflow/releases"><img src="https://img.shields.io/github/v/release/belowthetree/inflow?display_name=tag&style=flat-square&label=Release&color=0F172A" alt="GitHub Release" /></a>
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
  <img src="docs/assets/poster-zh.jpg" alt="信息流暖雾桌面工作台、全局快搜与快速采集海报" />
</div>

---

## 核心特性

- **Search-First 统一输入台与桌面工作台**
  采用扁平极简双主题设计（「暖雾」浅色 / 「石墨」深色），应用内图标与桌面浮窗默认使用透明背景，并提供透明 / 墨色 / 蓝色 / 绿色 / 红色 / 白色六种选择；配备五页首次引导（含模型 API 与运行依赖下载配置）。居中统一输入台集成四档开关（`自动` / `搜索` / `信息` / `密码`），支持智能分流、类密码候选优先确认及添加结果 Tips 轻提示；输入即触发 FTS5 全文、向量与实体语义混合召回，按 `Enter` 生成带引用的 Perplexity 风格 AI 推荐与双轨富图文视图，配合左侧历史抽屉、`Alt+Space`（macOS 为 `Option+Space`）全局快速搜索与收入浮窗、键盘导航、卡片右键快捷操作、桌面双面片拖放磁贴与多格式预览模态窗（`inflow-asset://` 缩略图、音视频、PDF——macOS 含 `WKWebView` 回退、3D 快照、文件夹内联展开与密码按需解密）。

- **全局快速采集（默认开启）**
  三大跨平台采集通道开箱即用，并在「设置 → 采集与集成」提供独立开关与自定义：
  - **全局划词浮窗**：选中文本即在光标附近弹出非激活胶囊（「添加为信息 / 添加网页」，支持「仅本地保存」与「在此应用中禁用」），内置终端黑名单与密码输入框避让，全文仅暂存本地内存，并支持 `Alt+Shift+S`（macOS 为 `Option+Shift+S`）热键触发。
  - **零构建 MV3 浏览器剪藏扩展**：提供 Chromium 与 Firefox 扩展包（[`extensions/browser-clipper/`](extensions/browser-clipper/README.md)），支持右键图片、选中文字与当前网页一键收入，携带浏览器 `Cookie` / `Referer` 抓取并通过画布将 AVIF / SVG 自动光栅化为 PNG；经隐藏命令 `inflow native-host` 与桌面端 `IFW1` 回环 IPC 通信，桌面端离线时直接经 `IwCore` 写入本地库而不启动后台 worker。
  - **系统右键上下文菜单**：在资源管理器选中单个/多个文件、目录或目录空白处（Windows，附 NSIS / WiX 卸载清理），以及 macOS `NSServices` 服务与可选 Finder `.workflow` 快速操作（内置 `/Volumes/` 与 `/AppTranslocation/` 防护）中一键「添加到信息流」。

- **全格式本地解析、网页抓取与纯 Rust 3D 快照**
  原生支持文本 / Markdown / JSON / HTML、PDF（文本层 + Windows OCR / macOS Apple Vision OCR）、Office（DOCX / XLSX / PPTX）、图片 OCR 与音视频 ASR（`whisper-cli` + `ffmpeg`，macOS 发布包内置静态 Metal 编译的 `whisper-cli`）；支持自动链接识别与受 SSRF / DNS 重绑定防护的网页抓取（含可选 DeepSeek 联网抓取配置）；内置纯 Safe Rust 解析器与 2× SSAA CPU 软件光栅化渲染管线，零外部依赖生成 `.fbx` / `.glb` / `.gltf` / `.obj` / `.stl` / `.3mf` 棚拍预览快照。

- **混合 RAG、流水线与持久记忆**
  支持内置 ONNX 本地嵌入（`bge-small-zh-v1.5` / `bge-m3` / `all-MiniLM-L6-v2`；**Windows 支持可选 DirectML GPU 加速，macOS 及回退使用 CPU**）、离线哈希回退及 Ollama / OpenAI 兼容模型（支持分提供商配置思考强度）。持久化任务队列驱动五阶段流水线（语义分类 → 动态关联 → 叙事归纳 → 实体向量索引 → 文件夹语义解读，支持阶段检查点续跑与严格 Schema 校验），并结合用户可控的持久记忆系统。

- **感知电源状态的实时文件监控**
  基于 `notify` 原生后端（Windows `ReadDirectoryChangesW` / macOS `FSEvents`，保留 macOS 大小写敏感并自动过滤系统噪点与包目录）实现低开销监控，支持句柄合并与防抖、Windows OneDrive 占位符防误水合、Win32 EcoQoS / macOS `IOKit` 原生电源事件与 AC / 电池 / 省电多档调度；采用非破坏性同步策略，外部文件删除或移走仅将条目标记为 `missing`，绝不销毁已沉淀信息。

- **应用内自动更新**
  内置 `inflow-updater` 引擎对接 GitHub Releases，采用 Ed25519 离线签名验证 `update-manifest.json` 并校验产物 SHA-256，支持 `stable` / `prerelease` 双渠道切换，覆盖 Windows NSIS / MSI / 便携版（`inflow-win64`）与 macOS `arm64` `.app.tar.gz` 原子替换及失败回滚。

- **可脚本化 CLI 与最小权限 MCP 服务**
  单一 `inflow` 二进制提供稳定的 `--json` 信封与退出码（`0–5`）、供浏览器扩展使用的隐藏子命令 `inflow native-host`，并内置 `stdio` MCP 服务（19 个工具：15 个信息工具 + 4 个只读记忆工具）；默认以只读模式启动，提问、写入、LLM 与记忆读取权限均需显式开关授予。

- **本地优先的隐私与安全边界**
  SQLite WAL 与 SHA-256 内容寻址对象库落盘于受严格权限保护的数据目录（Windows 当前用户 + `SYSTEM` ACL / macOS POSIX `0700` 目录与 `0600` 文件）；模型密钥与密码保险箱条目通过 Windows DPAPI（`CurrentUser`）或 macOS 登录钥匙串 KEK + `ring` AES-256-GCM 信封加密封存，`private` 条目与原始密码明文永不离开本机。

- **全端多语言支持（简体中文 / English）**
  首批支持简体中文（`zh-CN`）与英文（`en`），默认「跟随系统」（任意中文 `zh-*` 归入简体中文，其余回退英文）。在「设置 → 常规」（及首次引导欢迎页）提供本机界面语言热切换，四窗口桌面 UI、托盘/菜单/选择器/右键、MV3 浏览器扩展（`_locales`）、Windows NSIS 安装包 / macOS `.lproj`、以及 `inflow` CLI（`--lang` / `INFOWORLD_LANG`）全面本地化；AI 生成语言可按信息库独立配置为「跟随内容语言 / 跟随界面语言 / 简体中文 / English」。

---

## 架构概览

桌面端、CLI（含 `native-host`）与 MCP 共享同一个进程内用例门面 `IwCore`（`crates/inflow-core`），所有业务规则、权限校验、事务索引与任务编排均收口于 Rust 核心；前端类型由 `crates/inflow-core/src/dto.rs` 通过 `ts-rs` 确定性生成，保证跨端契约单一可信。

```mermaid
flowchart LR
  Desktop["桌面端 (Tauri 2 + React)"] --> Core
  BrowserExt["浏览器扩展 (MV3)"] -. "native-host / IFW1" .-> CLI
  CLI["CLI (inflow)"] --> Core
  MCP["MCP Server (rmcp stdio)"] --> Core
  Core["inflow-core (进程内 Rust 核心)"]
  Core --> Store["SQLite WAL + FTS5 & 对象库"]
  Core --> Vault["DPAPI / Keychain 保险箱 (secrets.json)"]
  Core --> Engine["解析 · 3D 快照 · 监控 · 任务 · 流水线 · 更新"]
  Core --> AI["混合 RAG & Agent (ONNX / Ollama / OpenAI)"]
```

---

## 快速开始

### 下载与安装（推荐）

可直接在 [GitHub Releases](https://github.com/belowthetree/inflow/releases) 下载对应平台的预构建产物（构建细节见 [发布日志](CHANGELOG.md)）：

- **Windows x64**：NSIS 安装包（`inflow_<version>_x64-setup.exe`）、MSI 安装包（`inflow_<version>_x64_en-US.msi`）或便携压缩包（`inflow_<version>_x64_portable.zip`）。
- **macOS Apple Silicon (`arm64`)**：磁盘映像（`inflow_<version>_aarch64.dmg`）或应用归档（`inflow_<version>_aarch64.app.tar.gz`，亦用于应用内自动更新）。
- **浏览器剪藏扩展**：`inflow-browser-clipper-<version>-chromium.zip` 与 `inflow-browser-clipper-<version>-firefox.zip`，安装步骤见 [`extensions/browser-clipper/README.md`](extensions/browser-clipper/README.md)。
- **更新清单与签名**：`update-manifest.json` 与 `update-manifest.json.sig`。

> [!NOTE]
> - **Windows**：安装包与便携版当前未做代码签名，首次运行如遇 SmartScreen 提示「未知发布者」，可点击 **更多信息 → 仍要运行** 或使用便携包解压运行。
> - **macOS（Apple Silicon · macOS 14+）**：应用当前使用 ad-hoc 签名且未公证，首次打开如遇「无法验证开发者」或「已损坏」提示，请在「系统设置 → 隐私与安全性」点击 **仍要打开**，或在拖入「应用程序」后执行 `xattr -dr com.apple.quarantine /Applications/inflow.app`。

### 源码构建环境要求

- **操作系统**：Windows 10 / 11 (x64) 或 macOS 14+ (Apple Silicon / `arm64`)
- **Node.js**：`20.19+`
- **Rust**：`stable`（Windows 需 MSVC 与 C++ 生成工具；macOS 需 Xcode Command Line Tools 与 `aarch64-apple-darwin` 目标）

> Windows 下工具链查找不会修改系统 `PATH`：优先使用 `PATH` 中的 `cargo`，或自动识别 `INFOWORLD_TOOLCHAIN` 环境变量 / 仓库同级目录 `..\InfoWorld-toolchain` 下的独立工具链。

### Windows 常用入口（推荐）

仓库根目录的 `run.bat` 与 `build.bat` 封装了日常开发、检查与打包流程：

| 命令 | 说明 |
| --- | --- |
| `run.bat` / `run.bat app` | 快速启动 Tauri 桌面（复用最新 debug 核心；源码变更或缺失时自动执行开发构建） |
| `run.bat dev` | 完整 Tauri 开发模式（`npm run tauri:dev`，实时监听 Rust 源码变化） |
| `run.bat browser` | 浏览器内存 Mock 预览（`http://127.0.0.1:1420`，浮窗 `/floating.html`，快搜 `/quick-search.html`，数据不持久化） |
| `run.bat check` | 运行全量门禁：Rust workspace（fmt / clippy / test）+ 桌面 `desktop/src-tauri`（fmt / clippy / test）+ i18n 静态守卫与浏览器扩展测试 + 前端 `npm test` 与 `typecheck` |
| `run.bat build` | 暂存原生资源并执行 `npm run tauri:build`，构建 NSIS / MSI 安装包 |
| `build.bat` / `build.bat full` | 构建 NSIS + MSI 安装包并生成便携 zip（设置 `NO_OPEN=1` 可禁止完成后打开目录） |
| `build.bat installer` | 仅构建 NSIS 与 MSI 安装包 |
| `build.bat portable` | 不重新编译，仅使用现有 release 产物重打便携 zip |

### macOS 常用入口（推荐）

仓库根目录的 `run.sh`（终端）与 `run.command`（Finder 双击）封装了与 Windows `run.bat` 对齐的日常开发、检查与打包流程，并自动补齐 Homebrew / Cargo / Node 版本管理器及 `/usr/sbin` 路径：

| 命令 | 说明 |
| --- | --- |
| `./run.sh` / `./run.sh app` 或双击 `run.command` | 快速启动 Tauri 桌面（复用最新 debug 核心；源码变更或缺失时自动执行开发构建） |
| `./run.sh dev` | 完整 Tauri 开发模式（`npm run tauri:dev`，实时监听 Rust 源码变化） |
| `./run.sh browser` | 浏览器内存 Mock 预览（`http://127.0.0.1:1420`，浮窗 `/floating.html`，快搜 `/quick-search.html`，数据不持久化） |
| `./run.sh check` | 运行全量门禁：`scripts/check.sh`（自动创建隔离临时钥匙串，含 Rust workspace + `desktop/src-tauri` + i18n 静态守卫与扩展测试）+ 前端 `npm test` 与 `typecheck` |
| `./run.sh build` | 暂存原生资源并执行 `npm run tauri:build`，构建 macOS `.app` 与 `.dmg`（需先准备 `libpdfium.dylib` 与静态 `whisper-cli`） |

```bash
# 如需仅运行 Rust 门禁或单独构建 .app，也可直接执行：
bash ./scripts/check.sh
node scripts/prepare-tauri-bundle.mjs
cd desktop && npm run tauri build -- --bundles app
```

<details>
<summary>手动命令、TS 类型导出与双平台 Release 原生依赖说明</summary>

#### 手动运行检查与构建（Windows PowerShell）

```powershell
# 可选：若使用独立工具链目录（未加入全局 PATH）
$toolchain = (Resolve-Path '..\InfoWorld-toolchain').Path
$env:CARGO_HOME = "$toolchain\cargo"
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"

# 1. 全仓、桌面 Rust、i18n 与扩展门禁（rustfmt + clippy -D warnings + cargo test + check-i18n + extension tests）
cmd /c scripts\check.cmd

# 2. 前端检查（类型、测试、i18n 静态守卫与生产构建）
cd desktop
npm install
npm test
npm run typecheck
npm run check:i18n
npm run build
```

#### 重新生成前端 TypeScript 类型

所有桌面端 DTO 均由 `crates/inflow-core/src/dto.rs` 通过 `ts-rs` 导出至 `desktop/src/bridge/generated/`（禁止手改）：

```powershell
cargo run -p inflow-core --bin export
```

#### 原生打包依赖（`whisper-cli` 与 PDFium）

GitHub Actions [`release.yml`](.github/workflows/release.yml) 会在发布构建时自动拉取并校验固定版本的 PDFium（PyPI `pypdfium2 5.15.2` 并校验 SHA-256）以及从源码静态编译 `whisper.cpp v1.9.6`。本地完整打包时：

- **Windows 音频/视频 ASR**：Tauri `externalBin` 需要单文件静态链接的 `whisper-cli.exe`，请编译并放置于 `desktop\src-tauri\binaries\whisper-cli-x86_64-pc-windows-msvc.exe`（或通过 `INFOWORLD_WHISPER_CLI` 指定路径）：

  ```bat
  cmake -S whisper.cpp -B build -G "NMake Makefiles" -DCMAKE_BUILD_TYPE=Release ^
    -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF
  cmake --build build --target whisper-cli
  ```

- **macOS 音频/视频 ASR**：`prepare-tauri-bundle.mjs` 需要静态 Metal 内嵌着色器编译的 `desktop/src-tauri/binaries/whisper-cli-aarch64-apple-darwin`（`-DBUILD_SHARED_LIBS=OFF -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_ACCELERATE=ON -DGGML_OPENMP=OFF`），且不得携带 `/opt/homebrew` 或 `/usr/local` 绝对动态库依赖。
- **PDF 解析与渲染**：开发期依赖 Windows `pdfium.dll` / macOS `libpdfium.dylib`（位于应用同目录或通过 `IW_PDFIUM_DLL` 指定完整路径）。

</details>

---

## CLI 与 MCP

源码目录下可通过 `cargo run -p inflow-cli -- ...` 直接调用（安装版直接使用 `inflow`）：

```powershell
# 收入文本、本地文件与 URL（add-url 仅保存元数据，不主动抓取网页）
cargo run -p inflow-cli -- add-text "Q4 预算已由财务审批确认" --title "会议纪要"
cargo run -p inflow-cli -- add "C:\path\to\example.pdf"
cargo run -p inflow-cli -- add-url "https://example.com/spec" --title "参考规范"

# 混合检索、带引用问答与实体语义检索
cargo run -p inflow-cli -- search "预算 确认" --mode hybrid --limit 5
cargo run -p inflow-cli -- ask "预算由谁确认？" --json
cargo run -p inflow-cli -- entities search --query "项目复盘" --kind narrative

# 任务队列与持久记忆状态（支持全局 `--lang system|zh-CN|en`）
cargo run -p inflow-cli -- jobs
cargo run -p inflow-cli -- process --lang en
cargo run -p inflow-cli -- memory status
```

此外，浏览器剪藏扩展通过 Native Messaging 自动调用隐藏子命令 `inflow native-host` 完成图文与网页入库，无需手动执行。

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
| `INFOWORLD_HOME` | 覆盖默认根位置（Windows 默认 `%USERPROFILE%\.inflow`，macOS 默认 `~/.inflow`） |
| `INFOWORLD_TOOLCHAIN` | Windows 下指定独立 Rust 工具链根目录（包含 `cargo\bin\cargo.exe`） |
| `INFOWORLD_MCP_ALLOW_WRITE` | 等价于 `--allow-write`（值为 `1` / `true` / `yes` / `on`） |
| `INFOWORLD_MCP_ALLOW_ASK` | 等价于 `--allow-ask` |
| `INFOWORLD_MCP_ALLOW_LLM` | 等价于 `--allow-llm` |
| `INFOWORLD_MCP_ALLOW_MEMORY_READ` | 等价于 `--allow-memory-read` |
| `IW_PDFIUM_DLL` | 指定本机 `pdfium.dll`（Windows）或 `libpdfium.dylib`（macOS）的完整路径 |
| `INFOWORLD_WHISPER_CLI` | 指定本机 `whisper-cli` 可执行文件或侧加载二进制路径 |
| `INFOWORLD_FFMPEG` | 指定 `ffmpeg` 可执行文件路径，供非 16 kHz 音视频重采样 |
| `INFOWORLD_KEYCHAIN_PATH` | macOS 测试/CI 模式下指定隔离钥匙串文件路径（`scripts/check.sh` 会自动配置） |
| `INFOWORLD_LANG` | 覆盖 CLI 与桌面端系统语言探测（`system` / `zh-CN` / `en`） |

---

## 隐私与数据存储

- **数据目录与解析优先级**：默认存储于 `%USERPROFILE%\.inflow`（Windows）或 `~/.inflow`（macOS），包含 `infoworld.db`、内容寻址 `objects/`、加密 `secrets.json` 与按需下载的 `models/`，并按平台施加严格访问权限（Windows 当前用户 + `SYSTEM` ACL；macOS POSIX `0700` 目录与 `0600` 文件）。目录解析顺序为：`--data-dir` → `INFOWORLD_DATA_DIR` → 默认根目录下的 `bootstrap.json` → `INFOWORLD_HOME` 或默认用户目录。
- **分级云端策略（`cloud_policy`）**：普通条目默认标记为 `cloud_allowed` 以支持语义流水线，收入时或详情页中可随时在桌面、全局划词胶囊、CLI（`--cloud-policy local_only`）或 MCP 中切换为仅本地处理；`security_level=private` 条目强制锁定为 `local_only` 且不可被放宽。
- **密钥零泄露设计**：模型提供商 API Key 与密码保险箱条目均经 Windows DPAPI（`CurrentUser`）或 macOS 登录钥匙串 KEK + `ring` AES-256-GCM 加密封存并由只写接口托管；原始密码明文绝不写入文档索引、向量库、提示词、日志或网络请求，仅在受控详情模态窗按需解密展示。
- **安全切换数据位置**：在桌面「设置 → 数据存储」中切换目录仅校验可写性并更新 `bootstrap.json`（重启生效），绝不自动覆盖、迁移或删除原有数据；当 CLI 或环境变量覆盖数据目录时，界面会锁定修改以防误操作。

---

## 项目结构

```text
crates/
  inflow-domain/     # 领域枚举、ID、稳定错误码、上限校验与脱敏原语
  inflow-storage/    # SQLite WAL / FTS5 / 向量表、对象库、DPAPI / Keychain 保险箱与平台 ACL
  inflow-core/       # 唯一应用用例门面 IwCore、监控与节能引擎、IFW1 回环入口与 ts-rs DTO 导出
  inflow-jobs/       # 持久化任务队列、租约心跳、进程锁与 WorkerPool
  inflow-pipeline/   # 五阶段可扩展流水线（分类 / 关联 / 叙事 / 实体索引 / 文件夹解读）
  inflow-parsing/    # 多格式文档解析、Windows / Apple Vision OCR、whisper ASR 与纯 Rust 3D 快照
  inflow-rag/        # 内置 ONNX / 哈希 / 远端 Embedding、RRF 混合检索与问答服务
  inflow-agent/      # 工具注册与风险策略、有界工具调用循环、流式事件与会话历史
  inflow-memory/     # 持久记忆、行为信号采集、需求加权、候选偏好与快照维护
  inflow-updater/    # 基于 GitHub Releases 的 Ed25519 签名验证与跨平台应用更新引擎
  inflow-cli/        # inflow 可执行文件：CLI 子命令、native-host 宿主与 rmcp stdio MCP 服务
  inflow-testkit/    # 隔离测试库与集成测试辅助原语
desktop/             # Tauri 2 + React 19 + TypeScript 桌面壳（src-tauri 独立 workspace）
  src/bridge/generated/  # inflow-core 自动生成的 TypeScript 契约类型
extensions/
  browser-clipper/   # 零构建 MV3 浏览器剪藏扩展（Chromium / Firefox）与协议单测
.github/workflows/   # GitHub Actions 双平台 CI 与多平台发布流水线（release.yml / ci.yml）
docs/                # 模块文档、桌面跨端契约、设计方案与宣传海报资源
scripts/             # Rust 门禁脚本（check.*）、跨平台打包准备、便携打包与海报渲染工具
CHANGELOG.md         # 版本发布说明与自动化更新提取源
run.bat              # Windows 统一开发入口（app / dev / browser / check / build）
run.sh / run.command # macOS 统一开发入口（终端执行 run.sh，Finder 双击 run.command）
build.bat            # Windows 统一打包入口（full / installer / portable）
```

---

## 文档与当前状态

| 文档 | 内容 |
| --- | --- |
| [`docs/README.md`](docs/README.md) | 文档总索引、模块划分与维护规范 |
| [`docs/desktop-contract.md`](docs/desktop-contract.md) | Tauri 桌面跨层契约、`inflow-asset://` 协议与 DTO 边界 |
| [`docs/ui-design-spec.md`](docs/ui-design-spec.md) | 桌面界面视觉规范（「暖雾」浅色 / 「石墨」深色） |
| [`docs/quick-capture-design.md`](docs/quick-capture-design.md) | 全局快速采集方案（划词、浏览器剪藏扩展与系统右键上下文） |
| [`docs/i18n-design.md`](docs/i18n-design.md) | 全端多语言支持（i18n）设计方案与双平台验收矩阵 |
| [`docs/updater-design.md`](docs/updater-design.md) | 应用内自动更新设计（Ed25519 离线签名、双渠道清单与回滚） |
| [`docs/modules/rust-cli.md`](docs/modules/rust-cli.md) | `inflow` CLI 命令集与 MCP 权限 / 工具矩阵 |
| [`docs/modules/desktop-ui.md`](docs/modules/desktop-ui.md) | 桌面工作台页面、交互状态与前端架构说明 |
| [`extensions/browser-clipper/README.md`](extensions/browser-clipper/README.md) | Chromium 与 Firefox 剪藏扩展安装及 Native Messaging 说明 |
| [`CHANGELOG.md`](CHANGELOG.md) | 各版本更新记录（发布流水线自动提取生成 Release Notes） |

> [!NOTE]
> **项目当前状态（Pre-1.0 · Windows x64 & macOS Apple Silicon arm64）**
> 本项目仍处于积极演进期：已接入 GitHub Actions 双平台 CI 与自动发布流水线（自动嵌入校验后的 PDFium 与静态编译 `whisper-cli`，并签发多平台更新清单），但 Windows 安装包与 macOS 应用包均未做付费代码签名 / Apple 公证；本地 ONNX 嵌入模型与 Whisper 语音模型在首次使用时按需下载，部分桌面原生交互与真机实测场景仍在持续验收中，详见 [`docs/desktop-contract.md`](docs/desktop-contract.md) 与 [`CHANGELOG.md`](CHANGELOG.md)。

---

## 许可证

本项目以 [MIT + NO CLAUDE License (MITNC-1.0)](LICENSE) 发布，SPDX 标识为 `LicenseRef-MITNC-1.0`。
