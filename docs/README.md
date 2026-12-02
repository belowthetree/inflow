# InfoWorld 文档

文档分三层：**模块文档**记录当前真实状态，**设计/契约文档**解释原理与跨层契约，**审查记录**是历史归档。开工先读模块文档，需要背景再读设计与审查记录。

> **当前状态（2026-12-02，第 25 轮）**：核心已全量 Rust 化，桌面为 Tauri 2 + React + 进程内 `iw-core`，没有 Python sidecar、命名管道或 `runtime/core.json`。文件检索已落地全部/分类/叙事三视图，桌面契约 41 command；workspace 1674 项、桌面 Rust 20 项、前端 218 项测试通过。M8 发布缺口（whisper-cli/模型、签名、干净 Win11）仍未关闭，真实 Tauri WebView 的新界面验收单列。历史 Python 模块文档移入文末归档，不代表当前实现。

## 模块文档（当前实现，随代码维护）

代码按 crate/端划分，每个模块一份文档。改动哪个模块，就更新哪份文档；跨模块改动更新多份。

| 模块 | 文档 | 覆盖代码 |
| --- | --- | --- |
| Rust 工作区与门禁 | [`modules/rust-workspace.md`](modules/rust-workspace.md) | `Cargo.toml`、`rust-toolchain.toml`、`scripts/check.*`、`crates/iw-domain/`、`crates/iw-testkit/` |
| 存储与领域 | [`modules/rust-storage.md`](modules/rust-storage.md) | `crates/iw-storage/`、`crates/iw-domain/src/{models,retrieval}.rs` |
| 用例核心 | [`modules/rust-core.md`](modules/rust-core.md) | `crates/iw-core/`、`desktop/src/bridge/generated/` |
| 后台任务 | [`modules/rust-jobs.md`](modules/rust-jobs.md) | `crates/iw-jobs/` |
| 任务流水线、关联与叙事 | [`modules/rust-pipeline.md`](modules/rust-pipeline.md) | `crates/iw-pipeline/` |
| 解析与分类 | [`modules/rust-parsing.md`](modules/rust-parsing.md) | `crates/iw-parsing/` |
| RAG 与模型接入 | [`modules/rust-rag.md`](modules/rust-rag.md) | `crates/iw-rag/` |
| Agent 编排 | [`modules/rust-agent.md`](modules/rust-agent.md) | `crates/iw-agent/` |
| 持久记忆 | [`modules/rust-memory.md`](modules/rust-memory.md) | `crates/iw-memory/` |
| CLI 与 MCP | [`modules/rust-cli.md`](modules/rust-cli.md) | `crates/iw-cli/`（`infoworld` 二进制） |
| 桌面界面 | [`modules/desktop-ui.md`](modules/desktop-ui.md) | `desktop/src/` |
| 桌面桥接（Rust） | [`modules/desktop-tauri.md`](modules/desktop-tauri.md) | `desktop/src-tauri/src/` |

每份模块文档固定七节：职责与边界、关键文件、当前实现、不变量与安全约束、已知限制、测试、变更记录。只写当前真实状态，不写历史过程；历史过程压缩成「变更记录」里的条目。

## 设计、契约与计划

