# InfoWorld 信息管家

Windows 优先、本地优先的信息管家。当前仓库包含第一个可运行核心切片：本地信息库、对象存储、全文检索、可恢复解析任务、CLI、MCP，以及桌面界面基础工程。

详细设计见 [`docs/information-butler-design.md`](docs/information-butler-design.md)，实施顺序见 [`docs/implementation-plan.md`](docs/implementation-plan.md)。审查记录见[第一轮](docs/implementation-review.md)、[第二轮](docs/implementation-review-round2.md)、[第三轮](docs/implementation-review-round3.md)、[第四轮](docs/implementation-review-round4.md)和[第五轮](docs/implementation-review-round5.md)。

## 当前可用能力

- 文本、HTTP(S) URL、本地文件收入；URL 本轮只保存元数据，不联网抓取。
- `managed` 文件进入 SHA-256 内容寻址对象库并物理去重；`reference` 保留原路径。
- SQLite 事务、WAL、外键、修订记录和 FTS5/LIKE 安全全文搜索。
- UTF-8 文本、Markdown、JSON、HTML 与 PDF、Word（DOCX）、Excel（XLSX）、PowerPoint（PPTX）后台解析；页数、行数、单元格和压缩包展开量均有上限。未知格式保留原文并记录可诊断错误。
- 图片 OCR 与扫描版 PDF OCR：默认使用 **Windows 自带 OCR**（无需安装 Tesseract）；也可在设置中指定 Tesseract 路径。音频/视频转写适配 `faster-whisper` 或 `whisper` / `whisper-cli`。未安装引擎时保留原文并给出稳定依赖错误，不把空文本当成解析成功。
- 桌面“解析设置”可切换 OCR/ASR 引擎、填写 Tesseract/whisper 路径与模型、指定 Windows OCR 语言标签，并实时显示引擎可用性；设置持久化在本地核心。
- 结构化分块、自动分类（类别 + 标签）和索引代际：分块与 FTS 行绑定索引代际，分块算法版本变化时自动重建，旧代际只保留一代用于回滚；搜索只读取活动代际。
- 持久化任务队列：幂等、重试、取消、租约恢复及崩溃后文档去重；任务中心展示进度、尝试次数、失败原因，并支持取消与重试。
- 单实例常驻核心：Windows 命名管道 JSON-RPC、令牌鉴权和后台 Worker 自动处理。
- 运行目录自动强化为仅当前用户与 SYSTEM 可访问；无法限制权限时核心拒绝发布令牌。
- 列表与搜索使用核心聚合只读 DTO，一次 IPC 请求返回条目及其来源、资产和文档。
- CLI 收入、查询、任务处理及稳定 JSON 输出；核心运行时会自动复用 IPC，避免第二写入者。
- MCP stdio 的 `info_search`、`info_get`、`info_capture`；写权限默认关闭。
- React 主窗口和悬浮球界面；浏览器预览使用明确标识的内存 Mock，Tauri/Rust 真实核心桥接代码已落地。
- 桌面端支持把 PDF、DOCX、XLSX、PPTX、HTML 等文件直接拖入窗口收入，文件进入对象库后由后台 Worker 解析；主窗口也提供 Windows 原生多选文件选择器。
- 悬浮球接受文件拖放：拖到球体上松手即收入，不打断当前主窗口操作。
- Rust 客户端已完成编译、单元测试和真实 Python 核心的端到端往返；桌面退出会先请求自有核心按序停止。

## Windows 一键启动

在资源管理器中双击仓库根目录的 `run.bat`，即可启动真实桌面应用（自动准备 Python 环境、启动 Vite 与 Tauri，并让桌面端拉起 Python 核心）：

| 命令 | 作用 |
| --- | --- |
| `run.bat` / `run.bat app` | 启动 Tauri 桌面应用（默认） |
| `run.bat check` | 检查 Python / Node / Rust 环境后退出，不启动界面 |
| `run.bat browser` | 浏览器 Mock 预览（内存数据，刷新后丢失） |
| `run.bat core` | 前台启动常驻核心，供 CLI / MCP / 桌面复用 |
| `run.bat help` | 显示帮助 |

脚本行为：

- 缺少 `.venv` 时自动创建，缺少 `infoworld.exe` 时自动执行 `pip install -e ".[dev]"`；
- 缺少 `desktop/node_modules` 时自动执行 `npm install`；
- 优先使用 PATH 中的 `cargo`；否则尝试 `INFOWORLD_TOOLCHAIN` 或仓库旁的 `..\InfoWorld-toolchain`，并只在本次进程中设置 `CARGO_HOME` / `RUSTUP_HOME`，不修改系统 PATH；
- 设置 `INFOWORLD_CORE_EXECUTABLE` 指向 `.venv\Scripts\infoworld.exe`；`INFOWORLD_DATA_DIR` 默认 `%LOCALAPPDATA%\InfoWorld\data`，已设置时不覆盖；
- 桌面应用退出后脚本结束；首次运行需要编译 Rust，可能需要几分钟。

## Python 核心与 CLI

要求 Python 3.11+。依赖只安装到项目虚拟环境：

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e '.[dev]'
.\.venv\Scripts\python.exe -m pytest -q
```

以下示例将数据限制在项目下的 `data/`（已被 `.gitignore` 排除）：

```powershell
$env:INFOWORLD_DATA_DIR = "$PWD\data"

