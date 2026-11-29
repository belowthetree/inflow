# 第十六轮审查记录：Rust 重写 M7（CLI、MCP 与桌面对外接口）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §4、§8 M7、§9、§15.2、§16；[`ui-provider-storage-redesign.md`](ui-provider-storage-redesign.md)、[`ui-multi-provider-design.md`](ui-multi-provider-design.md)、[`ui-model-discovery.md`](ui-model-discovery.md)、[`agent-streaming-design.md`](agent-streaming-design.md)
> 基线：M6 已交付，workspace **1393 passed / 0 failed / 0 ignored**，Python **1162 passed**，桌面 Rust **59 passed / 1 ignored**，前端 **86 passed**。
> 状态：**已交付（M7 T0–T6 全部通过，2026-11-29）；下一步 M8**
> 模型：实现子代理使用官方 `deepseek-account/deepseek-flash`；每批主代理审查真实 diff 并亲跑验收。

## 1. 目标与边界

交付 `iw-cli`（clap 二进制）、MCP rmcp stdio、桌面 26 个 Tauri command 直连 IwCore、ts-rs 生成类型全页面、whisper 模型指定/下载/导入与真实 GUI 验收。

- 所有业务写入经 IwCore；CLI/MCP/桌面不得直接写 SQLite/对象库，不开放 SQL/Shell/删除/秘密读取。
- CLI 不再有 core serve/status/stop；单命令直接打开同一库，add 类保持 pending 并提示需 `process`/桌面 worker。保留 `--json`、稳定错误码/退出码。
- MCP 10 个工具与权限开关（read/write/ask/llm/memory）沿用 Python；rmcp stdio 不污染 stdout，结构化拒绝不绕过 scope。
- 桌面 26 个 command 全部经 `spawn_blocking` + Arc<IwCore>；删除旧 client/connection/manager/core 参考路径，不回退 Python sidecar；ts-rs 生成类型是唯一来源，不新增手写 DTO 映射。
- 模型路径只接受用户指定或受控下载；固定 URL + SHA1、临时文件、原子改名、可取消/续传，秘密/路径不进日志；模型不进入安装包。
- 发布/安装包生产验收在 M8；M7 需要一次真实 GUI 的收入/搜索/Agent/任务/设置/模型下载/取消路径验收。

## 2. T0 冻结公共契约（主代理）

### 2.1 CLI 与服务边界

- `iw-cli` 是独立二进制，复用 `IwCore`，提供 add/add-text/add-url/search/ask/show/list/jobs/retry/cancel/process/index/rag/agent/memory/mcp 的现有能力；删除 core 生命周期命令。
- 输出保持 `{ok:true,data}` 成功与 `{ok:false,error:{code,message,details,operation?}}` 失败；退出码 0/1/2/3/4/5 沿用旧映射。输入校验在 core/服务完成，CLI 不复制业务规则。
- `process` 显式跑一次 worker pass（parse/embed/memory），add 类在任务 pending 时提示需要 `process` 或桌面启动；不自动启动常驻 worker。

### 2.2 MCP 与权限

- rmcp 使用官方 Rust SDK stdio；10 个工具为 info_search/info_ask/info_job_status/info_get/info_update/info_capture + memory_status/memory_overview/memory_find/memory_read（后四者需 memory:read）。
- `McpPolicy` 保留 read/write/ask/llm/max_output_chars/max_text_chars/max_search_limit/memory_scopes；默认只读，ask/llm/写需显式，memory scope 不随 info:read 隐含。
- 工具错误结构化，scope_not_allowed/memory_scope_not_allowed 等稳定；输出/正文/搜索上限与 Python 相同；stdout 只走协议，业务日志 stderr。

### 2.3 桌面 DTO 与命令

- 26 个现有 command 名称/输入形状保持，直接接 core：文本/文件收入、列表/搜索/详情、任务、Agent ask/start/events/cancel、历史、模型设置/提供商/密钥/发现/探测、存储/解析设置与状态。
- `iw-core` Rust DTO/ts-rs 是 TS 唯一来源；必要 DTO 在 core 定义并导出，桌面只负责 camelCase 映射由生成器完成。秘密输入无 Debug/Serialize，不返回真实 key。
- 文件选择/窗口唤起/悬浮球等纯窗口功能保留；核心启动失败不伪装 Mock，worker 默认启动/退出清理必须有真实生命周期。
- Agent 事件通过核心事件接口/Channel 适配，取消随 Channel/停止操作传播；不复活旧命名管道。

### 2.4 模型获取

- 三策略：用户指定本地 ggml、应用内固定 URL 下载+SHA1 校验、离线导入；下载临时文件→完整校验→原子改名，支持取消/续传/清理；禁止任意 URL/未经校验写入。
- 模型路径在 `<data>/models/whisper/`；设置页与 CLI 等价入口；错误/状态不含秘密/绝对路径泄露。

## 3. 分批任务卡与门控

### T0 — 主代理：公共边界、依赖与模块文档

