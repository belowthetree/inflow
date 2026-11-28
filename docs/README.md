# InfoWorld 文档

文档分三层：**模块文档**记录当前真实状态，**设计/契约文档**解释原理与跨层契约，**审查记录**是历史归档。开工先读模块文档，需要背景再读设计与审查记录。

## 模块文档（当前状态，随代码维护）

代码按模块划分，每个模块一份文档。改动哪个模块，就更新哪份文档；跨模块改动更新多份。

| 模块 | 文档 | 覆盖代码 |
| --- | --- | --- |
| 领域模型 | [`modules/domain.md`](modules/domain.md) | `src/infoworld/domain/` |
| 存储层 | [`modules/storage.md`](modules/storage.md) | `src/infoworld/storage/` |
| 持久记忆 | [`modules/memory.md`](modules/memory.md) | `src/infoworld/memory/`、`src/infoworld/domain/memory.py`、schema v5 |
| 应用服务与 API | [`modules/services-api.md`](modules/services-api.md) | `src/infoworld/services/`、`src/infoworld/api/` |
| 解析与分类 | [`modules/parsing.md`](modules/parsing.md) | `src/infoworld/parsing/`、`src/infoworld/classification.py` |
| 后台任务 | [`modules/jobs.md`](modules/jobs.md) | `src/infoworld/jobs/` |
| RAG 与模型接入 | [`modules/rag.md`](modules/rag.md) | `src/infoworld/rag/` |
| Agent 编排 | [`modules/agent.md`](modules/agent.md) | `src/infoworld/agent/` |
| MCP 服务 | [`modules/mcp.md`](modules/mcp.md) | `src/infoworld/mcp_server.py` |
| CLI | [`modules/cli.md`](modules/cli.md) | `src/infoworld/cli.py` |
| IPC 与常驻核心 | [`modules/ipc-runtime.md`](modules/ipc-runtime.md) | `src/infoworld/ipc/`、`src/infoworld/runtime/` |
| 桌面界面 | [`modules/desktop-ui.md`](modules/desktop-ui.md) | `desktop/src/` |
| 桌面桥接（Rust） | [`modules/desktop-tauri.md`](modules/desktop-tauri.md) | `desktop/src-tauri/src/` |
| Rust 工作区（M0） | [`modules/rust-workspace.md`](modules/rust-workspace.md) | `Cargo.toml`、`scripts/check.ps1`、`crates/iw-domain/`、`crates/iw-testkit/` |
| Rust 存储层（M1） | [`modules/rust-storage.md`](modules/rust-storage.md) | `crates/iw-storage/`、`crates/iw-domain/src/{models,retrieval}.rs` |
| Rust 用例核心（M1.5） | [`modules/rust-core.md`](modules/rust-core.md) | `crates/iw-core/`、`desktop/src/bridge/generated/` |
| Rust 后台任务（M2） | [`modules/rust-jobs.md`](modules/rust-jobs.md) | `crates/iw-jobs/` |

每份模块文档固定七节：职责与边界、关键文件、当前实现、不变量与安全约束、已知限制、测试、变更记录。只写当前真实状态，不写历史过程；历史过程压缩成「变更记录」里的条目。

## 设计、契约与计划

| 文档 | 内容 |
| --- | --- |
| [`information-butler-design.md`](information-butler-design.md) | 总体方案：产品范围、总体架构、存储模型、解析、RAG、Agent/MCP、安全、性能、测试与里程碑 |
| [`implementation-plan.md`](implementation-plan.md) | 迭代顺序、任务分派与文件边界、主代理审查清单、当前执行状态 |
| [`ipc-contract.md`](ipc-contract.md) | IPC v1：进程与生命周期、命名管道与连接发现、帧格式、JSON-RPC、方法白名单、桌面 DTO、安全验收 |
| [`rag-agent-mcp-design.md`](rag-agent-mcp-design.md) | 迭代 3 设计：schema v3、模块边界、检索/向量/hybrid/chat/agent 固定接口、验收与落地记录 |
| [`agent-streaming-design.md`](agent-streaming-design.md) | Agent 流式回答：`agent_start`/`agent_events`/`agent_cancel` 契约与 Python/Rust/React 分层 |
| [`agent-history-design.md`](agent-history-design.md) | 历史会话：schema v4、会话列表/详情契约与分层实现 |
| [`persistent-memory-design.md`](persistent-memory-design.md) | 持久记忆设计：数据组成、处理完成度、高频需求、证据与遗忘；目标核心 schema v5 + jobs schema v2 + `memory_settings` |
| [`persistent-memory-implementation.md`](persistent-memory-implementation.md) | 持久记忆本轮实施契约：交付边界、文件所有权、模块接口、固定 API/DTO 与参数白名单 |
| [`ui-provider-storage-redesign.md`](ui-provider-storage-redesign.md) | 界面结构、数据目录解析与启动顺序、提供商与秘密边界、Agent 桥接契约 |
| [`ui-multi-provider-design.md`](ui-multi-provider-design.md) | 多提供商模型设置：`rag_settings` v2、独立密钥存储、RPC 契约、分层实现 |
| [`ui-model-discovery.md`](ui-model-discovery.md) | 在线模型发现、启用列表、连接测试，OpenCode Go 端点与 HTTP 传输 |
| [`background-organization-agent-design.md`](background-organization-agent-design.md) | 目标设计（未实施）：后台静默分类/标签、整理意图 Outbox、独立 Agent lane、持久运行轨迹、前后台工具配置与任务模型快照 |
| [`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) | **M0 + M0.5 + M1 + M1.5 + M2 已交付**：用 Rust 全量替换 Python 核心；单进程嵌入式形态、crate 布局、依赖选型映射、schema v1、M0–M8 步骤、语义不变量、测试移植矩阵与风险 |

设计文档描述「为什么这样设计」与跨层契约，代码变化后以模块文档为准；契约变化（IPC 方法、DTO、schema 迁移、设置版本）必须同步 `ipc-contract.md`。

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
- [`ui-provider-storage-review.md`](ui-provider-storage-review.md) — 界面、提供商与存储重设计的主代理审核
- [`ui-agent-preview.png`](ui-agent-preview.png) — Agent 对话界面原型图（非文档）

## 文档更新规则

每次工作结束（代码改动完成、测试跑完）必须更新文档，未更新视为任务未完成：

1. 更新受影响模块的 `modules/<模块>.md`：当前实现、不变量与安全约束、已知限制、测试四节按实际改动修改。
2. 在该模块「变更记录」追加一条，**最新在最上**，格式：
   `- YYYY-MM-DD：<做了什么>；涉及 `<文件/目录>`；验证：`<命令>` → <通过/失败/未验证>`
3. 跨层契约变化同步 `ipc-contract.md` 与对应设计文档；能力变化同步根目录 `README.md`。
4. 大轮次或跨模块交付另写新的 `implementation-review-roundN.md`，并更新 `implementation-plan.md` 的「当前执行状态」。
5. 新增模块：按七节结构新建 `modules/<slug>.md`，更新本文件模块索引，并同步 `.dsh/skills/dev/SKILL.md` 第 1 节的模块文档索引。
6. 模块文档与代码冲突时以代码和测试为准，当场修正文档；不确定的内容标注「未验证」，不要猜测。
