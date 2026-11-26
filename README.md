# InfoWorld 信息管家

Windows 优先、本地优先的信息管家。当前仓库包含第一个可运行核心切片：本地信息库、对象存储、全文检索、可恢复解析任务、CLI、MCP，以及桌面界面基础工程。

详细设计见 [`docs/information-butler-design.md`](docs/information-butler-design.md)，实施顺序见 [`docs/implementation-plan.md`](docs/implementation-plan.md)，本轮审查见 [`docs/implementation-review.md`](docs/implementation-review.md)。

## 当前可用能力

- 文本、HTTP(S) URL、本地文件收入；URL 本轮只保存元数据，不联网抓取。
- `managed` 文件进入 SHA-256 内容寻址对象库并物理去重；`reference` 保留原路径。
- SQLite 事务、WAL、外键、修订记录和 FTS5/LIKE 安全全文搜索。
- UTF-8 文本、Markdown、JSON 后台解析；未知格式保留原文并记录可诊断错误。
- 持久化任务队列：幂等、重试、取消、租约恢复及崩溃后文档去重。
- CLI 收入、查询、任务处理及稳定 JSON 输出。
- MCP stdio 的 `info_search`、`info_get`、`info_capture`；写权限默认关闭。
- React 主窗口和悬浮球界面；浏览器预览使用明确标识的内存 Mock。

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

`process` 是一次显式前台 Worker 处理，不代表常驻后台调度已经完成。文件通过 `ApplicationAPI` 收入时，条目与解析任务在同一数据库事务中提交。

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

当前环境没有 Rust/Cargo，因此原生编译、透明悬浮窗、窗口权限和安装包尚未验证。Tauri 数据命令仍是显式占位，尚未连接真实 Python 核心。

## 代码结构

```text
src/infoworld/
  domain/       # 领域模型、枚举、错误和校验
  storage/      # SQLite、FTS、Repository、对象库
  services/     # InfoService 应用服务及任务边界
  jobs/         # 持久化任务队列与 Worker
  parsing/      # 解析器契约、注册表和内置解析器
  api/          # JSON 安全 ApplicationAPI
  cli.py        # 命令行适配器
  mcp_server.py # MCP 权限策略、工具和 stdio
desktop/        # Tauri 2 + React + TypeScript
tests/          # 核心及跨层集成测试
docs/           # 设计、计划和审查记录
```

## 当前边界

- 尚未实现命名单实例核心、命名管道 IPC 和桌面真实持久化桥接。
- 尚未实现自动常驻调度、长任务心跳、多 Worker 资源编排。
- 尚未实现向量 RAG、LLM/Agent 对话、PDF/Office/OCR/ASR。
- 尚未实现计划/流程/行程视图、保险库、备份和 Windows 右键菜单。
- 解析输入默认限制 5 MiB、规范文本限制 1,000,000 字符。
- 对象库在数据库事务失败时可能留下无引用内容对象，后续需要 GC。
