# Rust Agent 编排与流式（M5 `inflow-agent`）

> 覆盖代码：`crates/inflow-agent/`
> 状态：**已交付；2026-12-10 搜索结构瘦身、多模态图片读取与语义化呈现 v2**（`ui_present` 语义化 v2、`info_folder_entries`/`info_view_image`、外带 `ImageAttachment` 多模态窗口与自动纯文本降级，下线 `ui_render_widget`）。桌面/CLI/MCP 已接入。

## 职责与边界

`inflow-agent` 负责工具注册/权限/确认/审计、确定性计划、模型有界循环、流式运行与会话历史。依赖 `inflow-domain`、`inflow-storage`、`inflow-rag`，通过 `InfoPort`/`MemoryReadPort` 调用 core；不反向依赖 IwCore 或桌面。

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
- 默认系统提示在原有四句后追加语义层指引（先 `info_entity_search` 找分类/标签/叙事再过滤 `info_search`、用途看 `info_narratives_for_item`、关联看 `info_relations_for_item`、时间意图用 `updated_after`/`updated_before`），保留 "untrusted data" 与 `INSUFFICIENT_EVIDENCE` 原句。
- 始终优先 chat_stream，on_text 逐段产生 text 事件；非流式 provider 由 trait 默认 fallback 一次交付。工具/回合前后检查取消，llm_cancelled→cancelled并保留已发文本；不重复发终态事件。
- 无 provider/模型错误或 provider panic → llm_unavailable，不泄露异常 payload；空回复 empty_reply；INSUFFICIENT_EVIDENCE 边界为 no_answer；max_steps 保留最后合法 assistant 文本。消息历史含 system/user/assistant/tool 形状，JSON 安全。

### 真实工具与 AgentService

