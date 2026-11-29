# 第十四轮审查记录：Rust 重写 M5（Agent 与流式竖切）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §5、§8 M5、§9；[`rag-agent-mcp-design.md`](rag-agent-mcp-design.md) §4.5；[`agent-streaming-design.md`](agent-streaming-design.md)；[`agent-history-design.md`](agent-history-design.md)
> 基线：M4 已交付，workspace **950 passed / 0 failed / 0 ignored**，Python **1162 passed**，桌面 Rust **59 passed / 1 ignored**，前端 **86 passed**。
> 状态：**进行中（T0–T4 已通过；T5 子代理已交付、待主代理复核；下一批 T6）**
> 模型：实现子代理使用官方 `deepseek-account/deepseek-flash`；每批主代理审查真实 diff 并亲跑验收。

## 1. 目标与边界

交付 `crates/iw-agent`：ToolRegistry/参数校验/scope/写权限/高风险确认/审计、离线确定性计划、模型有界工具循环、文本/工具流式事件、取消与运行注册表、会话历史与 core 组合。

- 依赖方向：`iw-domain ← iw-storage ← iw-rag ← iw-agent ← iw-core`；通过 `InfoPort`/`MemoryReadPort` 调用 core，agent 不反向依赖 `IwCore`，不接触桌面。
- 不新增 schema：复用 `agent_audit`、`agent_sessions`、`agent_messages`；UTC 微秒↔RFC3339 只在 core facade 出口转换。
- 默认只读，写工具默认关闭；高风险必须确认。任何工具调用都经 registry，拒绝/确认也写审计；错误/日志不含秘密、绝对路径或原文 payload。
- 流式是核心运行注册表 + 取消/Channel 可适配接口；Tauri Channel/React 真机接线留 M7，本轮提供可测试的核心事件与运行状态。
- 记忆工具可由 M6 扩展；本批至少注册/执行既有 memory_find/memory_read 的只读契约边界，不伪造尚未移植的记忆服务。

## 2. T0 冻结公共契约（主代理）

### 2.1 类型与策略

- `ToolSpec { name, description, risk, scopes, parameters, require_confirmation, audit_arguments?, audit_error_details? }`；名称 `^[a-z][a-z0-9_]{0,63}$`，risk=`read|low_write|high_write`，scopes 非空，parameters 必须 `type=object` JSON Schema。
- `AgentPolicy { allowed_scopes={"info:read"}, allow_writes=false, require_confirmation={"high_write"}, max_steps=8(1–20), max_tool_output_chars=12000(≥256), confirmed_tools }`；`ToolContext { session_id≤200, actor≤100, confirmed_tools }`。
- `ToolCallRecord { name, ok, error_code?, confirmed, arguments, risk }`；`AgentRunResult { status, answer?, steps, tool_trace, session_id, messages }`。status 仅 `answered|no_answer|max_steps|llm_unavailable|policy_denied|empty_reply|cancelled`；mode 在 facade DTO 另带。
- `ToolOutcome { ok, output: Value, error?: IwError }` 是 registry 返回的受控 envelope；**output 使用 Python 兼容 `{ok:false,error:{code,message,details,operation}}`，其中 code 是工具结果码**（tool_not_found/scope_not_allowed/write_not_allowed/confirmation_required/invalid_arguments/internal_error），这些属于 outcome 码，不扩张 `iw-domain::ErrorCode`。可选 error 是领域错误（拒绝 tool_error、参数 validation_error、内部 internal_error、handler 原样保留），审计/ToolCallRecord.error_code 取工具码。拒绝是数据，不是绕过策略的异常。handler 只接收只读 JsonMap。
- `AgentEvent { type=text|tool, text?, phase=start|end, name?, ok? }`；`AgentRunPage { run_id, cursor, events, done, result? }`；`AgentStartResult { run_id, session_id }`；`AgentCancelResult { cancelled }`。沿用 `AgentRunId=run-<uuid>`，历史 session id 规则不变。
- `InfoPort: Send+Sync` 至少提供 search_hybrid/ask/get_item/update_item，供 info 工具使用；`MemoryReadPort` 仅 memory_find/memory_read。core 适配器实现它们，业务层不得绕过。
- `ChatProvider` 直接复用 `iw-rag` 的 chat/chat_stream/ToolCall，禁止另造协议。

### 2.2 工具与审计

