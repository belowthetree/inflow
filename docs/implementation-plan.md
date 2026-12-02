# InfoWorld 实施计划

> 对应方案：`docs/information-butler-design.md`  
> 当前目标：先交付可运行、可测试的本地核心垂直切片，再逐层增加桌面集成、解析、RAG、Agent 和安全能力。

## 当前执行状态（2026-12-02）

> **2026-12-02 文件检索三视图落地**：按用户确认原型实现全部/分类/叙事浏览；核心新增真实分类计数、存储阶段类别过滤与叙事分页投影，桌面 contract 为 41 command，React 新增 `components/library-workspace/`、独立样式与集合状态。详见 [`implementation-review-round25.md`](implementation-review-round25.md)。当前 workspace **1674 passed / 0 failed / 0 ignored**、桌面 Rust **20 passed**、前端 **20 files / 218 passed** + typecheck/build；最终 Chromium 14 项断言通过。真实 Tauri WebView 与真实核心数据时序仍未验收，叙事首版读取最近 200 条。
>
> **2026-12-01 架构优化 Phase 0–1**：按 [`architecture-review-2026-12.md`](architecture-review-2026-12.md) 落地依赖清理、DTO/command 契约门禁与五个巨型文件拆分（`iw-cli`/`iw-memory`/`iw-pipeline`/`iw-rag`/`desktop`），行为不变；详见 [`implementation-review-round19.md`](implementation-review-round19.md)。当前 workspace **1658 passed / 0 failed / 0 ignored**，桌面 Rust **16 passed**，前端 **14 files / 149 passed** + typecheck。Phase 2（typed wire、JobType 注册表、设置持久化收敛）与 Phase 3（前端拆分、导出面收窄）未开始。
>
> **2026-12-02 架构优化 Phase 2 Batch A**：JobType 收敛到 `iw-domain::JOB_TYPE_SPECS`（worker 集合/ subject / priority 由表派生 + 三道门禁）；`app_metadata` 读写与 `storage_error` 收敛到 `iw-storage::db`；新增 `wire_contract` 冻结桌面 12 条 `decode_wire` 路径的 JSON key 集。详见 [`implementation-review-round20.md`](implementation-review-round20.md)。当前 workspace **1668 passed / 0 failed**、桌面 Rust **16 passed**、前端 **149 passed** + typecheck。下一步：A1b typed wire、A3 Mock fixture。
>
> **2026-12-02 架构优化 Phase 2 Batch B**：model 组改为 typed wire（Value 由 `to_value(wire)` 生成，桌面删除 5 条 `decode_wire`）；Mock 的工序定义/whisper 目录改为核心导出的 fixture，并加逐字节一致性门禁。详见 [`implementation-review-round21.md`](implementation-review-round21.md)。当前 workspace **1669 passed / 0 failed**、前端 **149 passed** + typecheck。剩余：agent/parsing 共 7 条 `decode_wire` 与 Phase 3。
>
> **2026-12-02 Phase 2 收尾 + Phase 3**：agent 6 条与 parsing status 完成 typed wire，桌面 `decode_wire` **归零**；ModelProvidersPanel 1222→329、TaskCenter 1024→364、SettingsDialog 905→322，`iw-memory` 导出名 286→138。详见 [`implementation-review-round22.md`](implementation-review-round22.md)。当前 workspace **1669 passed / 0 failed**、桌面 Rust **16 passed**、前端 **15 files / 164 passed** + typecheck。剩余：`useAsyncResource` 统一、AgentPanel 拆分、provider 校验合并、whisper 迁移评估。
>
> **2026-12-02 Phase 3 收尾**：异步 hook 统一到 `useAsyncResource`/`useSaveAction`（净 −78 行，+9 测试）；AgentPanel 699→185；provider 客户端校验合并为 `validateProviderInputs`；whisper 迁移评估结论为暂缓。详见 [`implementation-review-round23.md`](implementation-review-round23.md)。当前 workspace **1669 passed / 0 failed**、桌面 Rust **16 passed**、前端 **16 files / 173 passed** + typecheck。架构优化审查报告中的 Phase 0–3 已全部落地（whisper 迁移列后续独立立项）。