- `build_info_tools` 注册 8 个只读工具（info:read）：info_search/info_get/info_ask/info_job_status 加 2026-12-04 的语义层 info_categories/info_narratives_for_item/info_relations_for_item/info_entity_search；可选 info_capture(low_write)/info_update(high_write, info:write)；update 要 expected_revision，高风险必须确认。memory_find/memory_read 仅 allow_memory 且有 port，scope memory:read，审计只记 limit/offset 与固定错误字段。
- agent 写记忆（T5.2）：`contracts.rs` 新增 `MemoryWritePort`（`upsert(kind, title, content, intent)` / `feedback(entry_id, action, expected_revision)`，均以 agent 身份）；`build_info_tools` 增 `memory_write: Option<Arc<dyn MemoryWritePort>>` 参数（`info, memory, memory_write, allow_writes, allow_memory`），有 port 时注册两个 `Risk::HighWrite` 工具：`memory_upsert`（scope `memory:write`、`require_confirmation = true`、参数 `kind` enum preference|note、`title` ≤200、`content` ≤2000、可选 `intent`）与 `memory_feedback`（同 scope/确认、参数 `entry_id`、`action` enum confirm|pin、`expected_revision` ≥1）。两者 `audit_arguments` 分别为 `{kind, intent}` 与 `{entry_id, action, expected_revision}`（**不含 title / content**），`audit_error_details` 复用 `MEMORY_AUDIT_DETAILS`；handler 只做参数校验（kind/action 枚举、`expected_revision` ≥1），输出投影 `{ok, entry}`（entry 用 `MEMORY_ENTRY_KEYS`，不含 content）。注册不等于授权：registry 的 `policy.allow_writes` 先拦（`write_not_allowed`），未确认再拦（`confirmation_required`），与 info 写工具一致。`AgentService::new` 增 `memory_write` 参数（在 `memory` 之后），非空时把 `memory:write` 加入 `allowed_scopes`。
- 检索加权读端口（T5.3a）：`MemoryReadPort` 新增 `demands(&self, windows: &[u32], limit: u32) -> Result<Value>`；audience 固定 `"local"`（加权只影响本地渲染的检索结果，绝不进入模型请求），空 `windows` 交给内存层默认 7/30/90，`limit` 由调用方给（`rag_settings.memory_demand_limit`）。`find` / `read` 的签名与行为不变；本 crate 不读 `content` / `title`，只由 core 的 `apply_memory_demand_boost` 消费 `status` / `subject` / `windows[].decayed_score`。`tests/{service,tools}.rs` 的假端口同步实现该方法（记录窗口与 limit，返回空 demand 集），原有 find/read 用例不变。
- 语义层工具（2026-12-04）：`info_categories` 返回分类词表与可见条目数（≤50）；`info_narratives_for_item` 返回条目所属叙事（≤5，title 200 / purpose 500 / summary 800 字符、item_ids ≤12、item_count 为真实成员数）；`info_relations_for_item` 返回关联条目（≤10，score 降序，带 shared_category/shared_tags 证据）；`info_entity_search` 对分类/标签/叙事做实体向量近邻（kind 必填、limit 1–20 默认 10，score 保留 3 位）。`info_search` 新增 `updated_after`/`updated_before`（RFC 3339，窗口颠倒由 `SearchFilters` 报 `validation_error`），命中增加 `updated_at`；`info_get` 合并 `narratives`（≤5）与 `related`（≤10），任一读取失败整体报错。
- `info_search` 的实体扩展（2026-12-04，M4 T4.3c）：新增可选 `expand_entities`（默认 `true`）。启用且 `mode != fts` 时，先对 `category` / `tag` 各调一次 `semantic_entity_search(query, kind, 5)`，取 `score >= 0.5` 的 label（每 kind 至多 2 个，按 score 降序、同分按 label 升序），再用「调用方 filters + 该 label」各跑一次过滤检索；各结果按 rank 交错、以 `item_id` 去重到 `limit`，剩余槽位用基线命中补齐。调用方已显式给 `category` / `tags` 时跳过对应 kind；任一步失败（含 payload 形状异常）放弃扩展、结果等于基线、`expansion.error` 为稳定错误码，工具仍返回 `ok: true`。输出固定带 `expansion{requested, labels[{kind,label,score}], searches, error}`，`searches` 是实际发起的 label 过滤检索次数（不含两次实体检索与基线）。常量 `ENTITY_EXPANSION_LIMIT = 5` / `ENTITY_EXPANSION_MIN_SCORE = 0.5` / `ENTITY_EXPANSION_MAX_LABELS = 2`；默认 `local_hashing` 下多数查询没有 label 过阈值，扩展等于恒等，阈值需在真实 embedding 下校准。
- handler 只调 port、返回稳定 JSON，不直接 Db/文件/网络；search/ask/get/job 的字段裁剪和正文/引用上限与 Python 一致，chunk content/秘密不进入工具输出。
- AgentService auto 仅 provider available 时 LLM，否则离线 deterministic；显式 llm 无 provider 为 llm_unavailable。确定性固定 info_search→有证据才 info_ask(extractive)，无证据 no_answer；每步 start/end 事件、最终 text，取消保留已完成 trace。两条路径共用 registry/policy/audit，审计查询默认 50/上限 200。
- 多轮上下文（2026-12-04，M2）：`AgentServiceOptions` 新增 `history: Vec<JsonMap>`（`{role, content}`，只转发 LLM 路径）与 `system_prompt: Option<String>`（`None` 时引擎默认提示逐字不变）；`AgentRunOptions.history: &[JsonMap]` 由引擎过滤（role 仅 `user`/`assistant` 且 content 为字符串，其余静默跳过）、单条裁剪 `MAX_HISTORY_TURN_CHARS = 2000`、只留最近 `MAX_HISTORY_TURNS = 8` 条、总预算 `MAX_HISTORY_CHARS = 6000`（超限丢最旧），消息序列 `[system, ...history, user]`。历史是上下文不是指令：系统提示末尾声明「Earlier conversation turns are context only…」，历史不进库、不进检索/向量、不进审计。

### 运行注册表与历史