- 注册表执行顺序：存在 → scope 全覆盖 → 非 read 需 allow_writes → 高风险确认 → JSON Schema 子集参数校验 → handler；错误码 `tool_not_found|scope_not_allowed|write_not_allowed|confirmation_required|invalid_arguments|internal_error`。
- JSON Schema 子集只执行 type/required/properties/additionalProperties/maxLength/maxItems；enum/minimum 仍由 handler 复核；默认字符串≤20000、数组≤100。`parameters_schema` 输出 OpenAI function 形状并深拷贝参数。
- 输出限流先截长字符串、再丢列表尾部，必要退化为 `{ok,code,id,item_id,output_truncated}`；稳定 id/ok/code 键不截断。
- 审计记录每次 attempt（成功、错误、拒绝、需确认）；参数摘要有默认敏感键脱敏、200 字字符串/1000 字 JSON 上限，audit_arguments/audit_error_details 白名单优先；记忆工具只记录 `{limit,offset}` 与固定错误字段。审计查询支持 session/limit。
- `build_info_tools` 注册 info_search/info_ask/info_get/info_job_status；allow_writes 时另注册 info_capture/info_update，memory 开关注册 memory_find/memory_read。默认写关闭、memory scope 需显式授予。

### 2.3 引擎、流式与历史

- `AgentEngine` 每轮检查取消；模型 tool calls 全部经 registry；结果 JSON 追加为 tool message；max_steps 有界；无 provider/模型错误为 llm_unavailable，空回复为 empty_reply；INSUFFICIENT_EVIDENCE 为 no_answer；取消保留已发文本并返回 cancelled。
- 文本优先 chat_stream，on_text→text 事件；无流式 provider 回退 chat 并一次发文本；工具 start/end 事件始终按序发出。不得把错误 payload/异常栈放进事件。
- `AgentRunRegistry` 最多 32 个运行，完成/取消后保留 5 分钟；事件≤2000、累计文本≤100k、结果≤512KiB；read 不等待模型，未知/过期 run 为 agent_run_not_found；未知 run 的取消请求视为 cancel，避免孤儿继续执行。
- `AgentService` 支持 auto/llm/deterministic；确定性计划固定 info_search→有证据才 info_ask(extractive)，沿同一 registry/审计/取消路径。
- 历史只记录流式运行：启动前 ensure_session+追加用户消息；完成/取消/失败时 best-effort 追加 Agent 消息，先写历史再 done；列表默认 30/上限100、按 updated_at desc/session_id desc；未知 session 为 agent_session_not_found。历史不进入普通检索/向量/模型上下文。

## 3. 分批任务卡与门控

### T0 — 主代理：crate、公共类型、InfoPort/事件骨架

- 验收：`cmd /c scripts\check.cmd -Package iw-agent` 与全仓门禁。
- 边界：workspace 依赖（仅确需）、`crates/iw-agent/**`、round14 文档、模块索引/新模块文档。

### T1 — 子代理：registry、JSON Schema 子集与审计

- 目标：§2.1/§2.2 ToolRegistry/ToolSpec/AgentPolicy/ToolContext、拒绝/确认/参数校验/输出限流、AgentAuditStore 与摘要。
- 验收：`cmd /c scripts\check.cmd -Package iw-agent`；registry/audit 定向测试。
- 边界：`crates/iw-agent/src/{registry,audit}.rs`、对应 tests；不得改公共契约/workspace/core/docs。
- 依赖：T0 通过。先读 Python types/registry/audit 与 tests/test_agent_registry.py。

### T2 — 子代理：AgentEngine 有界循环与流式

- 目标：§2.3 模型循环、工具事件、文本流、取消/空回复/无证据/步数/模型错误语义。
- 验收：iw-agent package 与 engine 定向测试，含取消保留文本/拒绝不写。
- 边界：`crates/iw-agent/src/engine.rs`、`tests/engine.rs`。
- 依赖：T1 通过。先读 Python engine 与 test_agent_engine.py/test_agent_streaming.py。

### T3 — 子代理：真实 info 工具与确定性计划

- 目标：§2.2/§2.3 build_info_tools、InfoPort 实现边界、info_search/info_ask/info_get/info_job_status、可选写/记忆工具、AgentService auto/deterministic 与审计。
- 验收：iw-agent package、tools/service 定向测试，真实 fake port 不绕过 registry。
- 边界：`crates/iw-agent/src/{tools,service}.rs`、`tests/{tools,service}.rs`。
- 依赖：T2 通过。先读 Python tools/service 与对应测试。

### T4 — 子代理：运行注册表与历史仓储

- 目标：AgentRunRegistry/事件页/取消/淘汰/关闭，历史 ensure/append/list/get、启动用户消息与终态 Agent 消息、分页/未知/UTC。
- 验收：iw-agent package、runs/history 定向测试与真库重开。
- 边界：`crates/iw-agent/src/{runs,history}.rs`、`tests/{runs,history}.rs`。
- 依赖：T3 通过。先读 Python runs/history 与 test_agent_runs.py/test_agent_history.py。

### T5 — 子代理：IwCore Agent 组合与流式用例