> **第 18 轮已实施任务流水线、动态关联与多对多叙事，并在 2026-12-01 补齐云端默认迁移、流水线专用模型、详情叙事、孤立单条叙事与条目删除**：新增 `iw-pipeline`、schema v3、Agent 分类/标签、分类/标签关系证据、叙事 reconciliation、流水线设置与任务详情、任务卡按条目聚合与详情模态窗；云端处理改为默认允许（旧条目一次性迁移）、流水线可从已配置模型中选择专用模型、任务详情可读该条目的叙事、孤立条目生成单条叙事并为旧库一次性回填、信息卡片软删除。公共契约和逐批审查见 [`pipeline-narrative-design.md`](pipeline-narrative-design.md) 与 [`implementation-review-round18.md`](implementation-review-round18.md)。Rust workspace **1657 passed / 0 failed / 0 ignored**（含多进程子进程重复输出 3 条既有口径），桌面 Rust **16 passed**；前端 **13 files / 147 passed**，typecheck/build 通过；旧二进制→新二进制的真实模型迁移 smoke 与孤立单条叙事真实模型 smoke 通过。真实模型与本轮新 UI 的 WebView 验收限制以 round18 / `mcp-verification-round18.md` §12/§13 收工记录为准。

> **M8 历史基线（2026-11-29）**：从本轮起，迭代计划以 [`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) 为准；本文件 §1–§4 的 Python 迭代记录转为历史归档，§5 审查清单继续有效。Rust 侧进度：M0/M0.5 见 [`implementation-review-round8.md`](implementation-review-round8.md)，M1 见 [`implementation-review-round9.md`](implementation-review-round9.md)，**M1.5（`iw-core` + Tauri/ts-rs/React 真实竖切）** 见 [`implementation-review-round10.md`](implementation-review-round10.md)，**M2（`iw-jobs` 队列/锁/WorkerPool）** 见 [`implementation-review-round11.md`](implementation-review-round11.md)，M3 见 [`implementation-review-round12.md`](implementation-review-round12.md)，M4 见 [`implementation-review-round13.md`](implementation-review-round13.md)，M5 见 [`implementation-review-round14.md`](implementation-review-round14.md)，M6 见 [`implementation-review-round15.md`](implementation-review-round15.md)，M7 见 [`implementation-review-round16.md`](implementation-review-round16.md)。当前 M8 T1 复跑：workspace **1488 项 / 0 failed / 0 ignored**（M7 记录的 1491 含 `iw-storage/tests/concurrent.rs` 多进程子进程打印的 3 条重复 `test result` 行；未增删 Rust 测试）、desktop 静态检查通过且 **10 passed / 0 ignored**、前端 **94 passed** 与 typecheck/build 通过、真实 GUI 已验收；**M0–M7 已交付**。**M8 清理/打包/审计完成但不标记交付**：Python `src/`/`tests/`/`pyproject.toml` 与 `spikes/` 已删除，`run.bat`/`scripts.*`/文档已切到 Rust，真实 NSIS/MSI 诊断安装包已生成；M8 T3 最终审计（见 [`implementation-review-round17.md`](implementation-review-round17.md) §3）：门禁复跑全绿（workspace 1491 passed 同口径、desktop **11 passed**、前端 94 passed）、安装路径 CLI/GUI 冒烟与非管理员卸载/重装/数据保留闭环通过、§16.7 逐项定级；仍缺真实 whisper-cli/模型、代码签名、干净 Win11 与 MSI 管理员实装，不能把诊断包当成已发布。旧 Python 回归 **1162 passed** 是删除前基线，现已无法运行，不再作为当前门禁。


- IW-1～IW-4 审查见 `docs/implementation-review.md`；IW-5/IW-6 审查见 `docs/implementation-review-round2.md`；第三轮见 `docs/implementation-review-round3.md`；第四轮见 `docs/implementation-review-round4.md`；第五轮见 `docs/implementation-review-round5.md`。
- IW-5/IW-6 已提交为 `645f273 feat: add resident core, IPC transport, and real desktop bridge`。
- 第三轮已完成运行目录 ACL 强化、核心聚合只读 DTO（`list_details`/`search_details`）、自有 sidecar 的协议式优雅停止，并在仓库外的隔离目录安装 Rust 1.100.0 工具链。
- **迭代 2 已完成**：HTML/PDF/DOCX/XLSX/PPTX 解析器；主窗口拖放、原生多选文件选择器、悬浮球文件拖放；任务中心（进度、取消、重试、失败原因）；结构化分块、自动分类、索引代际与 v1→v2 迁移；**Windows 内置 OCR**、可选 Tesseract、音视频 ASR 适配，以及桌面解析设置（引擎/路径/模型/语言与可用性检测）。
- **迭代 3 第一切片已完成（本轮）**：可插拔 Embedding（默认离线哈希，可选 OpenAI 兼容/Ollama）、SQLite 向量代际与增量/影子重建、FTS+向量 RRF 混合召回与预过滤、离线抽取式 RAG 与可选 LLM 生成（引用校验、云策略逐条过滤、`no_answer` 语义）、Agent 工具注册/风险/确认/审计与确定性计划 + 有界工具调用循环、MCP 扩展（`info_ask`/`info_job_status`/`info_update` 与 scope 开关）、CLI（`ask`、`agent ask|audit`、`search --mode`、`rag status|configure`、`index vectors|pending`）、API/IPC 契约与 schema v3。设计与验收见 `docs/rag-agent-mcp-design.md`、`docs/implementation-review-round6.md`。
- 原生验证：`cargo check --all-targets`、`cargo test`（14 项通过，1 项 ignored 原生往返）、`cargo build` 均通过；真实 Rust 客户端 ↔ Python 核心的 sidecar 往返测试通过（文本收入、搜索、详情、HTML 文件收入与后台解析、优雅停止）。
- Tauri 应用已能用真实核心启动主窗口和悬浮球，且首个列表请求会拉起 Python sidecar；**窗口交互、文件拖放、OCR/ASR 依赖安装和退出生命周期仍需人工验收**。
- **文档基建（2026-11-27）**：文档已按模块拆分，`docs/README.md` 为总索引，`docs/modules/*.md` 覆盖 13 个模块的当前实现、不变量、已知限制、测试与变更记录；`.dsh/skills/dev` 技能固化了「读文档 → 规划 → 委派子代理 → 审查 → 测试 → 更新模块文档」流程。
- **第七轮（持久记忆 P0–P3 核心）已交付**：核心 schema v5（13 张 `memory_*` 表 + `snapshot_read()` 一致读快照）、jobs schema v2（通用 subject、能力版本字段、四个 memory 任务类型、v1→v2 表重建）、`memory/` 模块（组成、完成度、7/30/90 需求、条目/修订/证据、遗忘与抑制、自动上下文、日/月快照、状态与四个后台任务）、`ApplicationAPI` 15 个方法与 IPC 57 条白名单、CLI `memory` 10 个子命令、MCP `memory:read` 4 个只读工具（默认不授予）、Agent `memory_find`/`memory_read` 只读工具；全量 `pytest -q` → **1122 passed**。审查记录见 `docs/implementation-review-round7.md`。
- 本轮未交付（已写入各模块「已知限制」）：桌面（Rust/React）记忆视图与 DTO、受控 source-delete 与 security/cloud-change 服务、历史行为回填、大对象 hash 校验、可暂停/分片重建、P4 本地语义分类、记忆写/遗忘的 CLI 与 MCP 入口；jobs v2 新任务不填 `index_generation`/`embedding_generation`，完成度按 unknown。
- 下一步：桌面持久记忆视图与 Tauri DTO、记忆写/遗忘入口与桌面确认交互；受控删除与安全级变更服务、历史回填、hash 校验与分片重建、P4 语义分类；生产 sidecar 打包签名、MSI/NSIS 安装包、Windows 右键菜单；ASR 模型可选的一键下载/校验；ANN 索引、Reranker 与中文 RAG 评测集；迭代 4（多视图、保险库、备份）。

## 1. 实施顺序

### 迭代 1：本地核心垂直切片

- 建立 Python `src` 布局、统一领域模型和测试体系。
- 实现 SQLite 主库、迁移、三种保存方式及内容寻址对象库。
- 实现文本、文件、URL 的收入，以及条目查询、列表和基础全文搜索。
- 建立任务 Outbox、解析器契约和可恢复的本地任务队列。
- 建立 CLI 与核心服务边界，所有写入通过应用服务完成。
- 建立 Tauri/React 桌面壳，优先打通主窗口与悬浮球的基础交互。
- 验收：文本和文件收入后重启仍可查询；同一内容对象去重；CLI 不直接修改数据库；核心测试通过。

### 迭代 2：解析、多模态与增量处理

- 增加文本/Markdown/JSON、PDF、Office、HTML 等内置解析器。
- 增加 OCR、ASR、音视频处理的适配接口和资源限制。
- 完成规范文本、结构分块、自动分类、索引代际和增量失效。
- 完成任务中心、重试、暂停、崩溃恢复和处理状态展示。
- 验收：未知格式仍可保存；单个解析阶段失败不破坏原文；重启不会重复处理。

### 迭代 3：本地 RAG、Agent 与 MCP

- 接入可插拔 Embedding、Reranker 和本地/云端 LLM。
- 实现 FTS/向量混合召回、融合、权限预过滤和来源引用。
- 实现内置 Agent 工具编排、修订冲突和高风险操作确认。
- 实现 MCP stdio 服务、客户端 scopes、读写授权和审计。
- 建立中文 RAG 评测集与安全回归测试。
- 验收：断网本地问答可用；无答案时不编造；越权工具调用被拒绝。

**第一切片状态**：Embedding（无 Reranker）、混合召回/融合/预过滤/引用、离线抽取式问答与可选 LLM、Agent 工具编排/确认/审计、MCP scopes/读写授权已交付；Reranker、中文 RAG 自动评测集、桌面 Ask/Agent 界面尚未交付（见 `docs/implementation-review-round6.md`）。

### 迭代 4：多视图、保险库与 Windows 发布

- 实现笔记、计划、流程、行程及媒体视图和 Schema 校验。
- 实现独立加密保险库、恢复因子、秘密隔离和逐次授权。
- 完成 Windows 悬浮球、MSIX/`IExplorerCommand` 右键菜单集成。
- 完成备份恢复、开放导出、性能测试和安装包。
- 验收：同一信息多视图不重复；秘密不进入普通索引和模型上下文；右键入口可用。

## 2. 第一轮任务分派

| 编号 | 任务 | 主要文件边界 | 依赖 |
| --- | --- | --- | --- |
| IW-1 | Python 工程、领域模型、SQLite/对象库、收入与搜索应用服务 | `pyproject.toml`、`src/infoworld/domain/`、`storage/`、`services/`、对应测试 | 无 |
| IW-2 | Tauri/React 桌面工程、主窗口和悬浮球基础界面、可替换桥接层 | `desktop/` | 无，先使用明确隔离的 Mock Bridge |
| IW-3 | 后台任务队列、Outbox 消费、解析器注册表和文本解析器 | `src/infoworld/jobs/`、`parsing/`、对应测试 | IW-1 |
| IW-4 | CLI、JSON 输出、应用 API 边界及 MCP 首批只读/收入工具 | `src/infoworld/cli.py`、`api/`、`mcp_server.py`、对应测试 | IW-1 |

文件所有权用于避免并行修改冲突。公共接口变更必须由主代理审查和集成，子代理不得绕过既有服务直接写库。

## 3. 第一轮约定

- Python 3.11+，类型标注完整；优先标准库和少量明确依赖。
- 采用 SQLite 事务、外键和 WAL；测试使用临时目录，不接触真实用户数据目录。
- 信息 ID 使用 UUID；时间统一使用带时区的 UTC。
- 原始对象与派生数据分离；受管对象以 SHA-256 分桶保存。
- URL 收入首期只保存来源与元数据，不默认联网抓取。
- 秘密字段不进入主库；本轮不实现明文密码/密钥存储。
- 所有外部入口使用应用服务，不各自实现数据库写入。
- 不执行 Git 提交、推送或其他 Git 变更。

## 4. 第二轮任务分派（历史归档）

传输契约先固定在 `docs/ipc-contract.md`（历史；该契约已随 M7/M8 废弃，当前桌面契约见 [`desktop-contract.md`](desktop-contract.md)），子代理不得各自发明协议。

| 编号 | 任务 | 主要文件边界 | 依赖 |
| --- | --- | --- | --- |
| IW-5 | 单实例常驻核心、命名管道 JSON-RPC、Worker 调度、核心 CLI | `src/infoworld/ipc/**`、`runtime/**`、核心 CLI 与对应测试 | 第一轮基线、IPC 契约 |
| IW-6 | Tauri/Rust IPC 客户端、受控 sidecar 管理、真实 DesktopBridge DTO | `desktop/**` | IPC 契约；Rust 编译验证依赖环境补齐 |
| IW-7 | Windows 原生编译与悬浮球验证、右键菜单 PoC | Windows 集成文件 | IW-5/IW-6 及 Rust 工具链（工具链已就绪，GUI 人工验收待完成） |

第二轮验收：Python 客户端与真实命名管道核心完成请求往返；文件收入可被常驻 Worker 自动处理；桌面 Rust 不再返回统一的“核心未接入”占位错误；无法编译的部分必须明确标记，不以前端 Mock 测试代替原生验收。

## 5. 主代理审查清单

1. 子代理是否只修改了自己的文件边界，是否遵循设计方案。
2. 数据库迁移、外键、事务、路径处理和对象去重是否正确。
3. 失败时是否会丢失原文，任务是否具备幂等和恢复语义。
4. CLI/MCP 是否绕过权限或应用服务，是否泄露本地路径和秘密。
5. 桌面桥接是否可替换，是否把 Mock 数据误当作真实持久化。
6. 单元与集成测试是否真实覆盖收入、重启查询、全文搜索和任务恢复。
7. 文档是否同步：对应 `docs/modules/<模块>.md` 的「当前实现 / 不变量 / 已知限制 / 测试 / 变更记录」是否与代码一致，公共契约与 `README.md` 能力清单是否同步。
8. 运行完整测试和静态检查（`scripts\check.cmd`、桌面 `cargo test`、`npm test`/`npm run typecheck`），修复集成问题后再记录结果。仓库已无 Python 运行时，不再要求 `pytest`。