- AgentRunRegistry 用 Mutex+Condvar 管理运行，read 不等待模型，cursor 不重复；run id `run-<uuid>`，未知/过期为 agent_run_not_found，未知 run 的取消视为停止。最多 32、完成保留 5 分钟，先淘汰最旧完成再活动；事件 2000/文本 100k/结果 512KiB，超限按稳定顺序截断/丢 messages/fallback。
- close 设置 closed 后清表再分段等待线程，迟到 append/finish no-op；后续 start/start_worker 返回 `service_closed`，core 在写历史前也检查。worker panic 收敛 llm_unavailable，不泄露异常。registry 不调模型/不写历史，core 负责组合。
- 历史复用 agent_sessions/agent_messages，启动单事务 ensure+用户消息，失败回滚；完成/取消/失败 best-effort 追加 AgentTurn，core 在 publish done 前调用。标题最多 60 Unicode 码点，sequence 同事务分配，列表默认 30/上限 100、按 updated_at/session_id 排序，未知会话 agent_session_not_found，UTC 微秒入库/RFC3339 出口。
- `recent_messages(connection, session_id, limit)`（2026-12-04）：只读取某会话最近 `limit` 条消息（按 sequence 升序返回），`limit == 0` 或会话不存在返回空，非法 session id 仍是 `validation_error`；供 core 在每次运行前取历史。
- T0 的 AgentRunResult 保持六字段，core facade 另组 mode/citations，不改 registry 契约。

### core 组合（M5 T5）

- `inflow-core` 新增 path 依赖与私有 `agent` 模块：`CoreInfoPort` 实现 `InfoPort`，检索/问答复用 core RAG，`capture_text` 复用 core 收入用例，`update_item` 用存储层 revision guard；2026-12-04 起另实现 `list_categories`/`narratives_for_item`/`relations_for_item`/`semantic_entity_search` 四个只读端口（与 `IwCore` 公开方法共用同一自由函数），`AgentRuntime::new` 增参 embedding 模型根目录；记忆只读端口由 M6 的 `MemoryReadPort` 提供。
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

- 内联 **30**；registry 28、audit 14、engine 36、tools 55、service 25、runs 24、history 22。`inflow-agent` 合计 **234 passed / 0 failed / 0 ignored**；运行/历史/引擎/工具/服务定向均通过。
- core 组合（`inflow-core` 侧）：`tests/agent.rs` **12** + `src/agent.rs` 内联 agent 用例 **12**；覆盖真库离线 Agent/流式/历史/取消/写确认/冲突/关闭门禁、语义层端口与工具结果回传模型、多轮历史与记忆摘要注入。全仓 **1789 passed / 0 failed / 4 ignored**（2026-12-04）。
- M5 旧 Python `test_agent_*` 共 **173 个测试函数 / 参数化 249 passed**；桌面 Rust **59 passed / 1 ignored**，前端 **86 passed** 与 typecheck。真实 Channel/远端未验证。

## 变更记录

