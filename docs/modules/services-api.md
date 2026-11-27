# 模块：应用服务与 API（services-api）

> 代码位置：`src/infoworld/services/`、`src/infoworld/api/`
> 相关设计：[总体设计](../information-butler-design.md) §6.4、§12.1；[IPC 契约](../ipc-contract.md) §5、§6；[实施计划](../implementation-plan.md) §1、§3

## 职责与边界

- `InfoService` 是本地核心唯一的业务服务：文本/文件/URL 收入、元数据更新、条目读取与全文/混合检索、问答与 Agent 门面、解析与模型设置、索引维护，以及任务查询/取消/重试。CLI、MCP、桌面都通过 `ApplicationAPI`（或 IPC 远程实现）复用，不直接碰 SQL。
- `ApplicationAPI` 是稳定的 JSON 门面：把领域对象转成 JSON-safe 字典，把 `InfoWorldError` 映射为 `{"ok": false, "error": {...}}`，并负责数据目录解析与存储设置读写；它只持有一个 `InfoService`，不另开数据库连接。
- 文件收入在 `enqueue_parse=True` 时把解析任务与条目写入同一数据库事务（Outbox）；文本与 URL 收入不创建解析任务。
- 不负责：SQL/迁移与对象存储实现（`storage/`）、解析器与分块（`parsing/`）、任务领取与 Worker 执行（`jobs/`）、JSON-RPC 帧与传输（`ipc/`）、桌面驼峰 DTO（Rust 桥接）、RAG/Agent 算法细节（`rag/`、`agent/`）。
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
- `capture_text` 校验文本/标题/枚举/元数据，`classify_item` 生成分类与标签；在同一事务写入 `items`、`sources`、`documents`（含 `documents_fts`）、分块与首条 `revisions`；提交后按需刷新向量。
- `capture_file(path, storage_mode="managed"|"reference", enqueue_parse=False)`：managed 先经 `ObjectStore.put_file` 流式复制、算 SHA-256、原子移动并按内容去重；reference 只计算哈希、记录绝对路径，不复制不改源文件。目录返回 `directory_capture_unsupported`，`secret` 在写入前返回 `secret_not_supported`。
- `capture_url` 仅 `normalize_http_url` 与元数据落库，不联网、不建解析任务。
- `update_item(item_id, expected_revision, title|summary|category|tags, actor)` 只改白名单元数据；revision 递增并记录 `Revision`。存在规范文档时复制其正文到新 revision 并重新分块，使标题、引用与当前 revision 一致。冲突抛 `revision_conflict` 且不写库；空 patch 抛 `validation_error`。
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

### 序列化与错误
- `to_jsonable`：`Enum`→值、带时区 `datetime`→UTC ISO-8601（微秒）、`Path`→字符串、dataclass→字典、Mapping/序列递归；naive datetime 抛 `ValueError`，未知类型抛 `TypeError`。`detail_payload` 把 item 字段平铺，附加 sources/assets/documents/revisions 与 `latest_document_id`。
- `error_response` 保留 `InfoWorldError` 的 `code`/`message`/`_json_safe_details(details)`，其他异常一律 `internal_error`/`internal error`/`{}`；可选 `operation`。`invoke` 只接受 `_PUBLIC_OPERATIONS`（44 项）内的操作，未知操作抛 `ValueError`；领域错误与未预期异常都转 envelope，不返回 traceback。
- 数据目录：`default_data_dir()` 走 `resolve_data_dir()`（显式参数 > `INFOWORLD_DATA_DIR` > bootstrap 定位 > `INFOWORLD_HOME`/`~/.infoworld`）；`ApplicationAPI(data_dir)` 传入值等于自动解析结果时仍按自动来源处理。

## 不变量与安全约束