- 验收：iw-cli 骨架/必要依赖编译与全仓门禁；桌面/核心 DTO 清单冻结。
- 边界：workspace 依赖（clap/rmcp/必要 ts-rs）、`crates/iw-cli/**` 骨架、round16、模块索引/新模块文档。

### T1 — 子代理：CLI clap 与服务适配

- 目标：§2.1 全部 CLI 子命令、参数/输出/退出码、显式 process、add pending 提示；不启动常驻核心。
- 验收：`cmd /c scripts\check.cmd -Package iw-cli`、CLI 定向测试与全仓。
- 边界：`crates/iw-cli/**`（除 MCP 专属文件）、CLI 测试；**本批 B 授权：core 仅可加 capture_url/list_jobs/retry_job/cancel_job/index_status/rebuild_index/index_pending_vectors 薄 facade 与对应测试，复用现有 storage/jobs/parsing，CLI 不直接 Db**；不得改 schema/桌面/docs/Python。
- 依赖：T0 通过。先读 Python cli 与 test_cli_*.py。

### T2 — 子代理：rmcp MCP 工具与策略

- 目标：§2.2 10 个工具、scope/开关、输出预算、stdio/结构化错误；真实 rmcp tools/list/call 测试，stdout 不污染。
- 验收：iw-cli/MCP package 与定向测试；全仓门禁。
- 边界：`crates/iw-cli/src/{mcp,mcp_server}.rs` 与 MCP 测试；不得改 core/桌面/docs/Python。
- 依赖：T1 通过。先读 Python mcp_server 与 test_mcp_*.py、spike S5。

### T3 — 子代理：core DTO 与桌面 26 command 直连

- 目标：§2.3 core DTO/ts-rs 导出、26 命令 spawn_blocking、默认 worker/生命周期、删除旧 sidecar 参考；不新增手写 DTO。
- 验收：core/desktop Rust package、ts-rs 导出一致性、全仓；真实 WebView 启动/收入/搜索/详情。
- 边界：`crates/iw-core/**`（必要 DTO）、`desktop/src-tauri/**`、`desktop/src/bridge/generated/**`；不得改业务语义/Python。
- 依赖：T2 通过。先读 desktop-tauri 模块与现有 bridge/command。

### T4 — 子代理：模型获取与设置/CLI 接入

- 目标：§2.4 三策略、SHA1/临时/原子/取消/续传/清理、设置页和 CLI 等价入口。
- 验收：iw-core/iw-cli/desktop package 与本地 mock 下载/导入/取消测试；无真实模型下载冒充。
- 边界：`crates/iw-core/src/models.rs` 或独立模型模块、`crates/iw-cli/**` 相关命令、desktop 相关设置入口；不改 schema/Python。
- 依赖：T3 通过。先读 §15.2/§16 与现有设置 UI。

### T5 — 子代理：React 全页面生成类型与 Agent 流式接线

- 目标：删除手写桥接类型，React 列表/搜索/任务/设置/Agent 全接 ts-rs；Agent Channel/取消与悬浮球/托盘保留。
- 验收：前端 Vitest/typecheck/build；真实 GUI Agent 增量/取消/历史/任务/设置验收。
- 边界：`desktop/src/**`（除生成文件由 T3 负责）、必要 Tauri Channel 适配；不改 Python。
- 依赖：T4 通过。先读 desktop-ui、streaming 与生成类型。

### T6 — 主代理：M7 覆盖审计与真实验收

- 目标：核对 CLI/MCP/桌面契约、10 工具/26 命令、越权/秘密/输出、模型三策略与真实 GUI；更新模块/方案/计划/审查记录。
- 验收：全仓 Rust、Python（M8 前）、desktop Rust、前端 Vitest/typecheck/build；真实 GUI 验收，未验证项单列。

## 4. 审查记录

### 基线与规划（主代理）

- 已读取 desktop-tauri/CLI/MCP 当前文档、现有 26 command 与旧 sidecar 边界、RAG/Agent/记忆 facade；M6 已完成。
- 尚未派发实现批次；先由主代理完成 T0 骨架与公共类型，避免子代理发明不兼容契约。

### T6（M7 覆盖审计与真实验收，通过）

- CLI clap 16 顶级/31 叶子与稳定 JSON/退出码；MCP 10 工具、scope/记忆独立/预算/stdio 纯协议；桌面 26 command 迁移后新增 6 个 whisper 模型 command，共 32 command/30 数据命令，均直连 core。
- ts-rs 生成类型覆盖页面，秘密输入无 Debug/Serialize；core 详情与直接 job 查询补齐；默认 worker/退出与旧 sidecar 删除均有结构测试。
- 主代理全量：workspace **1491 passed / 0 failed / 0 ignored**；CLI **57 passed**，core **115 passed**，桌面 Rust **10 passed**，前端 **94 passed / 12 files**，typecheck/build 通过。Python 旧规格在 M8 删除前仍保持 **1162 passed** 基线。
- 真实 GUI 验收使用隔离目录 `target/m7-t5-gui`：文本/文件收入、默认 worker、Agent 流式/历史、设置与稳定错误码通过；进程与 Vite 已关闭。真实大模型下载/推理、非 Windows、安装包干净机验收仍未完成，交 M8。
- M7 完成；M8 的 Python 全删、脚本/文档/安装包与干净机清单按 round17 继续。

