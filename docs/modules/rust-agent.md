# Rust Agent 编排与流式（M5 `iw-agent`）

> 相关设计：[`../rag-agent-mcp-design.md`](../rag-agent-mcp-design.md)、[`../agent-streaming-design.md`](../agent-streaming-design.md)、[`../agent-history-design.md`](../agent-history-design.md)
> 覆盖代码：`crates/iw-agent/`
> 状态：**已交付（2026-11-29，M5 T0–T6 全部通过）**；M7 起桌面/CLI/MCP 已接入（桌面经 `agent_start` + 游标 `agent_events` 轮询，不是 Tauri Channel）。

## 职责与边界

`iw-agent` 负责工具注册/权限/确认/审计、确定性计划、模型有界循环、流式运行与会话历史。依赖 `iw-domain`、`iw-storage`、`iw-rag`，通过 `InfoPort`/`MemoryReadPort` 调用 core；不反向依赖 IwCore 或桌面。

## 关键文件

| 路径 | 当前作用 |
| --- | --- |
| `src/contracts.rs` | 工具/策略/运行/事件/InfoPort 公共契约与校验 |
| `src/lib.rs` | crate 公开出口 |
| `src/registry.rs` | ToolRegistry、权限/确认/参数子集、输出限流与稳定工具 envelope |
| `src/audit.rs` | AgentAuditStore：既有 agent_audit 表的摘要写入与分页读取 |
| `src/engine.rs` | AgentEngine 有界工具循环、流式事件、取消与错误语义 |
| `src/tools.rs` | InfoPort/MemoryReadPort 的真实只读/写/记忆工具与稳定 JSON |
| `src/service.rs` | AgentService auto/llm/deterministic、确定性 search→ask、事件/取消与审计 |
| `src/runs.rs` | AgentRunRegistry：运行生命周期、取消、淘汰、事件/文本/结果上限与关闭 |
| `src/history.rs` | 既有 agent 表的历史仓储、流式启动/完成组合与 UTC/RFC3339 |

## 当前实现

T0 冻结风险、运行状态、模式、事件、ToolSpec、AgentPolicy、ToolContext、ToolOutcome、ToolCallRecord、AgentRunResult、运行页与 InfoPort/MemoryReadPort；保留旧字段和稳定错误码。

### registry 与审计

- 注册顺序稳定、重复名 duplicate_tool；spec 校验名称/risk/scopes/object schema 与审计白名单，parameters_schema 深拷贝为 OpenAI function 形状。调用顺序固定存在→scope→写权限→确认→参数→handler；拒绝/参数错误均不触达 handler。
- 参数只执行 JSON Schema 子集 type/required/properties/additionalProperties/maxLength/maxItems，默认字符串 20000、数组 100、深度≤12；enum/minimum 留 handler。输出先截串、丢列表尾、再退化 output_truncated，稳定 id/ok/code 不截断。
- 工具失败 `output` 为 `{ok:false,error:{code,message,details,operation}}`，工具码 tool_not_found/scope_not_allowed/write_not_allowed/confirmation_required/invalid_arguments/internal_error 属 outcome 层，不扩张 IwError；error 是可选领域错误（拒绝 tool_error/参数 validation_error/内部 internal_error/handler 原码），审计/trace 取工具码。
- AgentAuditStore 复用既有 agent_audit 表，不新增 details 列；成功/错误/拒绝/需确认每次 attempt 写摘要，DB 错误 best-effort 不改变调用成败，调用方校验错仍报错。审计支持 session 过滤、limit 1–200、稳定 created_at/rowid 顺序与重开；白名单/敏感键/路径脱敏覆盖。

### AgentEngine

