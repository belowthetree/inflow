# InfoWorld 信息管家

Windows 优先、本地优先的信息管家。当前仓库包含第一个可运行核心切片：本地信息库、对象存储、全文检索、可恢复解析任务、CLI、MCP，以及桌面界面基础工程。

详细设计见 [`docs/information-butler-design.md`](docs/information-butler-design.md)，实施顺序见 [`docs/implementation-plan.md`](docs/implementation-plan.md)。审查记录见[第一轮](docs/implementation-review.md)和[第二轮](docs/implementation-review-round2.md)。

## 当前可用能力

- 文本、HTTP(S) URL、本地文件收入；URL 本轮只保存元数据，不联网抓取。
- `managed` 文件进入 SHA-256 内容寻址对象库并物理去重；`reference` 保留原路径。
- SQLite 事务、WAL、外键、修订记录和 FTS5/LIKE 安全全文搜索。
- UTF-8 文本、Markdown、JSON 后台解析；未知格式保留原文并记录可诊断错误。
- 持久化任务队列：幂等、重试、取消、租约恢复及崩溃后文档去重。
- 单实例常驻核心：Windows 命名管道 JSON-RPC、令牌鉴权和后台 Worker 自动处理。
- CLI 收入、查询、任务处理及稳定 JSON 输出；核心运行时会自动复用 IPC，避免第二写入者。
- MCP stdio 的 `info_search`、`info_get`、`info_capture`；写权限默认关闭。
- React 主窗口和悬浮球界面；浏览器预览使用明确标识的内存 Mock，Tauri/Rust 真实核心桥接代码已落地。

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

Tauri 原生运行还需要 Rust/Cargo 和 Windows 构建工具：

```powershell
npm run tauri:dev
```

当前环境没有 Rust/Cargo，因此原生编译、透明悬浮窗、窗口权限和安装包尚未验证。Tauri 数据命令及 Rust 命名管道客户端已实现，但尚未完成 Rust 编译和桌面端到端验收；开发 sidecar 配置见 `desktop/README.md`。

## 代码结构

```text
src/infoworld/
  domain/       # 领域模型、枚举、错误和校验
  storage/      # SQLite、FTS、Repository、对象库
  services/     # InfoService 应用服务及任务边界
  jobs/         # 持久化任务队列与 Worker
  parsing/      # 解析器契约、注册表和内置解析器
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

- 桌面真实桥接及生产 sidecar 尚未完成 Rust 编译、原生端到端验证和打包。
- 尚未实现长任务心跳、多 Worker 资源编排；运行目录 ACL 强化和 sidecar 签名仍待发布前完成。
- 尚未实现向量 RAG、LLM/Agent 对话、PDF/Office/OCR/ASR。
- 尚未实现计划/流程/行程视图、保险库、备份和 Windows 右键菜单。
- 解析输入默认限制 5 MiB、规范文本限制 1,000,000 字符。
- 对象库在数据库事务失败时可能留下无引用内容对象，后续需要 GC。
