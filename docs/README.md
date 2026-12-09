# InfoWorld 文档

文档分两层：**模块文档**记录当前真实状态，**设计/契约文档**解释原理与跨层契约。开工先读模块文档，需要背景再读设计文档。历史审查记录、Python 时期的归档文档、已废弃契约与迭代计划已于 2026-12-03 删除；当前状态以模块文档、代码与测试为准。

> **当前状态（2026-12-09）**：核心已全量 Rust 化，桌面为 Tauri 2 + React + 进程内 `IwCore`，没有 Python sidecar、命名管道或 `runtime/core.json`。存储升至 **schema v10**（v9 新增 `item_snapshots`，v10 新增 `watch_targets`），已落地**外部文件/文件夹实时监控与节能引擎**（`notify 8` 句柄合并、L1–L4 五级漏斗、动态 `powrprof.dll` 原生电源事件回调、Win32 EcoQoS、OneDrive 占位符防误水合、`WorkerWakeup` 事件唤醒消除 500ms 空闲轮询与设置第 9 分区「监控与节能」）及全纯 Safe Rust 3D 模型解析与视觉快照（`builtin.model_3d/1`）；桌面契约 **90 command**（82 数据 + 8 纯窗口）与 **145 个 ts-rs 生成文件**。2026-12-08 补充**搜索结果键盘导航**：输入框按 Tab 焦点进入本地搜索结果，结果区内 ↑/↓ 循环切换游标、Home/End 跳首末条、Enter 打开（主窗口与快速搜索浮窗共用实现）。本次验证：`iw-domain` **146 passed**、`iw-storage` **225 passed**、`iw-jobs` **72 passed**、`iw-parsing` 纯 Rust **237 passed**、`iw-core` 监控/导出/契约回归 **27 passed / 1 ignored**（含真实文件系统 live 监控 `tests/watch.rs` 6/6）、桌面 Rust **44 passed**（lib 36 + `no_legacy_core` 8）、前端 **444 passed**（40 文件）+ typecheck + build 通过。2026-12-09 补充**搜索卡片居中详情模态窗与文件夹向下展开**：普通卡片主按钮/详情按钮打开同一模态窗，文件夹点击或 Enter 展开当前查询匹配的子文件/子目录，目录查询覆盖已抽样摘录；本轮 `iw-storage` **226 passed**、核心 folders **2 passed / 1 ignored**、前端 **459 passed**（41 文件）+ typecheck + build 通过。本轮新增模型提供商五档思考强度（OpenAI `reasoning_effort` / Ollama `think`）、叙事与文件夹分析唯一 `submit_narratives` / `submit_folder_analysis` 工具及任务详情正式中文 `stageName`：`iw-rag` **253 passed**、`iw-pipeline` **171 passed**、core RAG **19 passed**、pipeline 内联 **13 passed**、前端 **464 passed**（41 文件）+ typecheck + build 通过。失败断言和实机发现的 MCP async 阻塞问题已修复，workspace **127 suites / 2099 passed / 0 failed / 5 ignored**、core **322 passed / 0 failed / 5 ignored**、CLI/MCP **69 passed**、桌面 Rust **45 passed**；真实 OpenCode Go/DeepSeek 隔离 `high` 档位 CLI/MCP 叙事/文件夹工具、五工序和 LLM 问答通过（零重试）；`max` 普通/多条目叙事工具及文件夹五工序也成功，但 MCP 笔记持续 provider error，未记为全量通过，源库 `max` 配置未改，`max` 工具参数与网关稳定性风险保留。新收入默认 `local_only`，`security_level=private` 永不允许 `cloud_allowed`。M8 发布缺口（whisper-cli/模型、签名、干净 Win11）仍未关闭；真实 Windows WebView2 中 `iw-asset://localhost/snapshot/...`、透明浮窗、全局热键及电池/省电/休眠唤醒硬件切换待实机验收。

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
| [`external-watch-design.md`](external-watch-design.md) | **已实施并验证（2026-12-08）**：外部文件/文件夹实时监控及自动增量重分析（性能与节能优先）——`notify 8` 句柄合并、L1–L4 五级漏斗、动态 `powrprof.dll` 原生电源回调、Win32 EcoQoS、OneDrive 占位符保护、`WorkerWakeup` 零轮询唤醒、schema v10 `watch_targets` 与 5 条桌面契约 |
| [`model3d-parsing-snapshot-design.md`](model3d-parsing-snapshot-design.md) | **已实施并验证（2026-12-08）**：纯 Safe Rust 3D 模型解析（`.fbx`/`.glb`/`.gltf`/`.obj`/`.stl`/`.3mf`）、内置 2× SSAA CPU 软件光栅化视觉快照与四视图拼图、schema v9 `item_snapshots`、`iw-asset://localhost/snapshot/...` 协议与桌面全场景预览 |
| [`global-quick-search-design.md`](global-quick-search-design.md) | **已确认并实施（2026-12-07，2026-12-08 补结果区键盘导航）**：全局快捷键（默认 `Alt+Space`）唤出屏幕中间偏上独立快速搜索浮窗、复用主页实时搜索与 Agent 建议、不打开主窗口、ESC 关闭与 5 条纯窗口契约 |
| [`search-first-redesign.md`](search-first-redesign.md) | **已确认设计方案（实施中，2026-12-09 补详情模态窗与文件夹展开）**：搜索优先单主工作区、输入实时混合检索、回车 Agent 深度推荐、左侧搜索历史抽屉、居中详情模态窗、文件夹卡片内联子项展开与多格式 `iw-asset://` 预览 |
| [`semantic-layer-and-validation-design.md`](semantic-layer-and-validation-design.md) | **设计提案（实施中）**：agent 语义层接入、多轮上下文、记忆闭环、敏感信息处理、语义关联与排序、桌面入口与规模化；含真实模型质量 / 真实 WebView / 大规模性能三类验证与任务卡 |
| [`information-butler-design.md`](information-butler-design.md) | 总体方案：产品范围、总体架构、存储模型、解析、RAG、Agent/MCP、安全、性能、测试与里程碑 |
| [`desktop-contract.md`](desktop-contract.md) | **当前桌面契约**：Tauri 89 个 command（81 数据 + 8 纯窗口）、`iw-asset://` 受控资产与 3D 快照协议、144 个 ts-rs 生成类型、`IwError` 映射、启动/退出与安全边界 |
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