- 所有写入经 `InfoService`；外部入口（CLI/MCP/桌面/IPC）不构造 repository、不执行 SQL。`ApplicationAPI` 只有一个 `InfoService`，不共享第二个数据库连接。
- 文本收入的条目、来源、规范文本、FTS、分块与 revision 在同一事务提交；`_revisions.add` 失败会回滚整笔收入（`tests/test_services_capture_text.py`）。
- 原始数据优先：managed 对象在事务前写入，DB 失败可能留下无引用对象，但原文不会丢；解析派生失败只影响任务与索引。
- 秘密：主库拒绝 `security_level=secret`；全文搜索显式过滤 secret 抛 `InvalidQueryError`；模型 DTO 与 `rag_status` 不返回明文密钥，只返回环境变量名或 `api_key_source`。
- 错误 envelope 形状稳定：未预期异常统一为 `internal_error`，不返回 traceback 或 SQL；`InfoWorldError` 的 `message`/`details` 原样保留（不脱敏，见已知限制）。对应 IPC 契约 §4/§7 对未预期异常的要求。
- 任务 DTO 不含正文；任务表只存任务元数据与错误文本。同一 `(item, revision)` 的解析任务由幂等键唯一（细节见 [后台任务](jobs.md)）。
- 并发：`update_item` 以 `expected_revision` 做乐观并发；`capture_file(enqueue_parse=True)` 的任务写入与外层事务同生共死。

## 已知限制

- 数据库失败可能留下无引用对象，尚无对象 GC；无删除/回收站与引用文件变更检测（`implementation-review.md` §2 IW-1 保留问题；更新能力后续由 `update_item` 补上）。
- 对象按 SHA-256 物理去重，但没有引用计数。与设计差异：设计 §6.4 要求“对象按哈希物理去重，以引用计数管理”，当前只有对象存在性判断，删除/回收站落地前无法按引用计数方式回收。
- 文件只有后台解析完成后才具有可全文检索的规范文本（`implementation-review.md` §2 IW-1）。
- `rebuild_index` 同步执行，超大资料库会阻塞调用方；审查记录已把后台化与进度列为后续项（`implementation-review-round5.md` §4）。
- 条目详情 DTO 会返回文件来源的绝对路径：`sources[].uri` 与 `capture_file` revision patch 的 `original_path`（`tests/test_jobs_worker.py` 断言 `sources[0].uri` 等于源文件绝对路径）。桌面需要它显示来源；若将来向远程/多用户暴露 DTO 需重新评估（源码观察，非审查记录条目）。
- 错误响应可能带本地路径：`capture_file` 在文件不存在或目录收入失败时把 `path` 放进 `ValidationError`/`UnsupportedOperationError` 的 details，`error_response` 原样序列化，不做脱敏。IPC 契约 §4 的“不含绝对路径”只约束未预期异常；当前入口仅本机使用（源码观察）。
- `InfoService.list_jobs` 未暴露 `job_type` 过滤，虽然 `JobQueue.list_jobs` 支持该参数（源码观察）。
- 未验证：常驻核心重启后是否真正采用 `update_storage_settings` 写入的新目录。本模块只写 bootstrap 并返回 `restart_required`，启动解析在 `runtime/`，本次未读该路径。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_services_capture_text.py` | 文本收入持久化与重开可检索；元数据/策略；revision 写入失败整笔回滚；空/非文本与非法参数；secret 拒绝；关闭后拒绝使用。 |
| `tests/test_services_files.py` | managed 元数据、对象与重开；相同内容物理去重；reference 不复制/不修改、相对路径存为绝对路径；空文件；目录拒绝；校验失败不落库。 |
| `tests/test_services_url.py` | URL 仅元数据不抓取（替换 socket 仍成功）；标题/策略；非法协议、凭据与超长 URL 拒绝；secret 拒绝。 |
| `tests/test_services_list_search.py` | 列表排序/分页/过滤；CJK/英文搜索与摘要；搜索 secret 拒绝；空查询与非法 limit；FTS 特殊字符不破坏库；重开后可搜；聚合详情顺序与关联行。 |
| `tests/test_services_rag.py` | hybrid payload、`mode=fts` 降级与非法 mode；本地嵌入计数；`update_item` 新 revision 且旧正文仍可搜；`rag_status` 形状且不含密钥。 |
| `tests/test_api_application.py` | JSON-safe 收入/详情；`job_counts` 精确计数；任务中心取消/重试/处理；错误 envelope 隐藏内部细节；重开、特殊字符、数据目录环境变量。 |
| `tests/test_integration_jobs.py` | 文件收入与任务同事务；enqueue 失败回滚条目；API 收入→后台处理→搜索；CLI/MCP 跨层错误码与引用定位。 |

## 变更记录

- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。