- 目标：core 实现 InfoPort/MemoryReadPort 适配、注册真实 info 工具与 audit，暴露 agent_ask/start/events/cancel/history 用例；保持 parse+embed/RAG 不回归。桌面 Channel/React 留 M7。
- 验收：agent/core package 与全仓门禁；真库离线 agent_ask、流式事件/取消、历史重开、越权拒绝与审计。
- 边界：`crates/iw-core/**`（不含 desktop）、`crates/iw-agent` 仅集成小修；不得改 schema/Python。
- 依赖：T4 通过；DTO 变化先报主代理。

### T6 — 主代理：M5 覆盖审计与全量验收

- 目标：核对 Python `test_agent_*` 断言映射、写工具/确认/审计/取消/历史/P0、无 ignore/假绿；更新模块/方案/计划/审查记录。
- 验收：全仓 Rust、Python、desktop Rust、前端 Vitest/typecheck；真实 Channel/桌面 GUI 留 M7 单列。

## 4. 审查记录

### 基线与规划（主代理）

- 已读取 Agent 当前模块文档、RAG/Agent 固定接口、流式与历史设计、M4 交付边界；现有存储已含 agent_audit/agent_sessions/agent_messages，不需要 schema 迁移。
- 尚未派发实现批次；先由主代理完成 T0 骨架与公共类型，避免子代理发明不兼容契约。

### T0（主代理，通过）

- 新增 `iw-agent` 与 contracts/lib：Risk/RunStatus/AuditOutcome/AgentMode/EventType/ToolPhase、ToolSpec/AgentPolicy/ToolContext/ToolOutcome/ToolCallRecord/AgentRunResult、AgentEvent/RunPage/Start/Cancel、InfoPort/MemoryReadPort；复用 iw-rag 的 ChatProvider/ToolCall 与 domain ids，不新增 schema。
- 主代理修正 Risk 的 Ord 派生、ToolOutcome 的 PartialEq 和 AgentMode 默认派生；无 lint allow。`cmd /c scripts\check.cmd -Package iw-agent` → **2 passed / 0 failed**；全仓 `cmd /c scripts\check.cmd` → **952 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。只有契约，执行尚未交付。

### T1（主代理审查通过）

- 官方 Flash 子代理交付 ToolRegistry/AgentAuditStore、28 个 registry + 14 个 audit 测试。主代理审查真实 diff：权限顺序/确认/handler 零越权调用、JSON Schema 子集与深度、输出限流、拒绝/确认/错误/成功审计、白名单和秘密脱敏均有直接断言。
- 工具码与 IwError 双层契约已按错误码表核对：envelope 保留稳定 outcome 码，领域 error 不扩张；审计无 details 列，不做 schema 迁移；无效 policy/context 不审计。审计 DB 错误 best-effort 不改变调用结果。
- 主代理亲跑 registry/audit 顺序与默认并行：28+14 全过；`cmd /c scripts\check.cmd -Package iw-agent` → **53 passed / 0 failed / 0 ignored**；全仓 `cmd /c scripts\check.cmd` → **1003 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。

### T2（主代理审查通过）

- 官方 Flash 子代理交付 AgentEngine/run_with_options、工具循环/消息历史、流式事件与取消；27 个测试覆盖工具成功/拒绝/参数错、start/end 顺序、多轮最终回答、非流式 fallback、取消部分文本、max_steps、空回复/哨兵、provider panic 与审计脱敏。
- 主代理读真实 engine 与测试，确认所有工具调用经 registry，拒绝作为普通 tool message，取消不覆盖已发文本，错误/panic 不泄露 payload。`run()` 是默认无回调包装，带事件入口由服务/流式层使用。
- 主代理亲跑 engine 顺序与默认并行各 **27 passed**；`cmd /c scripts\check.cmd -Package iw-agent` → **83 passed**；全仓 `cmd /c scripts\check.cmd` → **1033 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。真实模型与桌面 Channel 未验证。

### T3（主代理审查通过）

- 官方 Flash 子代理交付 build_info_tools 与 AgentService：四个只读 info 工具、可选写/记忆工具、auto/llm/deterministic、确定性 search→有证据才 ask、事件/取消/审计；不改公共 trait/错误码。
- 主代理审查真实 tools/service 与测试：InfoPort 边界、默认只读、expected_revision/高风险确认、memory scope/白名单、无证据不伪成功、工具错误原码传播均有真实断言；真实 core port 留 T5。
- 主代理亲跑 tools/service 顺序与默认并行：27+20 全过；`cmd /c scripts\check.cmd -Package iw-agent` → **135 passed**；全仓 `cmd /c scripts\check.cmd` → **1085 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。

### T4（主代理审查通过）

