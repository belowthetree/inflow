# InfoWorld 信息管家

Windows 优先、本地优先的信息管家。当前仓库包含 Python 核心的完整功能切片，以及正在替换它的 Rust 核心。**M1.5/M2 起 Tauri 默认使用进程内 Rust 核心**，当前桌面只开放文本收入、列表/搜索与详情；其他 21 个桌面数据命令暂返回 `unsupported_operation`，不会回退 Python sidecar。

详细设计见 [`docs/information-butler-design.md`](docs/information-butler-design.md)，实施顺序见 [`docs/implementation-plan.md`](docs/implementation-plan.md)，RAG/Agent/MCP 切片见 [`docs/rag-agent-mcp-design.md`](docs/rag-agent-mcp-design.md)，本轮界面/提供商/存储设计见 [`docs/ui-provider-storage-redesign.md`](docs/ui-provider-storage-redesign.md)，多提供商模型设置见 [`docs/ui-multi-provider-design.md`](docs/ui-multi-provider-design.md)，流式回答见 [`docs/agent-streaming-design.md`](docs/agent-streaming-design.md)，历史会话见 [`docs/agent-history-design.md`](docs/agent-history-design.md)，模型发现/连接测试细节见 [`docs/ui-model-discovery.md`](docs/ui-model-discovery.md)，持久记忆设计见 [`docs/persistent-memory-design.md`](docs/persistent-memory-design.md)。审查记录见[第一轮](docs/implementation-review.md)、[第二轮](docs/implementation-review-round2.md)、[第三轮](docs/implementation-review-round3.md)、[第四轮](docs/implementation-review-round4.md)、[第五轮](docs/implementation-review-round5.md)、[第六轮](docs/implementation-review-round6.md)和[第七轮](docs/implementation-review-round7.md)；本轮主代理审核见 [`docs/ui-provider-storage-review.md`](docs/ui-provider-storage-review.md)。

文档已按模块拆分：[`docs/README.md`](docs/README.md) 是文档总索引，[`docs/modules/`](docs/modules/) 下每个模块一份当前状态文档（职责、关键文件、当前实现、不变量、已知限制、测试、变更记录），设计文档与审查记录作为历史归档。代码改动后必须同步更新对应模块文档。

## 当前可用能力

> 以下清单包含 Python 核心的既有能力。M1.5 的 Tauri 嵌入式桌面目前只保证文本收入、列表/搜索、详情与重启持久化；文件收入、任务、Agent、模型和设置等桌面能力待 M2–M7 恢复，不能把 Python 能力等同于当前桌面能力。