| 文档 | 内容 |
| --- | --- |
| [`information-butler-design.md`](information-butler-design.md) | 总体方案：产品范围、总体架构、存储模型、解析、RAG、Agent/MCP、安全、性能、测试与里程碑 |
| [`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) | **M0–M7 已交付，M8 进行中**：用 Rust 全量替换 Python 核心；单进程嵌入式形态、crate 布局、依赖选型、schema v1、M0–M8 步骤、语义不变量、测试移植矩阵与风险 |
| [`implementation-plan.md`](implementation-plan.md) | 迭代顺序、任务分派与文件边界、主代理审查清单、当前执行状态 |
| [`desktop-contract.md`](desktop-contract.md) | **当前桌面契约**：Tauri 39 个 command、ts-rs 生成类型、`IwError` 映射、启动/退出与安全边界；取代 `ipc-contract.md` |
| [`ipc-contract.md`](ipc-contract.md) | **已废弃（SUPERSEDED）**：M7 前的命名管道 JSON-RPC IPC v1，仅作历史契约归档，不是当前协议 |
| [`rag-agent-mcp-design.md`](rag-agent-mcp-design.md) | 迭代 3 设计：schema v3、模块边界、检索/向量/hybrid/chat/agent 固定接口、验收与落地记录 |
| [`agent-streaming-design.md`](agent-streaming-design.md) | Agent 流式回答：`agent_start`/`agent_events`/`agent_cancel` 契约与 Rust/React 分层 |
| [`agent-history-design.md`](agent-history-design.md) | 历史会话：schema v4、会话列表/详情契约与分层实现 |
| [`persistent-memory-design.md`](persistent-memory-design.md) | 持久记忆设计：数据组成、处理完成度、高频需求、证据与遗忘；schema v5 + jobs schema v2 + `memory_settings` |
| [`persistent-memory-implementation.md`](persistent-memory-implementation.md) | 持久记忆实施契约：交付边界、文件所有权、模块接口、固定 API/DTO 与参数白名单 |
| [`ui-provider-storage-redesign.md`](ui-provider-storage-redesign.md) | 界面结构、数据目录解析与启动顺序、提供商与秘密边界、Agent 桥接契约 |
| [`ui-multi-provider-design.md`](ui-multi-provider-design.md) | 多提供商模型设置：`rag_settings` v2、独立密钥存储、RPC 契约、分层实现 |
| [`ui-model-discovery.md`](ui-model-discovery.md) | 在线模型发现、启用列表、连接测试，OpenCode Go 端点与 HTTP 传输 |
| [`background-organization-agent-design.md`](background-organization-agent-design.md) | Python 时期的历史目标设计（未实施）：后台静默分类/标签、整理意图 Outbox、持久运行轨迹；当前 Rust 流水线以新设计为准 |
| [`pipeline-narrative-design.md`](pipeline-narrative-design.md) | 本轮实施契约：可扩展任务流水线、Agent 分类/标签、动态无向关联、多对多叙事、设置与任务日志/结果详情 |
| [`mcp-verification-round18.md`](mcp-verification-round18.md) | 供其他会话逐项领取的 MCP 验证任务：真实 stdio 调用、隔离夹具、证据格式、结果状态与能力缺口 |
| [`architecture-review-2026-12.md`](architecture-review-2026-12.md) | **架构审查与优化方案（只读，2026-12-01，基线 `26d5b88`）**：11 个 crate 依赖图与文件规模盘点；15 条问题（P0 双轨契约/MCP 描述漂移/Mock 与核心相反/`memory:write` 门禁/设置持久化分叉；P1 闭集注册/巨型文件/core 职责/桥接拆分/导出面/未用依赖/扩展门禁；P2 前端组件/CLI 呈现/文档漂移）；四阶段路线与验收口径 |

设计文档描述「为什么这样设计」与跨层契约，代码变化后以模块文档为准；契约变化（桌面 command、DTO、schema 迁移、设置版本）必须同步 `desktop-contract.md`。

## 审查记录（历史归档）

按轮次记录交付内容、验证结果、已知限制与涉及文件，只追加不重写：

- [`implementation-review.md`](implementation-review.md) — 第一轮（IW-1 ~ IW-4）
- [`implementation-review-round2.md`](implementation-review-round2.md) — 常驻核心与真实桌面桥接（IW-5/IW-6）
- [`implementation-review-round3.md`](implementation-review-round3.md) — 运行目录 ACL、核心聚合只读 DTO、sidecar 优雅停止
- [`implementation-review-round4.md`](implementation-review-round4.md) — 解析器与桌面文件拖放收入
- [`implementation-review-round5.md`](implementation-review-round5.md) — 任务中心、文件入口、分块与 OCR/ASR
- [`implementation-review-round6.md`](implementation-review-round6.md) — 本地 RAG、混合召回、Agent 工具编排与 MCP
- [`implementation-review-round7.md`](implementation-review-round7.md) — 持久记忆：schema v5、jobs v2、组成/完成度/需求、条目与遗忘、API/IPC/CLI/MCP/Agent 接入
- [`implementation-review-round8.md`](implementation-review-round8.md) — Rust 重写 M0（工作区、`iw-domain`、`iw-testkit`）+ M0.5（七项技术验证结论）
- [`implementation-review-round9.md`](implementation-review-round9.md) — Rust 重写 M1：`iw-storage` 全量（schema v1、仓储、FTS/LIKE、索引代际、向量、对象库、路径与 ACL、DPAPI）
- [`implementation-review-round10.md`](implementation-review-round10.md) — Rust 重写 M1.5：`iw-core` 最小 facade、事务内索引、Tauri/ts-rs/React 真数据竖切与真实 WebView 重启验收
- [`implementation-review-round11.md`](implementation-review-round11.md) — Rust 重写 M2：`iw-jobs` 队列、租约、进程锁/fencing、handler、WorkerPool 与真实多进程/崩溃恢复
- [`implementation-review-round12.md`](implementation-review-round12.md) — Rust 重写 M3：解析契约、全部格式/OCR/ASR、设置、真实 handler/core 文件收入与逐批门控审查（已交付）
- [`implementation-review-round13.md`](implementation-review-round13.md) — Rust 重写 M4：RAG、混合检索、模型接入与逐批门控审查（已交付）
- [`implementation-review-round14.md`](implementation-review-round14.md) — Rust 重写 M5：Agent 策略、工具循环、流式与历史（已交付）
- [`implementation-review-round15.md`](implementation-review-round15.md) — Rust 重写 M6：持久记忆、隐私、遗忘与维护任务（已交付）
- [`implementation-review-round16.md`](implementation-review-round16.md) — Rust 重写 M7：CLI/MCP、桌面 32 command、生成类型、模型获取与真实 GUI 验收（已交付）
- [`implementation-review-round17.md`](implementation-review-round17.md) — M8：Python 清理与 Windows 发布验收（T0–T3 已完成；干净机/签名/whisper-cli 缺口如实列出，M8 不标记交付）
- [`implementation-review-round18.md`](implementation-review-round18.md) — 任务流水线、Agent 分类/标签、动态关联、多对多叙事与桌面设置/任务详情（含逐批门控审查）
- [`implementation-review-round19.md`](implementation-review-round19.md) — 架构优化 Phase 0–1：依赖清理、DTO/command 契约门禁与五个巨型文件拆分（含逐批门控与真实测试数字）
- [`implementation-review-round20.md`](implementation-review-round20.md) — 架构优化 Phase 2 Batch A：JobType 单点表、设置持久化/错误映射收敛、Value 接口 golden 契约测试
- [`implementation-review-round21.md`](implementation-review-round21.md) — 架构优化 Phase 2 Batch B：model 组 typed wire（删除 5 条 decode_wire）、Mock 改为核心 fixture 驱动
- [`implementation-review-round22.md`](implementation-review-round22.md) — Phase 2 收尾（decode_wire 归零）+ Phase 3：三个前端巨型组件拆分与 `iw-memory` 导出面收窄
- [`implementation-review-round23.md`](implementation-review-round23.md) — Phase 3 收尾：异步 hook 统一、AgentPanel 拆分、provider 校验去重与 whisper 迁移评估
- [`implementation-review-round24.md`](implementation-review-round24.md) — 文件检索页独立 HTML 原型：全部/分类/叙事三视图、交互审查与 Chromium 渲染验证（未改应用实现）
- [`implementation-review-round25.md`](implementation-review-round25.md) — 文件检索三视图落地：分类计数/类别内检索、叙事分页与成员详情、41 command、React 三视图及全量门禁
- [`ui-provider-storage-review.md`](ui-provider-storage-review.md) — 界面、提供商与存储重设计的主代理审核
- [`ui-agent-preview.png`](ui-agent-preview.png) — Agent 对话界面原型图（非文档）

## 历史归档：Python 实现（M8 已删除）

M8 删除了 Python 核心、测试、`pyproject.toml` 与 M0.5 `spikes/`。以下文档只记录删除前的实现，**不是当前状态，也不构成运行依赖**；当前实现见上面的 Rust 模块文档。

| 历史模块 | 归档文档 | 当前对应 |
| --- | --- | --- |
| 领域模型 | [`modules/domain.md`](modules/domain.md) | `rust-workspace.md`、`rust-storage.md` |
| 存储层 | [`modules/storage.md`](modules/storage.md) | `rust-storage.md` |
| 持久记忆 | [`modules/memory.md`](modules/memory.md) | `rust-memory.md` |
| 应用服务与 API | [`modules/services-api.md`](modules/services-api.md) | `rust-core.md` |
| 解析与分类 | [`modules/parsing.md`](modules/parsing.md) | `rust-parsing.md` |
| 后台任务 | [`modules/jobs.md`](modules/jobs.md) | `rust-jobs.md` |
| RAG 与模型接入 | [`modules/rag.md`](modules/rag.md) | `rust-rag.md` |
| Agent 编排 | [`modules/agent.md`](modules/agent.md) | `rust-agent.md` |
| MCP 服务 | [`modules/mcp.md`](modules/mcp.md) | `rust-cli.md` |
| CLI | [`modules/cli.md`](modules/cli.md) | `rust-cli.md` |
| IPC 与常驻核心 | [`modules/ipc-runtime.md`](modules/ipc-runtime.md) | `desktop-contract.md`、`rust-storage.md`；该层已删除 |

## 文档更新规则

每次工作结束（代码改动完成、测试跑完）必须更新文档，未更新视为任务未完成：

1. 更新受影响模块的 `modules/<模块>.md`：当前实现、不变量与安全约束、已知限制、测试四节按实际改动修改。
2. 在该模块「变更记录」追加一条，**最新在最上**，格式：
   `- YYYY-MM-DD：<做了什么>；涉及 `<文件/目录>`；验证：`<命令>` → <通过/失败/未验证>`
3. 跨层契约变化同步 `desktop-contract.md` 与对应设计文档；能力变化同步根目录 `README.md`。
4. 大轮次或跨模块交付另写新的 `implementation-review-roundN.md`，并更新 `implementation-plan.md` 的「当前执行状态」。
5. 新增模块：按七节结构新建 `modules/<slug>.md`，更新本文件模块索引，并同步 `.dsh/skills/dev/SKILL.md` 第 1 节的模块文档索引。
6. 模块文档与代码冲突时以代码和测试为准，当场修正文档；不确定的内容标注「未验证」，不要猜测。