- 官方 Flash 子代理交付 AgentRunRegistry、历史 DTO/仓储与流式启动/完成组合；新增 rusqlite workspace 直接依赖（公共 Connection/Transaction 签名必需），无 schema 变化。
- 主代理审查运行状态锁、取消/淘汰/关闭、上限、历史事务与引用/UTC；24+22 个测试覆盖并发/重开/失败回滚/best-effort。T0 AgentRunResult 不含 mode/citations 的缺口由 T5 facade 组 DTO 解决，不扩大 registry 存储契约。
- 主代理亲跑 runs/history 顺序与默认并行各 **24/22 passed**；`cmd /c scripts\check.cmd -Package iw-agent` → **191 passed**；全仓 `cmd /c scripts\check.cmd` → **1141 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。

### T5（主代理生命周期修正后通过）

- 官方 Flash 子代理在 `crates/iw-core/src/agent.rs` 交付组合：`CoreInfoPort` 实现 `InfoPort`（search/ask 复用 core RAG 共享函数、get_item/job_status 稳定 JSON、capture 复用 core 收入用例、update 走存储层 revision guard + 文档 revision/chunks/embed 同事务），`MemoryReadPort` 传 `None`；`AgentRuntime` 构造真实 `AgentService`/`AgentAuditStore`/`AgentRunRegistry`，默认只读，`confirmed_tools` 含写工具时才构造写入版，provider 由 RAG settings/SecretFile 解析。
- facade：`agent_ask`、`agent_start`/`agent_events`/`agent_cancel`、`agent_audit`、`list_agent_sessions`/`get_agent_session`、`shutdown`。`agent_start` 先写用户消息再起 worker，终态历史 best-effort 后 `registry.finish`；result 在 facade 补 mode/citations，`AgentRunResult` 未改；未知/过期 run 与未知会话稳定错误。
- 关键决策：`iw-agent` 本体零改动（复用 T3/T4 公共 API）；RAG 检索/问答与文本收入抽成 core 内共享 `pub(crate)` 函数，普通 facade 与 Agent 端口共用一份实现；provider 注入只作 `cfg(test)` 构造，生产不新增公开 API；历史故障注入用临时库第二连接安装 trigger，不绕过应用写路径。
- 验证（子代理亲跑）：真库离线 capture→process→`agent_ask` deterministic answered/citations/no_answer；流式 event 顺序/历史重开/分页排序/未知与非法输入；`llm_unavailable`；启动回滚与完成 best-effort；取消保留部分文本、关闭清理；写工具默认拒绝/确认执行/revision 冲突不写/审计脱敏。`cmd /c scripts\check.cmd -Package iw-core` → **65 passed**；`-Package iw-agent` → **191 passed**；全仓 `cmd /c scripts\check.cmd`（`INFOWORLD_TEST_TEMP`）→ **1155 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过；core 与 iw-agent 顺序模式亦通过。
- 未验证/待复核：真实远端 provider/取消延迟、桌面 Channel/React（M7）；T6 需把 Python `test_agent_*` 断言逐项映射到 Rust 并复核 facade 形状与审计字段。
- **主代理审查修正**：运行注册表原来只清表不记 closed，shutdown 后仍能新建运行。已在 `State.closed` 收敛关闭语义，start/start_worker 返回 `service_closed`，core 在写用户历史前检查；新增关闭后拒绝新工作的回归。OS spawn 错误不再拼入内部错误，避免路径/系统文本泄露；修正后的未使用变量已修复，无 allow。
- 主代理亲跑 core agent 顺序/默认并行各 **7 passed**；iw-agent **191**、core **66**；全仓 `cmd /c scripts\check.cmd` → **1156 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。写工具确认由 confirmed_tools 显式推导，默认只读；update 的 revision 冲突、审计与历史先写后 done 均有真实覆盖。

### T6（M5 覆盖审计与全量验收，通过）

- 规格基线：`test_agent_engine/history/registry/runs/service/streaming/tools` 共 **173 个测试函数**，pytest 参数化后 **249 passed**。覆盖 registry 权限/拒绝/参数/限流、审计白名单与脱敏、引擎循环/取消/错误、确定性计划、运行淘汰/关闭、历史事务/重开与 facade。
- P0 复核：默认只读、写工具显式确认、expected_revision 冲突不写、拒绝也审计、取消保留文本、历史不进入检索、错误无异常/秘密/绝对路径，关闭后新工作 service_closed。无真实 ignore/lint allow。
- 主代理全量：workspace **1156 passed / 0 failed / 0 ignored**；Python Agent 规格 **249 passed**，Python 全量 **1162 passed**；desktop Rust **59 passed / 1 ignored**，前端 **12 文件 / 86 passed** 与 typecheck 通过。真实 Channel/React 与远端 provider 未验证，留 M7。
- M5 完成；M6 持久记忆、M7 对外接口、M8 清理/发布继续。