- 文本、HTTP(S) URL、本地文件收入；URL 本轮只保存元数据，不联网抓取。
- `managed` 文件进入 SHA-256 内容寻址对象库并物理去重；`reference` 保留原路径。
- SQLite 事务、WAL、外键、修订记录和 FTS5/LIKE 安全全文搜索。
- UTF-8 文本、Markdown、JSON、HTML 与 PDF、Word（DOCX）、Excel（XLSX）、PowerPoint（PPTX）后台解析；页数、行数、单元格和压缩包展开量均有上限。未知格式保留原文并记录可诊断错误。
- 图片 OCR 与扫描版 PDF OCR：默认使用 **Windows 自带 OCR**（无需安装 Tesseract）；也可在设置中指定 Tesseract 路径。音频/视频转写适配 `faster-whisper` 或 `whisper` / `whisper-cli`。未安装引擎时保留原文并给出稳定依赖错误，不把空文本当成解析成功。
- 桌面“解析设置”可切换 OCR/ASR 引擎、填写 Tesseract/whisper 路径与模型、指定 Windows OCR 语言标签，并实时显示引擎可用性；设置持久化在本地核心。
- 结构化分块、自动分类（类别 + 独立格式 + 关键词标签）和索引代际：分块与 FTS 行绑定索引代际，分块算法版本变化时自动重建，旧代际只保留一代用于回滚；搜索只读取活动代际。
- 持久化任务队列：幂等、重试、取消、租约恢复及崩溃后文档去重；任务中心展示进度、尝试次数、失败原因，并支持取消与重试。
- 单实例常驻核心：Windows 命名管道 JSON-RPC、令牌鉴权和后台 Worker 自动处理。
- 运行目录自动强化为仅当前用户与 SYSTEM 可访问；无法限制权限时核心拒绝发布令牌。
- 列表与搜索使用核心聚合只读 DTO，一次 IPC 请求返回条目及其来源、资产和文档。
- CLI 收入、查询、任务处理及稳定 JSON 输出；核心运行时会自动复用 IPC，避免第二写入者。
- MCP stdio 的 `info_search`（混合召回）、`info_ask`、`info_get`、`info_job_status`、`info_update`、`info_capture`；读、问、写权限分别显式开关。
- **向量检索**：可插拔 Embedding；默认离线本地哈希实现（CJK 单字 + 二元组特征，无需下载模型），可选 OpenAI 兼容或本地 Ollama HTTP 实现。向量与分块索引代际绑定，逐文档增量更新、整库影子重建、保留上一代回滚，模型/维度变化自动切换新代际。
- **混合召回**：FTS5 BM25 与向量近邻并行召回，RRF 融合；统一按类型、类别、标签、更新时间、安全级别预过滤；同一文档只保留最佳命中；向量不可用时如实返回 `degraded` 原因，而不是误报“没有信息”。
- **本地 RAG 问答**：默认可离线抽取式回答（只引用检索到的原句并附编号引用，不编造）；配置 LLM 后可用 OpenAI 兼容 / Ollama 生成回答，引用必须能在上下文中校验，无效引用被剥离；证据不足返回 `no_answer`；云端模型发送前逐条检查 `cloud_policy`，`local_only` 内容不会外发。
- **Agent 工具编排**：工具注册表 + 风险分级 + scope/写权限/确认策略 + 审计；无 LLM 时执行确定性 `info_search → info_ask` 计划，配置模型后执行有界工具调用循环；写工具（capture/update）默认关闭，`update` 使用 `expected_revision` 乐观并发，冲突不写库。桌面 Agent 回复支持流式增量、工具活动状态与“停止生成”；对话历史持久化在本地核心，可从“历史会话”列表切换并继续。
- 模型与检索设置持久化在本地核心（`rag status` / `rag configure`）；API Key 通过只写接口保存到独立 `secrets.json`（Windows DPAPI CurrentUser 加密并限制 ACL），读取只返回配置状态，环境变量仍可回退，秘密不写入主库。
- React 主窗口左侧提供 **Agent 对话**、**文件检索** 两个页签；Agent 对话通过短轮询显示流式回复（OpenAI SSE / Ollama NDJSON），可停止并保留已生成文本；历史会话保存在本机核心，“历史会话”列表可展开并切换继续；模型设置参考 deepseek-harness 的卡片/模型行结构，支持同时保存多个提供商（OpenCode Go / OpenAI 兼容 / Ollama / 自定义），每个提供商有独立的 Base URL、密钥与模型行，并选择一个“当前”提供商；每个提供商都可“获取模型”“测试连接”，密钥只写。数据目录与解析引擎设置保留。浏览器预览使用明确标识的内存 Mock，Tauri/Rust 真实核心桥接代码已落地。
- 桌面端支持把 PDF、DOCX、XLSX、PPTX、HTML 等文件直接拖入窗口收入，文件进入对象库后由后台 Worker 解析；主窗口也提供 Windows 原生多选文件选择器。
- 悬浮球接受文件拖放：拖到球体上松手即收入，不打断当前主窗口操作。
- Rust 客户端已完成编译、单元测试和真实 Python 核心的端到端往返；桌面退出会先请求自有核心按序停止。
- **持久记忆（本轮新增，核心 schema v5 + jobs schema v2）**：`memory/` 提供数据组成（七种计量与维度桶）、处理/可用性完成度（item × 五能力 micro-aggregate）、高频需求（7/30/90 天滚动窗口，默认不采集行为）、可修订条目（note/preference/demand + 语义修订 + 证据 + 确认/拒绝/pin/遗忘）与日/月快照；记忆只派生与投影，不复制正文、不删除原始信息与 Agent 历史。入口：`ApplicationAPI` 15 个方法 + IPC 57 条白名单、CLI `memory` 10 个子命令、MCP `memory:read` 只读工具（默认不授予；`memory:write` 本轮不注册写工具）、Agent 只读 `memory_find`/`memory_read` 工具。默认**不**采集行为、**不**存 query 文本、**无**历史回填、**无**桌面记忆视图。