- 模型回合最多 policy.max_steps（默认 8、1–20），每个工具调用经 registry.invoke，start/end 事件按序，output 原样作为 tool message，trace 使用脱敏摘要。拒绝是普通 tool 数据，不伪造成功。
- 始终优先 chat_stream，on_text 逐段产生 text 事件；非流式 provider 由 trait 默认 fallback 一次交付。工具/回合前后检查取消，llm_cancelled→cancelled并保留已发文本；不重复发终态事件。
- 无 provider/模型错误或 provider panic → llm_unavailable，不泄露异常 payload；空回复 empty_reply；INSUFFICIENT_EVIDENCE 边界为 no_answer；max_steps 保留最后合法 assistant 文本。消息历史含 system/user/assistant/tool 形状，JSON 安全。

### 真实工具与 AgentService

- `build_info_tools` 注册 info_search/info_get/info_ask/info_job_status（info:read），可选 info_capture(low_write)/info_update(high_write, info:write)；update 要 expected_revision，高风险必须确认。memory_find/memory_read 仅 allow_memory 且有 port，scope memory:read，审计只记 limit/offset 与固定错误字段。
- handler 只调 port、返回稳定 JSON，不直接 Db/文件/网络；search/ask/get/job 的字段裁剪和正文/引用上限与 Python 一致，chunk content/秘密不进入工具输出。
- AgentService auto 仅 provider available 时 LLM，否则离线 deterministic；显式 llm 无 provider 为 llm_unavailable。确定性固定 info_search→有证据才 info_ask(extractive)，无证据 no_answer；每步 start/end 事件、最终 text，取消保留已完成 trace。两条路径共用 registry/policy/audit，审计查询默认 50/上限 200。

### 运行注册表与历史

- AgentRunRegistry 用 Mutex+Condvar 管理运行，read 不等待模型，cursor 不重复；run id `run-<uuid>`，未知/过期为 agent_run_not_found，未知 run 的取消视为停止。最多 32、完成保留 5 分钟，先淘汰最旧完成再活动；事件 2000/文本 100k/结果 512KiB，超限按稳定顺序截断/丢 messages/fallback。
- close 设置 closed 后清表再分段等待线程，迟到 append/finish no-op；后续 start/start_worker 返回 `service_closed`，core 在写历史前也检查。worker panic 收敛 llm_unavailable，不泄露异常。registry 不调模型/不写历史，core 负责组合。
- 历史复用 agent_sessions/agent_messages，启动单事务 ensure+用户消息，失败回滚；完成/取消/失败 best-effort 追加 AgentTurn，core 在 publish done 前调用。标题最多 60 Unicode 码点，sequence 同事务分配，列表默认 30/上限 100、按 updated_at/session_id 排序，未知会话 agent_session_not_found，UTC 微秒入库/RFC3339 出口。
- T0 的 AgentRunResult 保持六字段，core facade 另组 mode/citations，不改 registry 契约。

### core 组合（M5 T5）

- `iw-core` 新增 path 依赖与私有 `agent` 模块：`CoreInfoPort` 实现 `InfoPort`，检索/问答复用 core RAG，`capture_text` 复用 core 收入用例，`update_item` 用存储层 revision guard；`MemoryReadPort` 传 `None`，不伪造记忆工具。
- `AgentRuntime` 构造真实 `AgentService`+`AgentAuditStore`+`AgentRunRegistry`，provider 由持久化 `rag_settings` 与 `SecretFile` 独立密钥解析；默认只读，仅 `confirmed_tools` 含 `info_capture`/`info_update` 时构造写入版 service。
- facade：`agent_ask`、`agent_start`/`agent_events`/`agent_cancel`、`agent_audit`、`list_agent_sessions`/`get_agent_session`、`shutdown`。`agent_start` 先单事务写用户消息再起 worker；worker 事件按序追加、终态历史 best-effort 后 `registry.finish`；facade result 补 `mode`/`citations`（不改 `AgentRunResult`），未知 run/会话分别 `agent_run_not_found`/`agent_session_not_found`。
- 历史/运行不进入 item 检索；`agent_ask` 不写历史；`shutdown`/`Drop` 取消并等待在飞运行。

