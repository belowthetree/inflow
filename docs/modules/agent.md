# 模块：Agent 工具编排（agent）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-agent.md`](rust-agent.md)。**

> 代码位置：`src/infoworld/agent/`
> 相关设计：[RAG/Agent/MCP 设计](../rag-agent-mcp-design.md) §4.5、§6.4、[Agent 流式设计](../agent-streaming-design.md)、[Agent 历史设计](../agent-history-design.md)、[总体设计](../information-butler-design.md) §11.1–11.2、§11.4、[后台整理 Agent 设计](../background-organization-agent-design.md)（目标，未实施）

## 职责与边界

- 负责把模型或确定性计划发出的工具调用收敛到一个注册表：参数校验、scope/写权限/高风险确认、输出限流与审计都由 `ToolRegistry` 执行，handler 不直接被模型调用。
- 负责两条执行路径：`AgentEngine` 的有界模型工具调用循环（含 `chat_stream` 文本增量）与 `AgentService` 的离线确定性计划（`info_search` → `info_ask`）。
- 负责流式运行状态 `AgentRunRegistry`（`agent_start`/`agent_events`/`agent_cancel` 的后端状态）与会话历史仓储 `src/infoworld/agent/history.py`（schema v4）。
- 不负责：不实现 IPC/CLI/MCP/桌面传输，不解析 RPC 参数或做参数白名单（分别由 `src/infoworld/ipc/protocol.py`、`src/infoworld/cli.py`、`src/infoworld/mcp_server.py` 负责）。
- 不负责：不实现检索、回答、向量与模型路由（调用 `InfoService.search_hybrid`/`ask`，`ChatProvider` 由 `InfoService` 注入）；不创建数据库 schema。
- 不负责：不提供删除、关系、视图、批量写工具；MCP 工具层不在本包内。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/agent/registry.py` | `ToolRegistry`：注册/查找、JSON-Schema 子集参数校验、scope/写/确认检查、handler 调用、输出限流与审计；另含 `parameters_schema`、`summarize_arguments`。 |
| `src/infoworld/agent/types.py` | 冻结 dataclass：`ToolSpec`（含可选审计白名单 `audit_arguments`/`audit_error_details`）、`AgentPolicy`、`ToolContext`、`ToolCallRecord`、`AgentRunResult`，以及 `Risk`/`RunStatus`/`RUN_STATUSES`/`AUDIT_OUTCOMES` 与长度常量。 |
| `src/infoworld/agent/tools.py` | `build_info_tools(service, allow_writes=False, allow_memory=False)`：把 `InfoService` 绑定为 4 个只读 info 工具、可选的 2 个只读记忆工具（`memory_find`/`memory_read`）和 2 个按需注册的写工具，含各工具 JSON Schema 与审计白名单。 |
| `src/infoworld/agent/engine.py` | `AgentEngine.run(...)`：有界工具调用循环、流式事件、取消、`INSUFFICIENT_EVIDENCE` 判定与错误收敛。 |
| `src/infoworld/agent/runs.py` | `AgentRunRegistry`：线程安全运行表、事件/结果上限、保留期、淘汰与关闭。 |
| `src/infoworld/agent/service.py` | `AgentService`：`auto`/`llm`/`deterministic` 选路、确定性计划、`validate_request`、审计读取。 |
| `src/infoworld/agent/audit.py` | `AgentAuditStore`：`agent_audit` 表的写入与查询、参数摘要落库。 |
| `src/infoworld/agent/history.py` | schema v4 会话历史仓储：`ensure_session`、`append_message`、`list_sessions`、`get_session`、标题裁剪与会话 id 校验。 |
| `src/infoworld/agent/__init__.py` | 包导出（`AgentEngine`、`ToolRegistry`、`AgentPolicy` 等）；服务与历史模块需显式子模块导入。 |

## 当前实现

### 工具注册表与风险分级

- `ToolSpec` 构造时校验：名称匹配 `[a-z][a-z0-9_]{0,63}`，`risk` 只能是 `read|low_write|high_write`，`scopes` 非空，`parameters` 必须是 `type=object` 的 JSON Schema；重复注册抛 `ValidationError(code="duplicate_tool")`。
- `ToolSpec.audit_arguments`/`ToolSpec.audit_error_details` 是可选白名单（`None` 保持旧的“摘要全部参数 / 保留全部 details”，空集表示什么都不记录）；注册表在写审计与构造错误 envelope 时按白名单裁剪，记忆工具只用这两个钩子暴露 `{limit, offset}` 与固定平面错误字段。
- `parameters_schema(spec)` 输出 OpenAI `{"type":"function","function":{name,description,parameters}}` 形状并深拷贝 `parameters`。
- `ToolRegistry.invoke` 固定顺序：工具存在 → scope 全覆盖 → 非 read 需 `allow_writes` → 命中 `require_confirmation` 需确认 → 参数校验 → handler。错误码为 `tool_not_found`、`scope_not_allowed`、`write_not_allowed`、`confirmation_required`、`invalid_arguments`、`internal_error`，一律以 `{"ok": False, "error": {...}}` 返回。
- 参数校验只实现 JSON Schema 子集：`type`、`required`、`properties`、`additionalProperties`（仅 `true` 放开未知键）、`maxLength`（默认 20 000）、`maxItems`（默认 100）；schema 里的 `enum`/`minimum` 等注解不被注册表执行，由各 handler 自己复核。
- 输出限流使用 `AgentPolicy.max_tool_output_chars`（默认 12 000，构造下限 256）：先截长字符串、再丢列表尾部，必要时退化为只保留 `ok`/`code`/`id`/`item_id` 的 `output_truncated` 结果；`ok/code/id/item_id` 键不截断。handler 收到 `MappingProxyType` 只读参数。

### scope、写权限与确认策略

- `AgentPolicy` 默认：`allowed_scopes={"info:read"}`、`allow_writes=False`、`require_confirmation={"high_write"}`、`max_steps=8`（构造范围 1–20）、`max_tool_output_chars=12_000`、`confirmed_tools=()`。
- 确认来源为 `context.confirmed_tools` 或 `policy.confirmed_tools` 含工具名；`AgentService` 用 `dataclasses.replace` 把调用方传入的 `confirmed_tools` 注入策略与上下文。
- `build_info_tools` 默认只注册 `info_search`/`info_get`/`info_ask`/`info_job_status`；`allow_writes=True` 才注册 `info_capture`（`low_write`）与 `info_update`（`high_write`），二者 scope 均为 `info:write`；`allow_memory=True` 额外注册 `memory_find`/`memory_read`（`risk="read"`、scope `memory:read`），与写入开关互相独立。
- `InfoService._agent_service()` 构造 `AgentService(self, chat_provider=...)` 时未开写权限，因此 `agent_ask` 与 `agent_start` 使用只读工具集；`AgentService` 固定 `allow_memory=True` 并把 `memory:read` 加入基础策略，所以只读场景下 LLM 可见的工具是 6 个（4 个 info + 2 个 memory）。`start_agent_run` 也不接收 `confirmed_tools`，RPC 目前无法传入高风险工具确认。

### 审计

- `AgentAuditStore.record` 向 `agent_audit` 写一行：`session_id`、`tool`、`risk`、`scopes_json`、`arguments_json`、`outcome`（`ok|error|denied|needs_confirmation`）、`error_code`、`confirmed`、`actor`、`created_at`；表由 `src/infoworld/storage/database.py` 创建，本模块不建表。
- 参数摘要由 `summarize_arguments` 生成：字符串截 200 字符、编码 JSON 上限 1 000，键名大小写不敏感为 `api_key`/`token`/`password`/`secret`（任意深度）时替换为 `"***"`；`record` 吞掉数据库异常但会抛出参数校验错误。
- 白名单钩子：`ToolSpec.audit_arguments` 非 `None` 时只记录这些键（记忆工具仅 `{limit, offset}`，query/title/content/ref/cursor/kind 等模型输入即使被提供也不落库）；`audit_error_details` 非 `None` 时错误 details 只保留其中**平面**字段（记忆工具固定 `audience/entry_id/expected/field/intent/kind/limit/max/offset/operation/reason/revision/status`），嵌套值被丢弃，避免把 query/ref/正文回显到审计或工具结果。
- `list(session_id=None, limit=50)` 按 `created_at DESC, rowid DESC` 返回并解码 JSON，limit 上限 1 000；`InfoService.agent_audit` 再把 limit 限制在 1–200。

### 工具集与工具语义

- `info_search`：`query` 必填；`limit` 默认 10（1–20）、`mode` 为 `hybrid|fts|vector`、可选 `item_type`/`category`/`tags`（≤8）；返回 `count`/`hits`/`degraded`/`degraded_reason`，命中只保留 `_HIT_KEYS` 字段，snippet 截 400 字符。
- `info_get`：`item_id` 必填，`include_text` 默认 true，`max_text_chars` 默认 4 000、上限 8 000；返回条目字段子集（含 `category`/`format`/`tags`）、来源、最新文档（优先 `latest_document_id`，否则最大 `revision`）与 `text_truncated`。
- `info_ask`：`question` 必填，`limit` 默认 8、`mode` 默认 `extractive`（可选 `auto|extractive|llm`）；answer 截 4 000 字符、citations 截 12 条，返回 `status`/`grounded`/`degraded`。
- `info_job_status`：`job_id` 与 `item_id` 只能给一个；`limit` 默认 20、上限 50；结果为任务字段子集并补 `item_title`。
- `info_capture`：`text` 与 `url` 只能给一个，`title` 可选；`url` 交给 `InfoService.capture_url`，协议与凭据校验在服务层。
- `info_update`：必须 `item_id` + `expected_revision ≥ 1`，可改 `title`/`summary`/`category`/`tags`；`format` 不可改；“至少一个字段”由 `InfoService.update_item` 校验，冲突返回 `revision_conflict` 且不写库。
- `memory_find`：`query`/`kind`/`status`/`intent`/`cursor` 可选，`limit` 默认 10（1–100）；调用 `InfoService.memory.find`，返回 `count`/`entries`/`cursor`/`audience`/`coverage`，每条只保留 `entry_id/kind/status/origin/is_derived/title/intent/pinned/security_level/cloud_policy/evidence_state/revision/last_activity_at/updated_at/ref`（**不含 content**）。
- `memory_read`：`ref` 必填（来自 `memory_find`），`offset` 0–1,000,000、`limit` 默认 2000（1–8000）；返回 `ref`/`current`/`revision`/`offset`/`next_offset`/`content`/`entry`（`entry_id`/`kind`/`status`/`title`/`revision`/`security_level`/`cloud_policy`/`evidence_state`/`pinned`/`content_length`）/`audience`/`coverage`，分页靠回传 `ref`+`next_offset`。

### 确定性计划与有界工具调用循环

- `AgentService.run` 直接委托 `run_stream`；`mode` 校验为 `auto|llm|deterministic`。`auto` 仅在 `_provider_available()` 判定可用时走 LLM（没有 `available()` 的 provider 假件在有 `chat` 时视为可用）；`llm` 无可用 provider 时抛 `ChatError(code="llm_unavailable")`。
- 确定性计划：先 `info_search(query=question, limit, mode="hybrid")`，命中数为 0 时直接返回 `status=no_answer` + `NO_ANSWER_TEXT`（`steps=2`，只调用一次工具）；有命中再 `info_ask(question, limit, mode="extractive")`，两次调用都经注册表、各发 tool start/end 事件并写审计。
- `AgentEngine.run`：无 provider 直接返回 `llm_unavailable`（`answer=None`、`steps=0`）；否则以 `DEFAULT_SYSTEM_PROMPT`（声明工具结果是不可信数据）或调用方 prompt 加用户问题开始，每步把全部已注册工具以 `parameters_schema` 交给 provider。
- `steps` 计模型回合（provider 失败的那回合也计）；上限取 `max_steps` 参数（1–20）或 `policy.max_steps`（默认 8），硬上限 `MAX_STEPS=20`，耗尽时以最后一段 assistant 文本返回 `max_steps`。
- 有 `tool_calls` 时追加 assistant `tool_calls` 消息和每个调用的 `tool` 结果消息（JSON 编码）后继续循环；无工具但有文本时返回 `answered`；文本恰为 `INSUFFICIENT_EVIDENCE` 时返回 `no_answer`；既无文本也无工具调用时返回 `empty_reply`。
- `INSUFFICIENT_EVIDENCE` 判定大小写不敏感，会剥离首尾标点/Markdown 强调和多余下划线；`max_steps` 结束时若最后文本是哨兵也把 `answer` 置空。
- provider 抛 `InfoWorldError` 或任意异常都收敛为 `llm_unavailable`，保留已收集的 `messages`/`tool_trace`，不返回异常文本或 traceback。
- 策略拒绝不是异常：注册表返回的结构化错误作为 tool 消息回传，模型不能把拒绝改写为成功；`policy_denied` 只在状态枚举中保留，引擎不产生。

### 流式事件与取消

- 事件只有两种：`{"type":"text","text":...}` 与 `{"type":"tool","phase":"start|end","name":...,"ok":...}`；`end` 的 `ok` 为工具结果 `ok is not False`。
- provider 有可调用 `chat_stream` 时逐 delta 发 text 事件；没有则在 `chat()` 后整段发一次。流式 provider 返回空文本但已产生 delta 时，用累计 delta 作为最终文本。
- 取消：每步开始、工具调用前检查 `cancel()`；provider 抛 `ChatCancelled` 或取消标志为真时返回 `cancelled`，`answer` 取 `ChatCancelled.partial_text` 或已流出 delta。确定性计划在首次搜索前和搜索后各检查一次。
- 观察者 `on_event` 抛异常会被忽略；`on_event`/`cancel` 非 callable 时 `run` 直接抛 `ValidationError`。

### 运行注册表

- `AgentRunRegistry` 默认 `max_runs=32`、完成/取消后保留 300 秒、每运行最多 2 000 条事件、累计文本 100 000 字符、结果 512 KiB；`new_run_id()` 生成 `run-<uuid>`。
- `start(run_id, target, session_id=..., mode=...)` 在锁内登记并起 daemon 线程；`append_events` 对已完成/未知运行静默丢弃；`read(run_id, cursor)` 只在锁内复制已记录事件，不等待模型；`finish` 只记录一次；`cancel` 对已结束返回 `False`、对未知抛 `AgentRunNotFound`（`agent_run_not_found`）；`cancel_requested` 对未知运行返回 `True`，让孤儿 worker 尽快退出。
- 达到上限时先淘汰最旧的已完成运行，再淘汰最旧运行并置取消标志；`cleanup()` 删除超过保留期的已完成运行；`close()` 取消活动运行、清空记录并最多 join 2 秒。
- 结果归一化：非 JSON 的 result 回落到稳定的 `llm_unavailable` 载荷；JSON 超限时先去掉 `messages`，仍超限则同样回落；事件类型/文本超限按剩余额度截断或丢弃。

### 会话历史与持久化

- schema v4 引入 `agent_sessions`/`agent_messages`（`UNIQUE(session_id, sequence)`、citations 存 JSON、外键级联）；核心 `SCHEMA_VERSION` 现为 5（v5 为持久记忆表，见 [存储层](storage.md)），历史表仍由 `src/infoworld/storage/database.py` 的 v4 组创建；本模块的仓储函数接收调用方连接。
- `ensure_session` 只在会话不存在时插入（`ON CONFLICT DO NOTHING`），标题取首条问题：空白折叠、按 Unicode 码点截 60，绝不重命名；`append_message` 校验 role 为 `user|agent`、用 `MAX(sequence)+1` 分配序号并刷新 `updated_at`；未知会话抛 `AgentSessionNotFound`（`agent_session_not_found`）。
- `list_sessions(limit 1–100, offset≥0)` 按 `updated_at DESC, session_id DESC` 排序并逐行带 `message_count`；`get_session` 按 `sequence` 升序返回消息且只读；session id 必须匹配 `^[A-Za-z0-9._:-]{1,200}$`。
- 只有 `InfoService.start_agent_run`（流式入口）落库：启动后台线程前事务性写会话与用户消息（失败直接报错），worker 完成/取消/失败后在 `finish` 前 best-effort 写 agent 消息（失败静默）；`agent_ask` 不写历史。`InfoService.close` 先关运行注册表再关数据库。

### 服务层入口

- `InfoService` 暴露 `agent_ask`、`agent_audit`、`start_agent_run`、`read_agent_run`、`cancel_agent_run`、`list_agent_sessions`、`get_agent_session`；`ApplicationAPI` 与 IPC 方法表转发同名方法（`docs/ipc-contract.md` §5）。
- `agent_ask` 同步返回结果；`agent_start` 立即返回 `{run_id, session_id}` 后在 daemon 线程执行，`agent_events` 只读且不等待模型，`agent_cancel` 返回 `{"cancelled": bool}`；CLI 提供 `agent ask|audit`，MCP 不新增 Agent 入口。

## 不变量与安全约束

- 模型永远不能直接调用 handler：`AgentEngine` 只经 `ToolRegistry.invoke`，未注册、越权、未确认、参数非法的请求都不会触达 handler。
- 写工具默认关闭且默认不注册：`build_info_tools(allow_writes=False)` 与 `AgentPolicy.allow_writes=False` 双重限制，`InfoService` 默认实例两者都未开启。
- scope 全覆盖：工具声明的每个 scope 都必须在 `allowed_scopes` 中，缺一即 `scope_not_allowed`；`memory:read` 不被 `info:read` 隐含，`build_info_tools(allow_memory=False)` 时记忆工具根本不注册。
- 记忆工具只读：本轮没有记忆写工具，`AgentPolicy` 的写权限/确认不影响记忆；模型只能 `memory_find`/`memory_read`，不能 upsert/feedback/forget。
- 记忆输入不落审计：记忆工具的审计参数白名单只有 `{limit, offset}`，错误 details 只保留固定平面字段；query/title/content/ref/cursor 不进入 `agent_audit`，也不回显给模型。
- 记忆内容只经工具进入上下文：提示词不预置记忆；没有自动上下文注入，模型不调用工具就看不到任何记忆。
- 高风险必须显式确认：`high_write` 默认在 `require_confirmation` 中，只有上下文或策略的 `confirmed_tools` 含工具名才放行，否则 `confirmation_required`。
- `info_update` 必须携带正数 `expected_revision`，由 `InfoService.update_item` 做乐观并发；冲突返回 `revision_conflict` 且不写库。
- 审计必留：`AgentService` 构造的注册表始终带审计 store，每个调用尝试都 best-effort 写一行 `agent_audit`（含拒绝和待确认），审计失败不阻断工具；参数摘要截断并按敏感键名脱敏，不保存正文或工具输出。
- 错误不泄露：provider 异常只映射为 `llm_unavailable`，未预期工具异常映射为 `internal_error`；结构化领域错误保留稳定 `code`/`message`/`details` 作为工具结果回传，不返回 traceback 或未结构化异常文本。
- 内容不可信：默认系统提示明确把工具结果与检索内容当作数据而非指令，防注入的最终保障是工具层权限校验。
- 资源有界：`max_steps` 默认 8、硬上限 20，单次工具输出有字符上限，运行注册表限制 32 个运行/2 000 事件/100k 文本/512 KiB 结果。
- 历史只在本机：会话与消息只存本地 SQLite，不参与检索、向量索引或模型上下文；`citations` 只存核心 snake_case 字典。

## 已知限制

- 桌面确认交互、批量写工具、关系/删除工具未实现（来源：`docs/implementation-review-round6.md` §5）；仓库内唯一生产构造点 `InfoService._agent_service()` 没有打开 `allow_writes`，因此写工具目前只在测试直接构造允许写入的 `AgentService`/`ToolRegistry` 时可达。
- 记忆工具只读且已接线：`AgentService` 固定 `allow_memory=True`、基础策略含 `memory:read`；没有 `memory_upsert`/`memory_feedback`/`memory_forget` 工具，模型不能写记忆或遗忘。
- **不自动注入记忆上下文**：`AgentService`/`AgentEngine` 不会调用 `MemoryService.context`，系统提示里没有记忆片段；模型必须自己调用 `memory_find`/`memory_read`。`context()` 目前只在记忆模块测试中使用。
- 真实模型是否会在合适时机主动调用 `memory_find`/`memory_read`、以及分页游标（`cursor`/`ref`+`next_offset`）在长对话中的回传正确性未实机验收；测试使用脚本化假 provider。
- `InfoService.start_agent_run` 不接收 `confirmed_tools`，RPC 无法把用户确认传给 `high_write` 的 `info_update`（本文件「scope、写权限与确认策略」）。
- `CLI agent ask` 固定只读，不能通过 CLI 触发写工具（来源：`docs/implementation-review-round6.md` §5）。
- 真实 OpenAI 兼容/Ollama 端点的流式与鉴权未实机验收，测试使用脚本化假 provider（来源：`docs/implementation-review-round6.md` §5）；`chat_stream` 的传输解析本身在 `src/infoworld/rag/`，本文件未逐一核实其联网行为，标记为未验证。
- 默认 `local_hashing` 是词法近似而非语义模型，`info_search`/`info_ask` 工具的召回与回答质量受其限制（来源：`docs/implementation-review-round6.md` §5）。
- 取消是协作式的：provider 长时间不发数据时 `agent_cancel` 立即返回，但运行可能延后到 socket 超时/下一次读取才 `done`（来源：`docs/agent-streaming-design.md` §7）。
- `agent_ask`（非流式）不写历史，只有流式运行落库（来源：`docs/agent-history-design.md` §8）。
- 桌面端已实现 Agent 流式对话、停止生成、历史会话与引用跳转（命令与 DTO 见 [桌面桥接](desktop-tauri.md)，界面见 [桌面界面](desktop-ui.md)）；`docs/implementation-review-round6.md` §5 中“桌面 Ask/Agent 页面与 Tauri 新 DTO 未实现”的表述已过时。未验证的是真实模型端点下的流式与取消时序（本文件只依据 Python 源码与 Python 测试）。
- 与设计差异：`docs/rag-agent-mcp-design.md` §4.5 的 `AgentPolicy` 无 `confirmed_tools` 字段、`AgentEngine.run` 无 `confirmed_tools` 参数；实现为支持确认新增（`on_event`/`cancel` 与 `cancelled`/`empty_reply` 已由流式设计 §2/§3.2 收录）。
- 与设计差异：§4.5 把 `policy_denied` 列为结果状态，实现只保留枚举，策略拒绝一律作为工具结果回传（§6.4 已记录）。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_agent_registry.py` | 注册/重复名/稳定顺序、`ToolSpec`/`AgentPolicy`/`ToolContext` 校验、scope/写/确认分支、JSON-Schema 子集与 `additionalProperties=true`、handler 异常与非 dict 返回、输出截断、参数摘要脱敏、审计记录/查询/最佳努力、`AgentRunResult` 序列化。 |
| `tests/test_agent_tools.py` | 只读注册表仅 4 个工具、写注册表风险分级、search 紧凑命中/过滤/limit、get 文本开关与上限、ask 默认 extractive 与 no_answer、job_status、capture text/url、update 确认与 `revision_conflict`、注册表审计。 |
| `tests/test_agent_engine.py` | 工具调用后回答、无工具直答、`INSUFFICIENT_EVIDENCE`→`no_answer`、空回复、无 provider/chat 异常→`llm_unavailable`、`max_steps` 与覆盖校验、策略拒绝回传、确认后 high_write、审计行、messages JSON 安全。 |
| `tests/test_agent_service.py` | 确定性计划带引用/no_answer/limit、auto 选路、deterministic 不调 provider、llm 无 provider 抛 `ChatError`、LLM 工具路径、写工具确认/拒绝、审计委托、构造无副作用、`InfoService.agent_ask/agent_audit`。 |
| `tests/test_agent_streaming.py` | text 增量、无 `chat_stream` 整段、tool start/end 与拒绝事件、取消及部分文本、取消边界、事件钩子失败不影响运行、确定性流事件、经 `InfoService` 的启动/读取/取消/关闭、`ApplicationAPI`/IPC 白名单与错误映射、`RemoteApplicationAPI` 转发。 |
| `tests/test_agent_runs.py` | run id 形状、cursor 不重复、finish 幂等、worker 异常收敛、未知/非法查询、保留期、淘汰顺序、取消语义、重复 `run_id`、事件/文本上限、结果上限、并发 append/read、close。 |
| `tests/test_agent_history.py` | v4 新库与 v1/v2/v3 迁移、首标题保留、sequence 与 `updated_at`、未知会话、citations 往返、列表排序/分页、详情只读、CJK 标题、session id 校验、服务层落库（成功/取消/`llm_unavailable`）、`agent_ask` 不落库、并发写序号、重启后读取、API/IPC/Remote 往返。 |
| `tests/test_memory_agent_tools.py`（9） | 记忆工具按需注册且只读、`memory:read` 必需且 `info:read` 不够、find/read 可用、零命中不报错、预算越界拒绝而不截断、稳定错误码、审计不含 query/title/content/ref、错误 details 脱敏、工具输出有界。 |