## Windows 一键启动

在资源管理器中双击仓库根目录的 `run.bat`，即可启动真实桌面应用（准备开发环境、启动 Vite 与 Tauri）。M1.5 的桌面直接打开进程内 `IwCore`，不再拉起 Python sidecar；`run.bat` 的 Python 环境分支将在 M8 删除：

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
- 设置 `INFOWORLD_CORE_EXECUTABLE` 指向 `.venv\Scripts\infoworld.exe`；默认数据根目录为 `%USERPROFILE%\.infoworld`（即 `~/.infoworld`），可在应用设置中修改；`INFOWORLD_DATA_DIR` 仅作为显式的高级覆盖项，脚本不再自动注入；
- 桌面应用退出后脚本结束；首次运行需要编译 Rust，可能需要几分钟。

### 数据目录与秘密存储

默认数据根目录为 `~/.infoworld`。主数据库 `infoworld.db`、对象库 `objects/`、独立密钥文件 `secrets.json` 和运行文件 `runtime/` 均位于活动数据目录。启动解析顺序为：显式 `--data-dir` → `INFOWORLD_DATA_DIR` → 默认根目录下的 `bootstrap.json` → `~/.infoworld`；`INFOWORLD_HOME` 可覆盖默认根目录。

在桌面“设置 → 数据存储”中修改目录只更新 `bootstrap.json` 并验证目标可写，**不自动迁移、删除或覆盖旧数据，重启应用后生效**。环境变量或显式 CLI 参数覆盖时，界面会显示来源并禁止误修改。

“设置 → 模型提供商”是提供商卡片列表：可添加预设或自定义提供商、编辑 Base URL/API Key/模型行、设为当前、删除（删除需确认，保存后生效）。默认没有提供商即离线模式。每个提供商的 API Key 单独写入 `secrets.json`（Windows DPAPI CurrentUser + ACL，其他平台 0600，不声称加密），读取只返回配置状态；删除提供商会清除其独立密钥。每个提供商可“获取模型”（`GET {base_url}/models` 或 Ollama `/api/tags`）与“测试连接”（一次极小聊天请求，显示真实 401/402/403 等错误）；两者只读、不持久化设置，草稿密钥只进入请求头。OpenCode Go 必须使用 Go 专属端点（`https://opencode.ai/inference/go/openai/v1`）：按量付费端点会返回 402，端点不匹配时界面提示并可一键切换。契约见 [`docs/ui-multi-provider-design.md`](docs/ui-multi-provider-design.md)。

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

本地 RAG / Agent / 向量索引：

```powershell
# 混合召回（默认 hybrid；也可 --mode fts / vector；支持 --type/--category/--tag/--updated-after）
.\.venv\Scripts\infoworld.exe search "预算 确认" --mode hybrid --limit 5

# 离线抽取式问答；配置 LLM 后自动使用生成式回答；证据不足返回 no_answer
.\.venv\Scripts\infoworld.exe ask "预算由谁确认？" --json

# 工具编排：无模型时执行确定性计划，配置模型后执行工具调用循环
.\.venv\Scripts\infoworld.exe agent ask "预算流程是什么？" --session-id demo
.\.venv\Scripts\infoworld.exe agent audit --session-id demo

# 向量索引状态、重建与增量补齐
.\.venv\Scripts\infoworld.exe rag status
.\.venv\Scripts\infoworld.exe index vectors
.\.venv\Scripts\infoworld.exe index pending

# 可选：切换到 Ollama embedding（本地服务，不联网外发）
.\.venv\Scripts\infoworld.exe rag configure --embedding-provider ollama --embedding-model bge-m3 --embedding-dimensions 1024
```

持久记忆（默认关闭行为采集；`overview` 缺省读快照，`--live` 才实时计算）：