.\.venv\Scripts\infoworld.exe add-text "第一条本地笔记" --title "示例"
.\.venv\Scripts\infoworld.exe add "E:\资料\example.txt"
.\.venv\Scripts\infoworld.exe jobs
.\.venv\Scripts\infoworld.exe process
.\.venv\Scripts\infoworld.exe search "本地"
.\.venv\Scripts\infoworld.exe list --json
```

`process` 在未运行核心时执行一次显式前台 Worker pass；核心运行时只提示由常驻核心自动管理。文件通过 `ApplicationAPI` 收入时，条目与解析任务在同一数据库事务中提交。

启动常驻核心后，普通 CLI 和 MCP 会通过 `runtime/core.json` 发现并复用核心，不再自行打开数据库；连接文件存在但核心不可达时会明确报错，而不是绕过核心：

```powershell
# 终端 1：前台运行核心
.\.venv\Scripts\infoworld.exe core serve

# 终端 2：查询和停止
.\.venv\Scripts\infoworld.exe core status
.\.venv\Scripts\infoworld.exe core stop --yes
```

### MCP

默认只读：

```powershell
.\.venv\Scripts\infoworld.exe mcp serve --stdio
```

显式允许文本/URL 写入：

```powershell
.\.venv\Scripts\infoworld.exe mcp serve --stdio --allow-write
```

MCP 不开放文件路径收入、任意 SQL、Shell、删除或秘密读取。`INFOWORLD_DATA_DIR` 可指定数据目录，`INFOWORLD_MCP_ALLOW_WRITE=1` 可代替 `--allow-write`。

## 桌面基础工程

要求 Node.js 20.19+：

```powershell
cd desktop
npm install
npm run dev
npm test
npm run build
```

浏览器开发服务器位于 `http://127.0.0.1:1420`，悬浮球预览为 `/floating.html`。此模式使用内存 Mock，刷新后数据丢失，界面会明确提示。

Tauri 原生运行还需要 Rust/Cargo 和 Windows 构建工具。本轮在仓库外的独立目录安装了 Rust 1.100.0（使用 MSVC 14.44 / Windows SDK 10.0.26100），不修改系统 PATH：

```powershell
$toolchain = '<仓库外的工具链目录>'
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:CARGO_HOME = "$toolchain\cargo"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"

cd desktop
npm run tauri:dev   # 或进入 src-tauri 执行 cargo check / cargo test / cargo build
```

原生验证结果：`cargo check --all-targets`、`cargo test`（14 项通过，1 项 ignored 原生往返）、`cargo build` 通过；真实 Rust 客户端到 Python 核心的收入、搜索、详情、HTML 文件收入与后台解析、优雅停止往返测试通过（`cargo test -- --ignored sidecar_round_trip`，需设置 `INFOWORLD_CORE_EXECUTABLE`）。Python 全量测试 362 项通过，桌面 Vitest 10 个文件 / 46 项通过。

Tauri 应用已能启动主窗口与悬浮球，并在首个列表请求时拉起 Python sidecar；**窗口交互和退出生命周期仍需在可见桌面会话中人工验收**。开发 sidecar 配置和验证步骤见 `desktop/README.md`。

## 代码结构

```text
src/infoworld/
  domain/       # 领域模型、枚举、错误和校验
  storage/      # SQLite、FTS、Repository、对象库
  services/     # InfoService 应用服务及任务边界
  jobs/         # 持久化任务队列与 Worker
  parsing/      # 解析器契约、注册表、分块、OCR/ASR 适配，文本/Markdown/JSON/HTML/PDF/Office 解析
  api/          # JSON 安全 ApplicationAPI
  ipc/          # 命名管道、JSON-RPC、Python/远程应用客户端
  runtime/      # 单实例、连接发现、常驻核心与 Worker 调度
  cli.py        # 命令行适配器
  mcp_server.py # MCP 权限策略、工具和 stdio
desktop/        # Tauri 2 + React + TypeScript
tests/          # 核心及跨层集成测试
docs/           # 设计、计划和审查记录
```

## 当前边界

- Tauri 窗口交互与退出生命周期尚未人工验收；生产 sidecar 打包、签名和安装包未完成。
- 强制退出或崩溃时尚未用 Job Object 兜底清理子进程；Rust 阻塞 I/O 超时后的线程取消仍待实现。
- 尚未实现长任务心跳、多 Worker 资源编排。
- OCR 默认使用 Windows 自带 OCR，需要系统安装对应 OCR 语言包（中文系统通常已具备）；可选用 Tesseract（`INFOWORLD_TESSERACT` 或设置中的路径）。ASR 模型体积较大，不随安装包内置，需要在设置中指向 `faster-whisper`、whisper / whisper-cli 及其模型。未安装时任务会以稳定依赖错误失败，不会丢弃原文件。
- Windows OCR 的语言识别质量依系统语言包而定；扫描 PDF OCR 最多处理 20 页/次，文本层 PDF 仍支持 500 页。
- 尚未实现向量 RAG 和 LLM/Agent 对话、计划/流程/行程视图、保险库和备份。
- PDF/Office 文本抽取之外，图片 OCR 和扫描 PDF OCR 已可用；图表仍不转数据。- 解析输入默认限制 5 MiB、规范文本限制 1,000,000 字符；PDF 最多 500 页（OCR 最多 20 页/次）、Excel 每表最多 5000 行、Office 包解压上限 128 MiB。
- 索引重建在打开数据库时同步执行；超大资料库未来需要后台重建与进度展示。
- 对象库在数据库事务失败时可能留下无引用内容对象，后续需要 GC。