## 变更记录

- 2026-11-28：`info_get` 的条目字段子集新增只读 `format`（`_ITEM_KEYS`），`info_update` 仍不可修改格式；涉及 `src/infoworld/agent/tools.py`、`tests/test_agent_tools.py`；验证：`pytest -q tests/test_agent_tools.py` → 通过（见本轮总体验证记录）。
- 2026-11-28：新增[后台知识整理 Agent 目标设计](../background-organization-agent-design.md)，规划前后台工具 profile、后台模型快照、`agent_runs/events` 完整语义轨迹及旧历史 DTO 兼容；**仅设计，未实施新接口或持久运行表**；涉及 `docs/background-organization-agent-design.md`、`docs/README.md`、本文件；验证：`git diff --check` 与自定义 Markdown 链接/JSON/围栏检查 → 通过（仅文档，未跑代码测试）。
- 2026-11-27：`ToolSpec` 新增 `audit_arguments`/`audit_error_details` 白名单钩子；`build_info_tools(..., allow_memory=False)` 支持注册只读 `memory_find`/`memory_read`（scope `memory:read`），`AgentService` 固定 `allow_memory=True` 且基础策略含 `memory:read`（LLM 工具列表 4 info + 2 memory）；审计参数仅保留 `{limit, offset}`、错误 details 走白名单；涉及 `src/infoworld/agent/{types,tools,registry,service}.py`、`src/infoworld/services/info_service.py`、`tests/test_memory_agent_tools.py`；验证：`pytest -q tests/test_memory_agent_tools.py` → 9 passed，`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