```powershell
# 状态：schema、采集开关、outbox、快照、计数与覆盖度
.\.venv\Scripts\infoworld.exe memory status

# 概览 / 组成 / 完成度 / 7-30-90 天高频需求
.\.venv\Scripts\infoworld.exe memory overview --live
.\.venv\Scripts\infoworld.exe memory composition --dimension primary_type
.\.venv\Scripts\infoworld.exe memory completeness
.\.venv\Scripts\infoworld.exe memory demands

# 条目检索与读取：read 使用 find 返回的 iwmem1. ref，支持 --offset/--limit
.\.venv\Scripts\infoworld.exe memory find "预算"
.\.venv\Scripts\infoworld.exe memory read "<iwmem1.ref>"

# 设置：默认 collection=off、store_query_text=off；这里只是查看，开启需显式 update-settings
.\.venv\Scripts\infoworld.exe memory settings
.\.venv\Scripts\infoworld.exe memory update-settings --enable-collection
```

记忆默认不采集任何行为，也不回填历史；`memory find` 的零命中是正常结果。遗忘、反馈、upsert 与重建没有 CLI 子命令，只能经服务方法/API（遗忘需要一次性确认令牌）。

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

默认只读，且 `info_ask` 需要显式开关：

```powershell
.\.venv\Scripts\infoworld.exe mcp serve --stdio
# 允许提问（默认抽取式本地回答）与写入
.\.venv\Scripts\infoworld.exe mcp serve --stdio --allow-ask --allow-write
# 允许提问使用已配置的 LLM（否则始终走离线抽取式回答）
.\.venv\Scripts\infoworld.exe mcp serve --stdio --allow-ask --allow-llm
# 额外授予持久记忆只读 scope（注册 memory_status / memory_overview / memory_find / memory_read）
.\.venv\Scripts\infoworld.exe mcp serve --stdio --allow-memory-read
```

MCP 工具：`info_search`（混合召回，支持 `mode=hybrid|fts|vector`）、`info_ask`（带引用回答）、`info_get`、`info_job_status`、`info_update`（写权限 + `expected_revision`）、`info_capture`（写权限）。授予 `memory:read` 时另注册 4 个只读记忆工具（`memory_status`、`memory_overview`、`memory_find`、`memory_read`），固定本地受众，`memory:write` 本轮不注册任何写工具；`info:read` 不隐含记忆权限。MCP 不开放文件路径收入、任意 SQL、Shell、删除、秘密读取或永久删除。`INFOWORLD_DATA_DIR` 可指定数据目录，`INFOWORLD_MCP_ALLOW_WRITE` / `INFOWORLD_MCP_ALLOW_ASK` / `INFOWORLD_MCP_ALLOW_LLM` / `INFOWORLD_MCP_ALLOW_MEMORY_READ` / `INFOWORLD_MCP_ALLOW_MEMORY_WRITE` 可代替对应命令行开关。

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

M1.5/M2 验证结果：Rust workspace **356 passed / 0 failed**（其中 `iw-jobs` 70）；desktop `cargo fmt`、clippy `-D warnings` 通过，**59 passed / 1 ignored**（旧 Python sidecar e2e 未运行）；前端 **12 文件 / 86 passed**，typecheck/build 通过；Python 全量回归 **1162 passed**。真实 WebView 文本竖切和真实多进程/崩溃恢复均通过，详见 `desktop/README.md`、`docs/implementation-review-round10.md`、`docs/implementation-review-round11.md`。M3 留给下一个新会话。

## 代码结构

```text
crates/
  iw-domain/    # Rust 枚举、ID、稳定错误、上限、领域值对象与校验
  iw-storage/   # Rust schema、事务、仓储、FTS/LIKE、代际、向量、对象与平台能力
  iw-core/      # M1.5 用例 facade、结构分块/文本分类与 ts-rs DTO 导出
  iw-jobs/      # M2 队列、租约、进程锁/fencing、通用 handler 与 WorkerPool
  iw-testkit/   # 临时数据目录与测试辅助
src/infoworld/
  domain/       # 领域模型、枚举、错误、检索值对象和校验
  storage/      # SQLite、FTS、向量索引、Repository、对象库
  services/     # InfoService 应用服务及任务/检索/问答边界
  jobs/         # 持久化任务队列、解析/向量 Worker、记忆维护任务委托
  memory/       # 持久记忆：事件、需求、组成、完成度、条目/证据、快照、状态与后台任务
  parsing/      # 解析器契约、注册表、分块、OCR/ASR 适配，文本/Markdown/JSON/HTML/PDF/Office 解析
  classification.py # 规则分类、格式与标签
  rag/          # Embedding、模型 HTTP 适配、混合召回、RAG 回答、设置
  agent/        # 工具注册/策略/审计、工具调用循环、确定性计划
  api/          # JSON 安全 ApplicationAPI
  ipc/          # 命名管道、JSON-RPC、Python/远程应用客户端
  runtime/      # 单实例、连接发现、常驻核心与 Worker 调度
  cli.py        # 命令行适配器
  mcp_server.py # MCP 权限策略、工具和 stdio
desktop/        # Tauri 2 + React + TypeScript
tests/          # 核心及跨层集成测试
docs/           # 设计、计划、RAG/Agent 设计与审查记录
```