## 不变量与安全约束

1. 默认只读，写工具默认关闭，高风险必须确认；所有调用经 registry，拒绝也写审计。
2. 参数/输出/运行数/事件/文本/结果均有界；秘密、路径、异常 payload 不进日志。
3. 取消保留已发文本；运行/历史不进入普通检索或模型上下文；历史只记录流式运行。
4. 依赖方向不形成 core/agent 环；schema 复用既有 agent 表，不做迁移。
5. facade 只补 wire 字段（mode/citations），不扩张 `AgentRunResult`；未知/过期 run 与未知会话使用稳定错误码。

## 已知限制

registry/审计、引擎、info 工具、运行注册表、历史与 core 组合均已交付并完成 T6 审计。桌面/CLI/MCP 接线在 M7 完成（桌面用游标轮询而非 Tauri Channel）；真实远端 provider 与取消延迟未验证。

## 测试

- 内联 **29**；registry 28、audit 14、engine 27、tools 27、service 20、runs 24、history 22。`iw-agent` 合计 **191 passed / 0 failed / 0 ignored**；运行/历史/引擎/工具/服务定向均通过。
- core 组合（`iw-core` 侧）：`tests/agent.rs` **7** + 内联 **8**；覆盖真库离线 Agent/流式/历史/取消/写确认/冲突/关闭门禁。全仓 **1156 passed / 0 failed / 0 ignored**。
- M5 旧 Python `test_agent_*` 共 **173 个测试函数 / 参数化 249 passed**；桌面 Rust **59 passed / 1 ignored**，前端 **86 passed** 与 typecheck。真实 Channel/远端未验证。

## 变更记录

- 2026-11-29：M8 T1 更新接线状态：桌面/CLI/MCP 已在 M7 接入，桌面流式为 `agent_start` + `agent_events` 游标轮询；涉及 `docs/modules/rust-agent.md`；验证：全仓门禁见 round17。

- 2026-11-29：M5 T6 完成覆盖审计与全量验收：Python Agent **249 passed**、workspace **1156 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**；方案/模块/round14 已更新。真实 Channel/远端未验证。
- 2026-11-29：M5 T5 交付 core Agent 组合与流式 facade（`CoreInfoPort`/`AgentRuntime`/`agent_*`/历史/审计/关闭）；主代理补关闭后新运行 `service_closed` 门禁并移除 OS spawn 错误文本。验证：core **66 passed**、iw-agent **191 passed**、全仓 **1156 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过；真实 provider/桌面 Channel 未验证。
- 2026-11-29：M5 T4 交付 AgentRunRegistry 与历史仓储；验证：runs **24**、history **22**、iw-agent **191**、全仓 **1141 passed**；core/真实桌面未验证。
- 2026-11-29：M5 T3 交付真实 info/写/记忆工具与 AgentService auto/llm/deterministic、确定性计划、事件/取消与审计。验证：iw-agent **135 passed**、全仓 **1085 passed**；core/真实模型未验证。
- 2026-11-29：M5 T2 交付 AgentEngine 有界循环、流式事件与取消/错误语义；验证：engine **27 passed**、iw-agent **83 passed**、全仓 **1033 passed**；真实模型与桌面未验证。
- 2026-11-29：M5 T1 交付 ToolRegistry、权限/确认/参数子集、输出限流与 AgentAuditStore；工具结果码与 IwError 分层保持明确。验证：iw-agent **53 passed**、全仓 **1003 passed**，rustfmt/clippy 通过；引擎/core 未交付。

- 2026-11-29：M5 T0 建立 crate，修正 Risk 排序派生、ToolOutcome 的 IwError 相等性和 AgentMode 默认派生；验证：`scripts\check.cmd -Package iw-agent` → **2 passed**，全仓 `scripts\check.cmd` → **952 passed**；仅契约交付。