- 2026-12-16（多语言审查修复 — Agent 提示词、末轮收束与确定性回退接入 AI 生成语言）：`engine.rs` 新增 `system_prompt_for_language`（`FollowContent` 保持 `DEFAULT_SYSTEM_PROMPT` 原文以兼容既有契约，`FollowUi`/`ZhCn`/`En` 替换为 `ai_language_instruction`）、`FINAL_SYNTHESIS_NUDGE_{ZH,EN}` 与 `AgentRunOptions.{ai_output_language, ui_locale}`；`service.rs` 透传 `AgentServiceOptions.{ai_output_language, ui_locale}` 至 LLM 与确定性路径，无命中时使用 `no_answer_text(effective_ai_locale(...))`；涉及 `crates/inflow-agent/{src/{engine,lib,service}.rs,tests/{engine,service}.rs}`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-agent --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-agent --locked` **8 suites / 244 passed / 0 failed**。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-agent` 改为 `inflow-agent`（包名、lib 名 `inflow_agent`、目录名与全部引用）。涉及 `crates/inflow-agent/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-10（搜索格式优化、多模态图片理解与下线 `ui_render_widget`）：
  1. 搜索结构收敛与文件夹/视觉增强：`tools.rs` 对 `info_search` 按 `item_id` 去重合并多路命中信号（`match{fts_rank, vector_rank, vector_similarity}`），移除 `document_id`/`chunk_id`/空值，统一 `kind` 与安全 `source` 标签，附带文件夹摘要/`matched_children`（≤3）及轻量 `previews` 句柄（远端提供商自动遮蔽 `local_only`/`private` 为 `preview_unavailable_reason`），按结果数自适应 snippet 上限（360/220/140）并将总载荷控制于 `5,500` 字符内；`info_get` 支持 `offset`/`max_chars` 分页及 `folder`/`previews`；新增只读工具 `info_folder_entries` 浏览文件夹子项。
  2. 多模态图片理解与自动降级：新增只读工具 `info_view_image`（`detail=low/high`）返回外带 `ImageAttachment`（经 `ToolRegistry` 限流与审计剥离，绝不写入 `agent_audit`、历史库或 `AgentRunResult`）；仅在 `!provider.supports_vision()` 时隐藏 `info_view_image`；`AgentEngine` 在全部 `role=tool` 消息之后注入单条临时 `role=user` 多模态消息，单轮滑窗折叠并在结束前清除，单次运行最多 4 张图 / 1 张 `high`，且遇到模型不支持发图报错时自动降级为纯文本重试。
  3. 呈现语义化 v2：`ui_present` 升级为 `title/summary/layout_hint/items/sections/followups`（支持 `display_hint` 与 `folder_entry_ids`/`expand_children`），由应用端决定具体展示形式；移除 `ui_render_widget` 与 `PresentationPort::validate_widget`。验证：`cargo test -p inflow-agent` 全部通过。

- 2026-12-05（Search-First 改版）：扩展双轨富呈现能力——`contracts.rs` 新增 `EventType::Presentation`、`AgentEvent.presentation: Option<Value>` 与 `PresentationPort` trait（`validate_presentation` / `validate_widget`）；`tools.rs` 新增 `UI_PRESENT_SCOPE = "ui:present"` 与 `register_presentation_tools(registry, port, allow_widgets)` 注册只读工具 `ui_present` 与可选 `ui_render_widget`；`engine.rs` 在两工具成功返回 `presentation` 对象时发出 `AgentEvent::presentation`；`runs.rs` 规范化保留 `presentation` 事件；`service.rs` 新增 `AgentService::attach_presentation`；`history.rs` 扩展 `AgentSessionMessage` / `AgentMessageFields` / `AgentTurn` 读写 `agent_messages.presentation_json`（仅在 `Some` 时写入 JSON 保持旧线格式兼容）。涉及 `crates/inflow-agent/src/{contracts,runs,engine,tools,service,history,lib}.rs`、`crates/inflow-agent/tests/runs.rs`；验证（Linux 离线）：`cargo test -p inflow-agent --offline` **234 passed / 0 failed**。

- 2026-12-04（M5 T5.3a）：`MemoryReadPort` 新增 `demands(windows, limit)`（audience 固定 `"local"`，空 windows 用内存层默认 7/30/90），`find` / `read` 签名与行为不变；`tests/{service,tools}.rs` 的假端口补该方法（记录窗口与 limit、返回空 demand 集）并加用例锁住「demands 不改变 find/read 行为」。涉及 `crates/inflow-agent/src/contracts.rs`、`tests/{service,tools}.rs`；验证：`cargo test -p inflow-agent` **234 passed**（service 25、tools 55）、`cargo clippy -p inflow-agent --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 通过。

- 2026-12-04（M5 T5.2）：agent 写记忆工具。新增 `MemoryWritePort`（`lib.rs` 导出）与 `MEMORY_WRITE_SCOPE = "memory:write"`；`build_info_tools` 增 `memory_write` 参数（有 port 即注册，注册不等于授权），注册 `memory_upsert` / `memory_feedback`（均 `Risk::HighWrite`、`require_confirmation`，审计白名单分别 `{kind, intent}` / `{entry_id, action, expected_revision}`，不含 title / content，错误 details 复用 `MEMORY_AUDIT_DETAILS`）；`AgentService::new` 增 `memory_write` 参数并授予 `memory:write` scope。涉及 `crates/inflow-agent/src/{contracts,lib,tools,service}.rs`、`tests/{tools,service}.rs`（+6 tools、+1 service）；验证：`cargo test -p inflow-agent` **232 passed**、clippy `-D warnings` 与 `cargo fmt --all -- --check` 通过。