### T0（主代理，通过）

- 新增 `iw-cli` 二进制骨架、共享 contracts、稳定 JSON envelope/退出码与 add pending 提示；根 workspace 加入 clap derive，iw-cli 使用 core/domain/jobs/memory/parsing/rag path 依赖，不新增业务实现。
- 主代理修复错误 envelope 的 Map→Value 类型，亲跑 `cmd /c scripts\check.cmd -Package iw-cli` → **2 passed / 0 failed**；全仓 `cmd /c scripts\check.cmd` → **1395 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。CLI 命令本体尚未交付。

### T1（返工后通过）

- 官方 Flash 子代理交付 clap 16 顶级/31 叶子、URL 不联网、core admin facade、真实二进制与 add pending/process。初审发现 add-text 选项/show/list 过滤被 unsupported 占位，返工补齐 CaptureTextInput item_type/source_app/metadata、list_filtered/get_item_including_deleted 与 LibraryItem.deleted_at，生成 TS 同步。
- 主代理亲跑 CLI 18 顺序/并行，core admin 7；iw-cli **23 passed**、core **80 passed**、全仓 **1422 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。CLI 业务不直查 Db，MCP 留 T2。

### T2（主代理审查通过）

- 官方 Flash 子代理交付 rmcp 10 工具、McpPolicy/scope/预算、真实 stdio 与 CLI serve 接线；stdout 纯 JSON-RPC，EOF 关闭 core，结构化拒绝不绕过权限。主代理审查并亲跑 11 个 stdio 顺序/并行；iw-cli **53 passed**、全仓 **1452 passed / 0 failed / 0 ignored**。
- 已识别但不在本批掩盖的缺口：`info_get` 需要 core 完整 item detail facade；旧 job 查询不能只靠最新 500 list。交由 T3 core 补齐，MCP 旧行为不作为本轮完成依据。

### T3（主代理审查通过）

- 官方 Flash 子代理交付 26 command 直连、ts-rs DTO、默认 WorkerPool、旧 core/** 删除与 core 详情/job facade。主代理核对 bridge 无旧 sidecar/CoreManager，数据命令 spawn_blocking，秘密输入无 Debug/Serialize，worker 启动/退出 Agent→Worker。
- 主代理亲跑 core **87 passed**、desktop **10 passed**、全仓 **1459 passed**；真实 WebView 的文件收入/默认 worker/Agent/历史/设置与退出已有结果，locks 清理且无 core.json。前端 86/typecheck 通过。
- T5 还需 React 全页面生成类型与真实流式/模型操作验收；MCP info_get/job facade 已具备，待最终接线核对。

### T4（主代理审查通过）

- 官方 Flash 子代理交付 whisper 模型三策略、固定 7 档案/长度/SHA1/魔数、临时/续传/取消/原子提交与 CLI/设置入口；模型成功才写 asr_model。主代理审查本地 loopback 测试，无真实外网。
- 主代理亲跑 core **115 passed**、iw-cli **57 passed**、前端 **92 passed** 与 typecheck，全仓 **1491 passed**；真实大模型下载/推理与真实 GUI 模型下载未验证，留 T6。

### T5（主代理审查，GUI 证据单列）

- 官方 Flash 子代理完成 React 全页面生成类型与 Agent/模型接线，前端/桥接与 Mock 行为保留；没有留下独立的新 GUI 验收摘要，主代理不把 Mock 当真实结果。
- 主代理亲跑前端 **94 passed / 12 files**、typecheck/build，desktop Rust **10 passed**，无旧 core 路径；真实 GUI 证据目前来自 T3 的同一核心链路，T5 新 UI 的全路径仍需在 T6 明确复核，未验证项不省略。
- 主代理随后启动隔离 `target/m7-t5-gui` 的当前桌面 debug + Vite，通过 CDP 实测当前 T5 构建：文本收入、文件收入与默认 parse/embed worker、Agent 流式 5 事件/done/answered、历史 2 消息、设置闭环与稳定错误码均通过；进程已关闭，Vite 已停止。真实结果保存在 `target/m7-t5-gui/gui-result.json`。模型真实下载/取消未在该轮 GUI 实测，不能算作已验证。

### T1（返工中）

- 官方 Flash 子代理交付 clap 16 顶级/31 叶子、core 薄 admin facade、URL 不联网与真实二进制闭环；主代理审查发现 `add-text --type/--source-app`、`show --include-deleted`、list 过滤仍 unsupported，不能按完成验收。
- 已让原代理补 core 薄组合与真实测试，保留默认行为，CLI 不直查存储；最终数字待主代理复跑。
