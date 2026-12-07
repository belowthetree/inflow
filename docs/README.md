# InfoWorld 文档

文档分两层：**模块文档**记录当前真实状态，**设计/契约文档**解释原理与跨层契约。开工先读模块文档，需要背景再读设计文档。历史审查记录、Python 时期的归档文档、已废弃契约与迭代计划已于 2026-12-03 删除；当前状态以模块文档、代码与测试为准。

> **当前状态（2026-12-07）**：核心已全量 Rust 化，桌面为 Tauri 2 + React + 进程内 `iw-core`，没有 Python sidecar、命名管道或 `runtime/core.json`。文件检索已落地全部/分类/叙事三视图，设置新增「向量检索」与内置 ONNX 模型（bge-small-zh-v1.5 / bge-m3 / all-MiniLM-L6-v2）、「记忆」分区（采集 / 查询文本 / 会话候选偏好开关、清除行为历史、条目查看与反馈），并新增推理设备（Windows DirectML GPU，自动优先、失败回退 CPU）；流水线新增 `semantic_index` 工序，把分类、标签、叙事写成实体向量（schema v4），`relation_build` 增加默认关闭的语义通道（schema v5 条目级向量），`semantic_classification` 尊重人工分类锁。下载/重建进度固定显示在**应用窗口右上角**；应用图标、应用内品牌标与桌面浮窗统一为扁平化双面片 `BrandMark`（前片方片 + 后片竖版长片），浮窗磁贴悬浮或拖入文件时两片张开、离开合并；设置新增「图标与浮窗」分区，应用内图标与桌面浮窗各自的背景色分开设置；桌面契约 **70 command**（68 数据 + 2 窗口），同轮本地点击与 Agent 提交的搜索历史在十分钟内跨类型合并并保留会话恢复，含混合检索、实体语义检索、条目纠错、关联读、密码保险箱（`capture_secret` / `update_secret` / `reveal_secret`）与记忆七命令。workspace **1993 passed / 4 ignored**（ignored 为四个 opt-in 运行器：`entity_demo`、`quality_eval`、`scale_bench`、`retrieval_eval`）、桌面 Rust **36 passed**（lib 29 + `no_legacy_core` 7）、前端 **404 passed**（34 文件）+ typecheck 通过；真实 WebView E2E **8/8 场景**（`node desktop/e2e/run.mjs`）。新收入默认 `local_only`，`security_level=private` 的条目永不允许 `cloud_allowed`（既有违规行由 `private_local_only_v1` 一次性迁移收窄）。记忆：行为采集默认开启且不存 query 文本；agent 写记忆需逐次确认、只落 candidate；demand 加权与会话候选偏好默认关闭。M8 发布缺口（whisper-cli/模型、签名、干净 Win11）仍未关闭；安装包 DirectML 资源与 GPU 链路未验收。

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

## 设计与契约

| 文档 | 内容 |
| --- | --- |
| [`search-first-redesign.md`](search-first-redesign.md) | **已确认设计方案（实施中）**：搜索优先单主工作区、输入实时混合检索、回车 Agent 深度推荐（Perplexity 形态）、左侧搜索历史抽屉、多格式展示与 `iw-asset://` 预览、声明式 + 沙箱化即时编程双轨扩展 |
| [`semantic-layer-and-validation-design.md`](semantic-layer-and-validation-design.md) | **设计提案（实施中）**：agent 语义层接入、多轮上下文、记忆闭环、敏感信息处理、语义关联与排序、桌面入口与规模化；含真实模型质量 / 真实 WebView / 大规模性能三类验证与任务卡 |
| [`information-butler-design.md`](information-butler-design.md) | 总体方案：产品范围、总体架构、存储模型、解析、RAG、Agent/MCP、安全、性能、测试与里程碑 |
| [`desktop-contract.md`](desktop-contract.md) | **当前桌面契约**：Tauri 65 个 command（63 数据 + 2 窗口）、ts-rs 生成类型、`IwError` 映射、启动/退出与安全边界 |
| [`rag-agent-mcp-design.md`](rag-agent-mcp-design.md) | 迭代 3 设计：schema v3、模块边界、检索/向量/hybrid/chat/agent 固定接口、验收与落地记录 |
| [`agent-streaming-design.md`](agent-streaming-design.md) | Agent 流式回答：`agent_start`/`agent_events`/`agent_cancel` 契约与 Rust/React 分层 |
| [`agent-history-design.md`](agent-history-design.md) | 历史会话：schema v4、会话列表/详情契约与分层实现 |
| [`persistent-memory-design.md`](persistent-memory-design.md) | 持久记忆设计：数据组成、处理完成度、高频需求、证据与遗忘；schema v5 + jobs schema v2 + `memory_settings` |
| [`persistent-memory-implementation.md`](persistent-memory-implementation.md) | 持久记忆实施契约：交付边界、文件所有权、模块接口、固定 API/DTO 与参数白名单 |
| [`ui-provider-storage-redesign.md`](ui-provider-storage-redesign.md) | 界面结构、数据目录解析与启动顺序、提供商与秘密边界、Agent 桥接契约 |
| [`ui-multi-provider-design.md`](ui-multi-provider-design.md) | 多提供商模型设置：`rag_settings` v2、独立密钥存储、RPC 契约、分层实现 |
| [`ui-design-spec.md`](ui-design-spec.md) | **已实施（2026-12-06）**：桌面界面「晨雾」（浅色）/「石墨」（深色）设计规范——配色变量、字体、圆角、阴影、动效、主页组件规范、落地步骤与验收清单 | 改桌面界面样式、主题变量、图标配色时 |
| [`ui-model-discovery.md`](ui-model-discovery.md) | 在线模型发现、启用列表、连接测试，OpenCode Go 端点与 HTTP 传输 |
| [`pipeline-narrative-design.md`](pipeline-narrative-design.md) | 任务流水线实施契约：可扩展工序、Agent 分类/标签、动态无向关联、多对多叙事、设置与任务日志/结果详情 |

设计文档描述「为什么这样设计」与跨层契约，代码变化后以模块文档为准；契约变化（桌面 command、DTO、schema 迁移、设置版本）必须同步 `desktop-contract.md`。**剩余任务（M7 规模化与收尾）的任务卡草案、遗留清单与移交须知见 [`semantic-layer-and-validation-design.md`](semantic-layer-and-validation-design.md) §10。**

## 文档更新规则

每次工作结束（代码改动完成、测试跑完）必须更新文档，未更新视为任务未完成：

1. 更新受影响模块的 `modules/<模块>.md`：当前实现、不变量与安全约束、已知限制、测试四节按实际改动修改。
2. 在该模块「变更记录」追加一条，**最新在最上**，格式：
   `- YYYY-MM-DD：<做了什么>；涉及 `<文件/目录>`；验证：`<命令>` → <通过/失败/未验证>`
3. 跨层契约变化同步 `desktop-contract.md` 与对应设计文档；能力变化同步根目录 `README.md`。
4. 新增模块：按七节结构新建 `modules/<slug>.md`，更新本文件模块索引，并同步 `.dsh/skills/dev/SKILL.md` 第 1 节的模块文档索引。
5. 模块文档与代码冲突时以代码和测试为准，当场修正文档；不确定的内容标注「未验证」，不要猜测。