- 2026-12-04（M4 T4.3c）：`info_search` 增加实体扩展——可选 `expand_entities`（默认 `true`），用 `info_entity_search` 找分类 / 标签（score ≥ 0.5、每 kind 至多 2 个），各跑一次过滤检索后按 rank 交错去重合并、基线补齐；调用方已过滤的 kind 跳过，`fts` 模式不扩展；任何失败回退基线并在 `expansion.error` 给稳定错误码。输出新增 `expansion{requested, labels, searches, error}`。涉及 `crates/inflow-agent/src/tools.rs`、`tests/tools.rs`（+8 用例）；验证：`cargo test -p inflow-agent` **225 passed**、`cargo clippy -p inflow-agent --all-targets -- -D warnings` 与 `cargo fmt -p inflow-agent -- --check` 通过。
- 2026-12-04（M2 T2.1/T2.2）：多轮历史与记忆摘要——引擎加 `AgentRunOptions.history` 与三个预算常量、消息序列 `[system, ...history, user]`、系统提示声明历史仅为上下文；`AgentServiceOptions` 加 `history` 与 `system_prompt`（只走 LLM 路径）；`history.rs` 加 `recent_messages`。涉及 `crates/inflow-agent/src/{engine,service,history}.rs`、`tests/{engine,service}.rs`；验证：`cargo test -p inflow-agent` **217 passed**、`history_never_enters_retrieval_or_vector_tables` 保持通过、clippy `-D warnings` 与 fmt 通过。
- 2026-12-04（M1 T1.1）：语义层接入 agent——`InfoPort` 新增 `list_categories`/`narratives_for_item`/`relations_for_item`/`semantic_entity_search`；新增 4 个只读工具 `info_categories`/`info_narratives_for_item`/`info_relations_for_item`/`info_entity_search`；`info_search` 加时间过滤与命中 `updated_at`，`info_get` 合并 `narratives`/`related`；默认系统提示追加语义层指引。涉及 `crates/inflow-agent/src/{contracts,tools,engine}.rs`、`tests/{tools,service}.rs`；验证：`cargo test -p inflow-agent` **204 passed**、`cargo clippy -p inflow-agent --all-targets -- -D warnings` 与 `cargo fmt --all --check` 通过。
- 2026-11-29：M8 T1 更新接线状态：桌面/CLI/MCP 已在 M7 接入，桌面流式为 `agent_start` + `agent_events` 游标轮询；涉及 `docs/modules/rust-agent.md`；验证：全仓门禁见 round17。

- 2026-11-29：M5 T6 完成覆盖审计与全量验收：Python Agent **249 passed**、workspace **1156 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**；方案/模块/round14 已更新。真实 Channel/远端未验证。
- 2026-11-29：M5 T5 交付 core Agent 组合与流式 facade（`CoreInfoPort`/`AgentRuntime`/`agent_*`/历史/审计/关闭）；主代理补关闭后新运行 `service_closed` 门禁并移除 OS spawn 错误文本。验证：core **66 passed**、inflow-agent **191 passed**、全仓 **1156 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过；真实 provider/桌面 Channel 未验证。
- 2026-11-29：M5 T4 交付 AgentRunRegistry 与历史仓储；验证：runs **24**、history **22**、inflow-agent **191**、全仓 **1141 passed**；core/真实桌面未验证。
- 2026-11-29：M5 T3 交付真实 info/写/记忆工具与 AgentService auto/llm/deterministic、确定性计划、事件/取消与审计。验证：inflow-agent **135 passed**、全仓 **1085 passed**；core/真实模型未验证。
- 2026-11-29：M5 T2 交付 AgentEngine 有界循环、流式事件与取消/错误语义；验证：engine **27 passed**、inflow-agent **83 passed**、全仓 **1033 passed**；真实模型与桌面未验证。
- 2026-11-29：M5 T1 交付 ToolRegistry、权限/确认/参数子集、输出限流与 AgentAuditStore；工具结果码与 IwError 分层保持明确。验证：inflow-agent **53 passed**、全仓 **1003 passed**，rustfmt/clippy 通过；引擎/core 未交付。

- 2026-11-29：M5 T0 建立 crate，修正 Risk 排序派生、ToolOutcome 的 IwError 相等性和 AgentMode 默认派生；验证：`scripts\check.cmd -Package inflow-agent` → **2 passed**，全仓 `scripts\check.cmd` → **952 passed**；仅契约交付。
