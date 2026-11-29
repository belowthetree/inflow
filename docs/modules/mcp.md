# 模块：MCP 服务（mcp）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-cli.md`](rust-cli.md)。**

> 代码位置：`src/infoworld/mcp_server.py`
> 相关设计：[总体设计](../information-butler-design.md) §11.3–11.4、[RAG/Agent/MCP 设计](../rag-agent-mcp-design.md) §4.6、§6.5、[IPC 契约](../ipc-contract.md) §5 应用方法（核心运行时 MCP 经 `RemoteApplicationAPI` 调用）

## 职责与边界

- 负责以 stdio 暴露 6 个 info 工具：`info_search`、`info_get`、`info_ask`、`info_job_status`、`info_update`、`info_capture`，并在授予 `memory:read` 时额外注册 4 个只读记忆工具：`memory_status`、`memory_overview`、`memory_find`、`memory_read`；每次调用都转给 `ApplicationAPI`。
- 负责单个服务进程一份的 `McpPolicy` 能力策略：读/写/ask/llm 四个开关、独立的 `memory_scopes`（缺省空集），以及响应字符数、正文长度、搜索 `limit` 三个预算。
- 负责把上述工具注册到官方 `mcp` Python SDK（`MCPServer` v2 API）并提供 `run_stdio`/`serve_stdio` 两个入口；`serve_stdio` 自行创建并关闭 `ApplicationAPI`。
- 入口只有 CLI `infoworld mcp serve --stdio`：不新增 IPC/HTTP 服务；CLI 启动时若存在且可连通已发布的核心连接文件，工具调用走 `RemoteApplicationAPI`（命名管道），否则在进程内打开 `ApplicationAPI`。
- 不负责：不实现检索、回答、向量、任务或写库逻辑（全部经 `ApplicationAPI`/`InfoService`）；不管理模型提供商与 API Key。
- 不负责：不提供文件路径收入、任意 SQL、Shell、永久删除或秘密读取；`info_capture` 只接受文本或 HTTP(S) URL。
- 不负责：不实现 Agent 工具循环、流式运行与会话历史（没有 `agent_*` 工具），也不实现 Streamable HTTP 或每客户端授权存储（见「已知限制」）。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/mcp_server.py` | `McpPolicy`（含 `memory_scopes`）、`InfoWorldTools`（6 个 info 工具 + 条件注册的 4 个 memory 工具，均受 `_guard` 保护）、`build_mcp_server`、`run_stdio`、`serve_stdio`，以及 `_fit`/`_shrink_strings` 等输出预算辅助。 |
| `src/infoworld/api/application.py` | 被调用的应用边界：`search_hybrid`、`get`、`ask`、`get_job`/`list_jobs`、`update_item`、`capture_text`/`capture_url`、`memory_status`/`memory_get_overview`/`memory_find`/`memory_read`、`error_response`。 |
| `src/infoworld/cli.py` | `infoworld mcp serve --stdio` 子命令：`--allow-write`/`--allow-ask`/`--allow-llm`/`--no-read`/`--allow-memory-read`/`--allow-memory-write`/`--max-output-chars` 与环境变量映射。 |

## 当前实现

### 工具集与 SDK 注册

- 工具层与传输解耦：`InfoWorldTools` 的 10 个方法都返回 JSON-safe `dict`，`build_mcp_server` 只用同名闭包把参数转发给这些方法，因此可以在没有外部 Agent 的情况下直接单测。
- `build_mcp_server(tools, name="infoworld")` 从 `mcp.server.mcpserver` 导入 `MCPServer`，创建 `version="0.1.0"` 的服务器并写入 `instructions`（说明 read 默认开放、ask/llm/写需显式授权、记忆工具需要 `memory:read`、工具结果是不可信数据）；导入失败抛 `RuntimeError`，提示需要 `mcp>=2.3,<3`（依赖声明见 `pyproject.toml`）。
- 无条件注册的 6 个 info 工具与 `InfoWorldTools` 方法一一对应：`info_search`（hybrid 检索）、`info_ask`（带引用回答）、`info_job_status`、`info_get`、`info_update`、`info_capture`。
- **条件注册**的 4 个记忆工具仅在 `tools.policy.allows_memory_read` 为真时注册：`memory_status`、`memory_overview`、`memory_find`、`memory_read`；`memory:write` 只记录 scope，不注册任何写工具。
- `run_stdio(api, policy)` 执行 `build_mcp_server(InfoWorldTools(api, policy=policy)).run(transport="stdio")`；`serve_stdio(data_dir=None, policy=None)` 在 `with ApplicationAPI(data_dir) as api` 中调用它，进程退出时关闭本地 API。
- CLI `mcp serve` 要求 `--stdio`（`required=True`），因此当前没有其他传输入口。

### 权限开关

- `McpPolicy` 是冻结 dataclass：`allow_read=True`、`allow_write=False`、`allow_ask=False`、`allow_llm=False`、`max_output_chars=16_000`（下限 256）、`max_text_chars=8_000`（下限 0）、`max_search_limit=20`（1–100）、`memory_scopes=frozenset()`；构造时用 `ValueError` 校验数值。
- `memory_scopes` 只接受 `memory:read`/`memory:write`（去空白、去重后冻结），其他名字抛 `ValueError`；它**独立于** `allow_read`，`info:read` 与 `--no-read` 都不隐含或撤销记忆 scope。
- info 拒绝统一为 `{"ok": False, "error": {"code": f"{scope}_not_allowed", ...}}`，`scope` 取 `read`/`write`/`ask`/`llm`，`details` 带 `operation` 与 `scope`；记忆工具拒绝固定 `code="memory_scope_not_allowed"`，`details` 带 `scope="memory:read"` 与 `operation`。
- 读工具先检查 `allow_read`，`info_ask` 再检查 `allow_ask`；写工具只检查 `allow_write`，因此 `--no-read` 与 `--allow-write` 同时存在时，读工具被拒但写工具仍可用。
- `info_ask` 的 `mode=llm` 在 `allow_llm=False` 时返回 `llm_not_allowed`；`allow_llm=False` 时即使 `mode=auto` 也被强制改为 `extractive`，即完全本地的抽取式回答。
- CLI 把 `--allow-write`/`--allow-ask`/`--allow-llm` 与 `INFOWORLD_MCP_ALLOW_WRITE`/`INFOWORLD_MCP_ALLOW_ASK`/`INFOWORLD_MCP_ALLOW_LLM` 合并，把 `--allow-memory-read`/`--allow-memory-write` 与 `INFOWORLD_MCP_ALLOW_MEMORY_READ`/`INFOWORLD_MCP_ALLOW_MEMORY_WRITE` 合并，环境值为 `_TRUTHY = {"1","true","yes","on"}`（大小写不敏感）；`--no-read` 关闭 info 读工具；`--max-output-chars` 默认 16000。环境变量只在 `_handle_mcp_serve` 读取，`McpPolicy` 本身不读环境。

### 工具行为

- `info_search(query, limit=10, item_type=None, mode="hybrid", category=None, tags=None)`：调用 `api.search_hybrid`；`limit` 受 `max_search_limit` 约束，`mode` 只接受 `hybrid|fts|vector`；返回 `query`/`mode`/`count`/`results`/`degraded`/`degraded_reason`/`channels`。
- 每个搜索命中只保留 `item_id`/`document_id`/`chunk_id`/`title`/`primary_type`/`category`/`tags`/`snippet`/`score`/`source_locator`/通道排名，snippet 超过 400 字符时截断并加 `snippet_truncated`；缺少 locator 时用 `api.get` 回查补齐 `sources` 与最新 `source_locator`。只有 `degraded=true` 时才附带紧凑的 `vector` 摘要。
- `info_ask(question, limit=8, mode="auto")`：调用 `api.ask`；`answer` 超过 `policy.max_text_chars` 时截断加 `…` 并置 `truncated=true`，`citations` 最多保留 12 条。
- `info_job_status(job_id=None, item_id=None, limit=20)`：`job_id` 与 `item_id` 互斥；`job_id` 走 `api.get_job` 并包装成单元素 `jobs`，否则走 `api.list_jobs(item_id=..., limit=...)`；`limit` 受 `max_search_limit` 约束。
- `info_get(item_id, include_text=True, max_text_chars=None)`：调用 `api.get`；条目 `security_level == "secret"` 时抛 `SecurityViolationError(code="secret_not_supported")`；取 `documents` 中 `revision` 最大的文档，`include_text=False` 返回空文本，否则按 `min(max_text_chars, policy.max_text_chars)` 截断并给出 `text_truncated`；同时返回条目字段子集（含只读 `format`，不含 `category`/`tags`）、`sources`、`assets` 与 `revision`。
- `info_update(item_id, expected_revision, title/summary/category/tags)`：要求至少一个字段；`format` 不可改；调用 `api.update_item`，返回值含 `item_id`、新 `revision` 和条目字段子集；过期修订的 `revision_conflict` 由服务层抛出并转成结构化错误。
- `info_capture(text/url, title, security_level)`：`text` 与 `url` 只能给一个；`security_level` 用 `SecurityLevel.parse` 解析，`secret` 一律拒绝（`secret_not_supported`）；文本走 `api.capture_text`、URL 走 `api.capture_url`，随后 `api.get` 取 `sources`，返回 `captured` 类型与条目摘要。

记忆工具（仅 `memory:read` 注册，全部固定 `audience="local"`，不暴露 `audience` 参数）：

- `memory_status()`：调用 `api.memory_status`，只返回聚合元数据（schema、collection 门控、outbox/checkpoint 滞后、快照新鲜度、memory 任务、计数、coverage）；任务桶里的自由文本 `error_message` 被剔除，只保留稳定 `error_code`。
- `memory_overview(read_mode="snapshot", as_of=None)`：`read_mode` 只接受 `snapshot|live`，`as_of` 必须是 ISO-8601 字符串；调用 `api.memory_get_overview(read_mode=..., audience="local", as_of=...)`，原样返回 composition/completeness/demands/`read_mode`/`state`/`snapshot_id`/`coverage`；`snapshot` 不会暗中切 live。
- `memory_find(query=None, kind=None, status=None, intent=None, limit=20, cursor=None)`：`limit` 必须是 1–100 的整数，`query`/`kind`/`status`/`intent`/`cursor` 为可选文本；返回 `count`/`entries`/`cursor`/`audience`/`coverage`，每条只保留 `entry_id/kind/status/origin/is_derived/title/intent/pinned/security_level/cloud_policy/evidence_state/revision/updated_at/ref`（**不含 content**）。
- `memory_read(ref, offset=0, limit=2000)`：`ref` 必填文本，`offset` 0–1,000,000，`limit` 1–8000；返回 `ref`/`current`/`revision`/`offset`/`next_offset`/`content`/`entry`（只含 `entry_id/kind/status/title/revision/security_level/cloud_policy/evidence_state/pinned/content_length`）/`audience`/`coverage`，分页由调用方回传 `ref` + `next_offset`。

| 工具 | 默认权限 | 关键约束 |
| --- | --- | --- |
| `info_search` | 读（`allow_read`） | `limit ≤ max_search_limit`；只返回紧凑命中 |
| `info_get` | 读 | secret 直接拒绝；正文 ≤ `max_text_chars` |
| `info_ask` | 读 + `allow_ask` | 未授权 llm 时强制 `extractive` |
| `info_job_status` | 读 | `job_id` 与 `item_id` 互斥 |
| `info_update` | 写（`allow_write`） | `expected_revision` 必填 |
| `info_capture` | 写 | 仅 text/URL；secret 拒绝 |
| `memory_status` | 记忆读（`memory:read`） | 仅聚合元数据；剔除任务 `error_message` |
| `memory_overview` | 记忆读 | `read_mode=snapshot\|live`；固定 local |
| `memory_find` | 记忆读 | `limit` 1–100；不含 content |
| `memory_read` | 记忆读 | `ref` 必填；`limit` ≤8000；截断带 `content_truncated` |

### 与 Agent 工具的关系

- MCP 的 6 个 info 工具与 `src/infoworld/agent/tools.py` 的同名工具是两套独立实现：前者直接调用 `ApplicationAPI`，后者经 `ToolRegistry`/`AgentPolicy`；记忆工具也是两套实现（MCP 固定 `memory:read` scope，Agent 走 `build_info_tools(allow_memory=True)` + `AgentPolicy`）。
- 因此 MCP 没有 scope/确认检查与 `agent_audit` 审计，也没有 `ToolRegistry` 的 JSON-Schema 子集校验；它的边界只有 `McpPolicy` 的四个 info 开关、记忆 scope 和三个预算。
- 两套实现的返回结构也不同：MCP 面向外部调用方返回 `ok`/`error` 与紧凑字段（记忆工具另有自己的字段白名单），Agent 工具则按模型上下文裁剪。
- MCP 不提供 Agent 工具调用循环、流式运行或历史入口；`info_ask` 只是一次问答调用。

### 输出预算与错误

- 每个成功响应都经 `_fit`：以 `json.dumps(..., indent=2)` 的长度对 `max_output_chars` 做预算，先缩小 `results` 内字符串并从尾部丢弃 `results`/`items`（同步更新 `count`），再二分截断 `document.text`，然后依次丢弃 `assets`/`revisions`/`sources`/`item`/`document`，最后可退化为 `{"ok": true, "output_truncated": true, "message": ...}`；发生任何截断都带 `output_truncated=true`。
- 记忆输出预算：`memory_find` 只回条目字段（无正文），超预算时从 `entries` 尾部丢弃并同步 `count`；`memory_read` 的 `content` 超预算时二分截断并置 `content_truncated=true`（保留前缀而不是丢弃整条），其余字段保持白名单。`memory_status` 先剔除任务错误文本再做预算。
- `_guard(operation)` 把 `InfoWorldError` 转成 `api.error_response(error, operation=...)`（稳定 `code`/`message`/`details`，附 `operation`），其他异常统一转成 `internal_error`；不返回 traceback，未预期异常不泄露异常文本。
- 策略拒绝（`*_not_allowed`）与参数/领域校验错误直接返回固定的小 envelope，不经过 `_fit`；只有成功结果才做长响应预算。
- `include_text` 必须是布尔值；`max_text_chars` 为负则 `validation_error`；`info_search` 的 `limit` 必须为 1–`max_search_limit` 的整数；空 `query` 由下游返回 `invalid_query`，其余必填参数由 `ApplicationAPI`/`InfoService` 校验。

### stdio 生命周期

- `serve_stdio` 在一个进程中持有本地 `ApplicationAPI` 与 MCP 服务器，工具调用直接走应用边界；CLI `mcp serve` 调用的是 `run_stdio`，传入的 `api` 由 `_open_application` 决定：有常驻核心时是 `RemoteApplicationAPI`，否则是本地 `ApplicationAPI`。
- stdio 传输本身不联网，但 `info_capture(url)` 会触发 URL 抓取、`allow_llm` 下的 `info_ask` 会调用配置的模型端点。
- `MCPServer.run(transport="stdio")` 阻塞到客户端关闭；CLI 的 `with _open_application(...)` 退出时关闭本地数据库或远程客户端，因此进程结束即释放资源。
- 仓库测试用官方 SDK 客户端启动子进程，覆盖“客户端 → stdio → 工具 → ApplicationAPI”的完整往返。

## 不变量与安全约束

- 默认最小权限：读工具默认开放，写（`info_capture`/`info_update`）、ask（`info_ask`）、llm 默认关闭；本机进程身份不构成写权限（`McpPolicy` 文档明示没有“local process means trusted”捷径）。
- 记忆 scope 独立且默认关闭：`memory:read`/`memory:write` 只能显式授予，`info:read`/`allow_read` 与 `--no-read` 都不隐含或撤销；未授予时 4 个记忆工具不注册，直接调用工具方法也返回 `memory_scope_not_allowed`。
- 记忆工具只读：本轮 `memory:write` 只保留 scope，不产生任何写工具；upsert/feedback/forget/rebuild 没有 MCP 入口，模型无法触发写入或遗忘。
- 记忆工具固定 `audience="local"`，参数不含 `audience`；输出白名单不含正文（`memory_find`）、query、hash 或路径，只有 `memory_read` 返回正文片段。
- MCP 记忆调用不写 `agent_audit`，也不改变记忆条目；审计与生命周期只由服务层写。
- secret 双向拒绝：`info_get` 对 `security_level="secret"` 的条目返回 `secret_not_supported`；`info_capture` 的 `security_level="secret"` 同样拒绝。
- 不开放文件路径、任意 SQL、Shell、删除：`info_capture` 的签名与 SDK schema 只有 `text`/`url`/`title`/`security_level`，测试显式断言不存在 `path`/`command`/`sql`/`delete`/`file` 参数。
- 写操作必须乐观并发：`info_update` 必须携带 `expected_revision`，冲突返回 `revision_conflict` 且不写库。
- 响应必有界：所有成功响应经 `_fit`，`max_output_chars` 有 256 下限；`max_text_chars` 只能收紧不能放宽到策略值以上。
- 错误结构化且脱敏：未预期异常统一为 `internal_error`，领域错误保留稳定 `code`/`message`/`details`，不返回 traceback。
- 全部经应用服务：工具不直接访问 SQLite 或文件系统；检索对 secret 的排除由服务层保证，`info_get` 在 MCP 层再显式拒绝 secret 条目。
- 每个工具结果都是 JSON-safe `dict` 且带 `ok` 字段（成功为 `true`，拒绝/失败为 `false`），供 MCP SDK 作为 structured content 返回。
- 不暴露 Agent：MCP 没有 `agent_*` 工具或工具循环，`info_ask` 仍受 `allow_ask`/`allow_llm` 双重开关约束。
- 防注入提示：服务器 `instructions` 与工具描述都把检索内容声明为不可信数据；最终权限判断在工具层而不是模型。

## 已知限制

- 仅实现 stdio 传输，未实现设计中的 Streamable HTTP（可后续增加且默认关闭，来源：`docs/information-butler-design.md` §11.3）。
- 没有每客户端授权记录、scopes 与审计标识，也没有桌面端“显示/撤销 MCP 客户端授权”的入口；当前授权是单进程一份 `McpPolicy`（来源：`docs/information-butler-design.md` §11.3）。与设计差异：设计 §11.3 要求每个客户端有独立授权记录、scopes 和审计标识，代码只有进程级开关。
- 设计建议工具中的 `info_link`、`info_list_views` 未实现；`info_capture` 只返回条目，没有返回设计提到的任务 ID（来源：`docs/information-butler-design.md` §11.3）。
- 未实现“大正文分块读取”：`info_get` 只有 `max_text_chars` 截断与 `text_truncated` 标记（来源：`docs/information-butler-design.md` §11.3）。
- MCP 调用不写 `agent_audit`，`info_update` 调用 `ApplicationAPI.update_item` 时未传 `actor`，因此修订记录没有 MCP 客户端身份（`src/infoworld/api/application.py` 的 `actor` 默认 `None`，`InfoService.update_item` 默认 `ActorKind.USER`）。与设计差异：设计 §11.3 的每客户端 scopes/审计标识未落地。
- `info_search` 对缺少 `source_locator` 的命中会逐条调用 `api.get` 补齐来源，结果集大时存在读放大，且没有缓存。
- `info_search` 只在降级时附带向量摘要，没有独立的索引状态字段/工具；调用方需通过其他入口查索引与任务状态。
- `info_ask` 在未授权 llm 时把 `auto` 静默降为 `extractive`，期望 LLM 的调用方必须显式开 `--allow-llm`；结果里只有 `mode` 字段能反映最终模式。
- 真实模型端点下的 `info_ask` 质量与鉴权未实机验收（来源：`docs/implementation-review-round6.md` §5）；默认 `local_hashing` 也不是语义模型。
- 未验证：与官方 SDK 之外的 MCP 客户端（Claude Desktop、其他 Agent 框架）的互操作；仓库测试覆盖直接方法调用、官方 SDK 进程内注册与 stdio 往返，未覆盖其他客户端。
- 没有记忆写工具：`memory_upsert`/`memory_feedback`/`memory_forget`/`memory_rebuild` 不暴露给 MCP，`--allow-memory-write` 目前只是为后续写工具保留的 scope。
- 记忆工具不写审计、没有每客户端授权记录；`memory_scopes` 是进程级集合，无法按客户端区分或撤销单个调用方。
- `memory_find` 的游标与 `memory_read` 的 `ref`/`next_offset` 必须由调用方在下一轮原样回传，MCP 层不保存分页状态；游标跨设置/权限变化会以 `memory_scope_changed`/`memory_cursor_expired` 失败。
- 未验证：真实大库（数万条目、长正文）下 `_fit` 对 `entries` 的丢弃与 `content` 截断行为；单测覆盖预算与 `content_truncated`，未做性能/大库实测。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_mcp_tools.py` | 默认写拒绝且库不变、显式写只接受 text/URL、读工具返回 `item_id`/`sources`/正文与 `format`、关闭读工具、secret 捕获与 secret 读取拒绝、非法 capture/read 输入的结构化错误、`info_get`/`info_search` 输出上限与 `max_text_chars` 收紧、`internal_error` 不泄露、官方 SDK 注册与 `call_tool` 往返、只读服务器的写拒绝。 |
| `tests/test_mcp_stdio.py` | 真实子进程 stdio 往返：6 个工具列表、capture→search→get→ask→update→job_status 全链路，断言引用、修订号从 1 到 2 与条目标题，以及结果 JSON 可序列化。 |
| `tests/test_services_rag.py`（MCP 段） | `info_ask` 默认 `ask_not_allowed`、`allow_ask` 后返回离线 extractive 回答、`mode=llm` 无 `allow_llm` 时 `llm_not_allowed`；`info_update` 默认 `write_not_allowed`、显式写成功与过期 `expected_revision` 的 `revision_conflict`。 |
| `tests/test_memory_mcp.py`（11） | 默认无记忆 scope、`info:read` 不隐含、默认不注册记忆工具、`memory:read` 注册 4 个只读工具、`memory:write` 不注册写工具、status/overview 稳定形状、find/read 往返、参数边界与结构化错误、read 输出预算（`content_truncated`）、status 剔除任务 `error_message`、内部错误不泄漏。 |

## 变更记录

- 2026-11-28：`info_get` 条目字段子集新增只读 `format`，`info_update` 不支持修改格式；涉及 `src/infoworld/mcp_server.py`、`tests/test_mcp_tools.py`；验证：`pytest -q tests/test_mcp_tools.py` → 通过（见本轮总体验证记录）。
- 2026-11-27：新增独立记忆 scope（`memory:read`/`memory:write`，默认不授予）与 4 个只读记忆工具（仅 `memory:read` 时注册），补充拒绝码 `memory_scope_not_allowed`、固定 local audience、输出预算（find 不含正文、read 截断带 `content_truncated`、status 剔除任务 `error_message`）与 `mcp serve --allow-memory-read/--allow-memory-write`；涉及 `src/infoworld/mcp_server.py`、`src/infoworld/cli.py`、`tests/test_memory_mcp.py`；验证：`pytest -q tests/test_memory_mcp.py` → 11 passed，`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

