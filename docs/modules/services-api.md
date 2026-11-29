# 模块：应用服务与 API（services-api）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-core.md`](rust-core.md)。**

> 代码位置：`src/infoworld/services/`、`src/infoworld/api/`
> 相关设计：[总体设计](../information-butler-design.md) §6.4、§12.1；[IPC 契约](../ipc-contract.md) §5、§6；[实施计划](../implementation-plan.md) §1、§3
> Rust 对应层：M1.5 的嵌入式用例 facade 见 [`rust-core.md`](rust-core.md)；本文件只描述尚未删除的 Python `InfoService`/`ApplicationAPI`，不再代表当前 Tauri 数据路径。

## 职责与边界

- `InfoService` 是本地核心唯一的业务服务：文本/文件/URL 收入、元数据更新、条目读取与全文/混合检索、问答与 Agent 门面、解析与模型设置、索引维护、任务查询/取消/重试，以及持久记忆门面。CLI、MCP、桌面都通过 `ApplicationAPI`（或 IPC 远程实现）复用，不直接碰 SQL。
- `ApplicationAPI` 是稳定的 JSON 门面：把领域对象转成 JSON-safe 字典，把 `InfoWorldError` 映射为 `{"ok": false, "error": {...}}`，并负责数据目录解析与存储设置读写；它只持有一个 `InfoService`，不另开数据库连接。
- 文件收入在 `enqueue_parse=True` 时把解析任务与条目写入同一数据库事务（Outbox）；文本与 URL 收入不创建解析任务。
- 不负责：SQL/迁移与对象存储实现（`storage/`）、解析器与分块（`parsing/`）、任务领取与 Worker 执行（`jobs/`）、JSON-RPC 帧与传输（`ipc/`）、桌面驼峰 DTO（Rust 桥接）、RAG/Agent 算法细节（`rag/`、`agent/`）、记忆算法与记忆 SQL（`memory/`）。
- 生命周期：`InfoService` 持有 SQLite 与对象库连接，`close()` 幂等；关闭后业务方法抛 `service_closed`。`ApplicationAPI` 同样支持上下文管理器。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/services/info_service.py` | `InfoService` 全部业务方法：收入、更新、读取/搜索、RAG/Agent、设置、索引与任务门面。 |
| `src/infoworld/services/__init__.py` | 只导出 `InfoService`。 |
| `src/infoworld/api/application.py` | `ApplicationAPI`、`default_data_dir`、`_PUBLIC_OPERATIONS`、`invoke`、`error_response`。 |
| `src/infoworld/api/serialization.py` | `to_jsonable`、`item_payload`、`detail_payload`、`search_result_payload`。 |
| `src/infoworld/api/__init__.py` | 导出 `ApplicationAPI`、`default_data_dir` 与序列化函数。 |

## 当前实现

### 收入与更新
- `capture_text` 校验文本/标题/枚举/元数据，`classify_item` 生成类别、独立格式（`format="text"`）与关键词标签；在同一事务写入 `items`、`sources`、`documents`（含 `documents_fts`）、分块与首条 `revisions`；提交后按需刷新向量。
- `capture_file(path, storage_mode="managed"|"reference", enqueue_parse=False)`：managed 先经 `ObjectStore.put_file` 流式复制、算 SHA-256、原子移动并按内容去重；reference 只计算哈希、记录绝对路径，不复制不改源文件。分类按文件名扩展名与 MIME 推导 `format`（未知为 `None`）；目录返回 `directory_capture_unsupported`，`secret` 在写入前返回 `secret_not_supported`。
- `capture_url` 仅 `normalize_http_url` 与元数据落库，不联网、不建解析任务；URL 不抓取，`format` 固定为 `None`。
- `update_item(item_id, expected_revision, title|summary|category|tags, actor)` 只改白名单元数据；`format` 不可改（保持原值，也不进 revision patch）。revision 递增并记录 `Revision`。存在规范文档时复制其正文到新 revision 并重新分块，使标题、引用与当前 revision 一致。冲突抛 `revision_conflict` 且不写库；空 patch 抛 `validation_error`。
- 收入/更新提交后调用 `_maybe_update_embeddings`：`local_hashing` 且向量索引可用时同步嵌入，否则尽力入队 `embed_document`；嵌入失败不影响已提交数据。

### 读取、检索与聚合
- `get_item` 返回条目及 sources/assets/documents/revisions；`list_items` 上限 200，`search`/`search_details` 上限 100；搜索通过 `tokenize_search_query` 把操作符当普通词，短 CJK 词走绑定 LIKE 回退。
- `list_details`/`search_details` 用 `_details_for_items` 批量取四类关联行（固定查询数）；搜索命中按 item 去重并保留首个排名。
- `search_hybrid`/`ask` 直接返回 `rag` 层 `to_dict()`；向量不可用时带 `degraded`/`degraded_reason`，不把“未生成向量”等同于“无结果”。
- `agent_ask` 未给 `session_id` 时生成 `agent-<uuid>`；流式运行由 `AgentRunRegistry` 在后台线程执行，`agent_events` 不等待模型。

### 任务门面
- `enqueue_item`、`get_job`、`list_jobs(status, item_id, limit, offset)`、`job_counts`、`cancel_job`、`retry_job` 委托 `JobQueue`；`job_counts` 用一条聚合 SQL 返回各状态精确计数。
- `process_jobs(max_jobs)` 每次新建 `ProcessingService`，注入共享的数据库、对象库、队列、索引、向量索引与解析器注册表，再调用 `run`。
- `ApplicationAPI.list_jobs` 用 `items_by_ids` 一次批量补齐 `item_title`/`item_type`；`ApplicationAPI.capture_file` 固定 `enqueue_parse=True` 并返回最新 `job_id`。

### 设置、索引与模型凭据
- 解析设置：`parsing_settings`/`update_parsing_settings`（合并校验后原子保存并重建注册表）/`parsing_status`。
- 索引：`index_status`、`rebuild_index`（同步重建分块代际并刷新向量代际）、`vector_index_status`、`rebuild_vector_index`、`index_pending_vectors`。
- 模型：`model_settings`/`save_model_providers`/`update_model_provider_key`/`list_models`/`test_model`；凭据字段只含 `api_key_configured`/`api_key_source`，明文密钥只写 `secrets.json`；`update_model_provider_key` 支持 `clear_api_key`。
- 存储：`get_storage_settings` 返回运行目录、`configured_data_dir`、`source`、`can_update`、`restart_required`；`update_storage_settings` 只允许 `data_dir` 且 `source` 为 settings/default，写 bootstrap 后要求重启。

### 持久记忆门面

- `InfoService.memory` 返回唯一的 `MemoryService`（`memory/service.py`），`InfoService.process_jobs` 把它绑定为 `memory_runner`；`ApplicationAPI` 把 15 个记忆方法原样转发给门面，**API 层不执行记忆 SQL、不复算公式**。
- 15 个方法：`memory_get_overview`、`memory_get_composition`、`memory_get_completeness`、`memory_list_demands`、`memory_find`、`memory_read`、`memory_upsert`、`memory_feedback`、`memory_forget`、`memory_rebuild`、`memory_status`、`memory_request_confirmation`、`memory_list_audit`、`get_memory_settings`、`update_memory_settings`。
- 读写边界：概览/组成/完成度/需求/状态/设置/审计是只读（**例外** `memory_find` 会写服务端分页游标）；`memory_upsert`/`memory_feedback`/`memory_forget`/`memory_rebuild`/`update_memory_settings` 由门面各自在一个事务内提交，并写 outbox 与脱敏审计。
- `actor` 只允许可信值：外部 `memory_upsert`/`memory_feedback`/`memory_forget` 只接受 `actor="user"`（缺省即 `user`），其他值在写库前以 `validation_error`（`field="actor"`）拒绝；`update_memory_settings` 固定 `user`，`memory_rebuild` 固定 `system`。
- audience 默认 `"local"`；公共 API 不提供受信模型路由授权入口，直接传 `audience="cloud"` 由门面以 `memory_cloud_denied` 拒绝（fail closed）。
- 参数形状：`as_of`/`from_time`/`to_time` 接受 ISO-8601 字符串或带时区 `datetime`（naive 按 UTC、`Z` 归一、空串视为缺省）；`subject` 为 `[{"type","value"}]`；`windows` 为 7/30/90 的天数子集；`include_deleted`/`pinned`/`derived`/`include_forgotten` 必须是 JSON 布尔，服务层严格校验而不做类型转换。
- `memory_request_confirmation` 返回一次性 `confirmation_token`（绑定 operation/target/revision/audience/`expires_at`）；`memory_forget` 必填 `expected_revision` 与 token，`memory_rebuild(include_forgotten=true)` 用于解除抑制时才要求 `suppression_id` + token。
- `ApplicationAPI.invoke` 新增签名绑定预检：调用前用 `inspect.signature(...).bind(...)`，未知/重复/缺失参数 → `validation_error`（`details.field="params"`），不再落成 `internal_error`；业务参数范围仍由门面/子服务校验。

### 显式入口行为采集

- `ApplicationAPI` 的 11 个方法接受可选 `action_id`（缺省生成 `uuid4`），按固定映射各记一条顶层事件：`capture_text/capture_file/capture_url → capture`、`update_item → update`、`get → open`（门面固定 `promotion_eligible=false`）、`search/search_details/search_hybrid → search`、`ask/agent_ask/agent_start → ask`（后两者透传 `session_id`）。
- `query_text` 只来自 `search*` 的 `query` 与 `ask`/`agent_*` 的 `question`；只有设置 `store_query_text=true` 时落库，且事件 DTO 永不返回原文。
- 采集是 best effort：门面吞掉所有异常（学习关闭时 `record_event` 返回 `None`、非法载荷、`action_id` 与另一载荷冲突），已提交的业务结果与错误码不受影响。
- `action_id` 用于幂等：同一 id 重放同一动作返回原事件；不同载荷 → `memory_action_conflict`（在采集边界被吞掉）。`agent_ask`/`agent_start` 各只记一条事件；Agent 内部工具调用与 `agent_events`/`agent_cancel` 不产生事件。经 `ApplicationAPI` 的其他入口（CLI/MCP/桌面）按被调用的方法各自记事件，例如 MCP `info_capture` 捕获后再调用 `get` 会多记一条 `open`。
- 行为学习默认关闭且不回溯：关闭时零写入；没有任何历史回填入口（`backfill_status` 恒为 `none`）。

### 序列化与错误
- `to_jsonable`：`Enum`→值、带时区 `datetime`→UTC ISO-8601（微秒）、`Path`→字符串、dataclass→字典、Mapping/序列递归；naive datetime 抛 `ValueError`，未知类型抛 `TypeError`。`detail_payload` 把 item 字段平铺，附加 sources/assets/documents/revisions 与 `latest_document_id`。
- `error_response` 保留 `InfoWorldError` 的 `code`/`message`/`_json_safe_details(details)`，其他异常一律 `internal_error`/`internal error`/`{}`；可选 `operation`。`invoke` 只接受 `_PUBLIC_OPERATIONS`（59 项，含 15 个 memory 方法）内的操作，未知操作抛 `ValueError`；领域错误与未预期异常都转 envelope，不返回 traceback。
- 数据目录：`default_data_dir()` 走 `resolve_data_dir()`（显式参数 > `INFOWORLD_DATA_DIR` > bootstrap 定位 > `INFOWORLD_HOME`/`~/.infoworld`）；`ApplicationAPI(data_dir)` 传入值等于自动解析结果时仍按自动来源处理。

## 不变量与安全约束

- 所有写入经 `InfoService`；外部入口（CLI/MCP/桌面/IPC）不构造 repository、不执行 SQL。`ApplicationAPI` 只有一个 `InfoService`，不共享第二个数据库连接。
- 文本收入的条目、来源、规范文本、FTS、分块与 revision 在同一事务提交；`_revisions.add` 失败会回滚整笔收入（`tests/test_services_capture_text.py`）。
- 原始数据优先：managed 对象在事务前写入，DB 失败可能留下无引用对象，但原文不会丢；解析派生失败只影响任务与索引。
- 秘密：主库拒绝 `security_level=secret`；全文搜索显式过滤 secret 抛 `InvalidQueryError`；模型 DTO 与 `rag_status` 不返回明文密钥，只返回环境变量名或 `api_key_source`。
- 错误 envelope 形状稳定：未预期异常统一为 `internal_error`，不返回 traceback 或 SQL；`InfoWorldError` 的 `message`/`details` 原样保留（不脱敏，见已知限制）。对应 IPC 契约 §4/§7 对未预期异常的要求。
- 记忆边界：所有记忆读写经 `MemoryService`；`ApplicationAPI` 不出现记忆 SQL 或算法，服务层是唯一事务边界；`actor` 白名单（外部仅 `user`）与 `audience="cloud"` fail closed 在门面执行。
- 采集边界：显式入口采集绝不改变业务结果；关闭学习时零写入、零报错；`action_id` 冲突被吞掉而不是抛给用户。
- 记忆连接语义：组成/完成度/需求/上下文/实时概览经 `snapshot_read()` 一致读快照（见 [存储层](storage.md)）；`find`（写游标）、`read`、`status`、`audit`、`settings` 走共享 `read()`。`memory_status` 只读元数据，MCP/Agent 的记忆工具输出另按各自白名单裁剪（`find` 不含正文，`read` 才回正文）。
- 任务 DTO 不含正文；任务表只存任务元数据与错误文本。同一 `(item, revision)` 的解析任务由幂等键唯一（细节见 [后台任务](jobs.md)）。
- 并发：`update_item` 以 `expected_revision` 做乐观并发；`capture_file(enqueue_parse=True)` 的任务写入与外层事务同生共死。

## 已知限制

- 数据库失败可能留下无引用对象，尚无对象 GC；无删除/回收站与引用文件变更检测（`implementation-review.md` §2 IW-1 保留问题；更新能力后续由 `update_item` 补上）。
- 对象按 SHA-256 物理去重，但没有引用计数。与设计差异：设计 §6.4 要求“对象按哈希物理去重，以引用计数管理”，当前只有对象存在性判断，删除/回收站落地前无法按引用计数方式回收。
- 文件只有后台解析完成后才具有可全文检索的规范文本（`implementation-review.md` §2 IW-1）。
- `rebuild_index` 同步执行，超大资料库会阻塞调用方；审查记录已把后台化与进度列为后续项（`implementation-review-round5.md` §4）。
- 条目详情 DTO 会返回文件来源的绝对路径：`sources[].uri` 与 `capture_file` revision patch 的 `original_path`（`tests/test_jobs_worker.py` 断言 `sources[0].uri` 等于源文件绝对路径）。桌面需要它显示来源；若将来向远程/多用户暴露 DTO 需重新评估（源码观察，非审查记录条目）。
- 错误响应可能带本地路径：`capture_file` 在文件不存在或目录收入失败时把 `path` 放进 `ValidationError`/`UnsupportedOperationError` 的 details，`error_response` 原样序列化，不做脱敏。IPC 契约 §4 的“不含绝对路径”只约束未预期异常；当前入口仅本机使用（源码观察）。
- `InfoService.list_jobs` 未暴露 `job_type` 过滤，虽然 `JobQueue.list_jobs` 支持该参数（源码观察）；同样未暴露 `subject_type`，IPC 也不传该过滤，全局记忆任务只能靠 `item_title=null` 识别。
- 采集点只挂在 `ApplicationAPI` 的 11 个方法上：凡经 `ApplicationAPI` 的外部入口（CLI、MCP、桌面 IPC）都会按被调用的方法记一条事件；Agent 内部工具与 `InfoService` 直接调用不产生事件。注意 MCP 的 `info_capture` 捕获后还会调用 `api.get` 读取来源，`info_search` 在命中缺少 locator 时也会逐条调用 `api.get`，因此一次 MCP 调用可能额外产生 `open` 事件（当前实现如此，未做去重）。
- 没有历史回填：采集只覆盖开启学习之后发生的调用，采集前的操作无法补记；`backfill_status` 恒为 `none`。
- 记忆写入没有 CLI/MCP/桌面入口：`memory_upsert`/`memory_feedback`/`memory_forget`/`memory_rebuild` 目前只能经服务方法与 IPC 调用；`memory_feedback`/`memory_forget` 的 IPC 白名单不接受 `actor`（只能本地 API 关键字传，且仅 `user`）。
- 本地 API 的关键字参数（如 `actor`）比 IPC 白名单更宽：绕过 `ApplicationAPI` 直接调用 `InfoService.memory` 可以传更多参数，但 `actor` 等可信字段仍由门面约束。
- 未验证：`invoke` 签名预检对位置参数与关键字混用的覆盖（测试覆盖未知/缺失参数）；`_PUBLIC_OPERATIONS` 继续增长时的维护成本（当前 59 项）。
- 未验证：常驻核心重启后是否真正采用 `update_storage_settings` 写入的新目录。本模块只写 bootstrap 并返回 `restart_required`，启动解析在 `runtime/`，本次未读该路径。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_services_capture_text.py` | 文本收入持久化与重开可检索、`format="text"`；元数据/策略；revision 写入失败整笔回滚；空/非文本与非法参数；secret 拒绝；关闭后拒绝使用。 |
| `tests/test_services_files.py` | managed 元数据、对象与重开；Markdown 文件解析后与 `update_item` 后 `format` 仍为 `markdown`；相同内容物理去重；reference 不复制/不修改、相对路径存为绝对路径；空文件；目录拒绝；校验失败不落库。 |
| `tests/test_services_url.py` | URL 仅元数据不抓取（替换 socket 仍成功）、`format` 为 `None`；标题/策略；非法协议、凭据与超长 URL 拒绝；secret 拒绝。 |
| `tests/test_services_list_search.py` | 列表排序/分页/过滤；CJK/英文搜索与摘要；搜索 secret 拒绝；空查询与非法 limit；FTS 特殊字符不破坏库；重开后可搜；聚合详情顺序与关联行。 |
| `tests/test_services_rag.py` | hybrid payload、`mode=fts` 降级与非法 mode；本地嵌入计数；`update_item` 新 revision 且旧正文仍可搜；`rag_status` 形状且不含密钥。 |
| `tests/test_api_application.py` | JSON-safe 收入/详情；`job_counts` 精确计数；任务中心取消/重试/处理；错误 envelope 隐藏内部细节；重开、特殊字符、数据目录环境变量。 |
| `tests/test_memory_service.py`（10） | 设置默认值与更新、按设置门控的事件采集、upsert/feedback/find/read 往返、偏好必须确认、cloud 受众被拒、snapshot 概览不暗中切 live、组成/完成度/需求载荷、遗忘令牌与抑制、status/audit 载荷、篡改 ref 拒绝。 |
| `tests/test_memory_api.py`（14） | 15 个方法公开可 `invoke`、非法参数结构化、关闭采集零事件、11 个入口每个动作一条事件、subject 过滤、`action_id` 幂等、Agent 内部工具不产生额外事件、采集失败不影响业务、冲突 `action_id` 被吞、IPC 白名单与固定契约一致、`RemoteApplicationAPI` 覆盖全部记忆方法、IPC dispatch 往返、query 只在显式 opt-in 后落库。 |
| `tests/test_integration_jobs.py` | 文件收入与任务同事务；enqueue 失败回滚条目；API 收入→后台处理→搜索；CLI/MCP 跨层错误码与引用定位。 |

## 变更记录

- 2026-11-28：收入写入独立 `format`（文本 `text`、文件按扩展名/MIME 推导、URL 为 `None`），`update_item` 明确不修改 `format`；涉及 `src/infoworld/services/info_service.py`、`src/infoworld/jobs/worker.py`、`tests/test_services_capture_text.py`、`tests/test_services_files.py`、`tests/test_services_url.py`；验证：上述三个测试文件 → 通过（见本轮总体验证记录）。
- 2026-11-27：新增持久记忆门面（`InfoService.memory` + `ApplicationAPI` 15 个方法，`_PUBLIC_OPERATIONS` 44→59）与 11 个显式入口的行为采集（可选 `action_id`、best-effort、默认关闭）；`invoke` 增加签名绑定预检；涉及 `src/infoworld/services/info_service.py`、`src/infoworld/api/application.py`、`tests/test_memory_service.py`、`tests/test_memory_api.py`；验证：`pytest -q tests/test_memory_service.py tests/test_memory_api.py` → 24 passed，`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