## 当前边界

- **M1.5 桌面能力边界**：Tauri 只使用嵌入式 `IwCore`；文本竖切已验收，其余 21 个数据命令统一 `unsupported_operation`，旧 `core/**` 仅保留到 M7，不能据此认为桌面 Agent/文件/任务/设置已恢复。
- Agent 对话已接入桌面双页签与真实核心，支持流式回复、工具状态与停止生成；对话历史保存在本机核心（核心 schema v5，历史表自 v4 引入），可在头部“历史会话”中查看并继续；聊天内容不进入普通条目检索。模型设置已改为多提供商（卡片列表、独立密钥与模型行、当前提供商）；真实 OpenCode Go 端点已手工验证（Go 端点成功，按量付费端点返回 402），多提供商组合的真实远端调用仍未纳入自动化联网测试。数据目录切换需要重启，且不会自动迁移旧库。
- 向量检索默认使用暴力余弦扫描（数万块量级）；ANN 索引、Reranker、中文 RAG 自动评测集尚未实现。
- 默认本地哈希 Embedding 是词法近似信号，不是语义模型；需要语义质量时通过 `rag configure` 切换 Ollama/OpenAI 兼容模型。远端 provider 的真实网络调用与超时行为尚未实机验收。
- Agent 写工具已实现策略/确认/审计，但 CLI 默认以只读策略运行，桌面确认交互和批量写工具（link/delete）未实现。
- 文本竖切的真实 WebView 重启验收已通过；退出生命周期、文件拖放、Agent、设置等其他窗口交互尚未人工验收，生产打包、签名和安装包未完成。
- 强制退出或崩溃时尚未用 Job Object 兜底清理子进程；Rust 阻塞 I/O 超时后的线程取消仍待实现。
- 尚未实现长任务心跳、多 Worker 资源编排。
- OCR 默认使用 Windows 自带 OCR，需要系统安装对应 OCR 语言包（中文系统通常已具备）；可选用 Tesseract（`INFOWORLD_TESSERACT` 或设置中的路径）。ASR 模型体积较大，不随安装包内置，需要在设置中指向 `faster-whisper`、whisper / whisper-cli 及其模型。未安装时任务会以稳定依赖错误失败，不会丢弃原文件。
- Windows OCR 的语言识别质量依系统语言包而定；扫描 PDF OCR 最多处理 20 页/次，文本层 PDF 仍支持 500 页。
- 尚未实现计划/流程/行程视图、保险库和备份。
- 持久记忆仍是核心能力而非界面：**没有桌面记忆视图**，`memory_*` 只经 IPC/CLI/MCP/Agent 使用；行为采集默认关闭且**没有历史回填**；受控 source-delete、security/cloud-change 服务、大对象 hash 校验、可暂停/分片重建与 P4 语义分类未交付（详见 [`docs/modules/memory.md`](docs/modules/memory.md) 的「已知限制」）。
- PDF/Office 文本抽取之外，图片 OCR 和扫描 PDF OCR 已可用；图表仍不转数据。- 解析输入默认限制 5 MiB、规范文本限制 1,000,000 字符；PDF 最多 500 页（OCR 最多 20 页/次）、Excel 每表最多 5000 行、Office 包解压上限 128 MiB。
- 索引重建在打开数据库时同步执行；超大资料库未来需要后台重建与进度展示。
- 对象库在数据库事务失败时可能留下无引用内容对象，后续需要 GC。
