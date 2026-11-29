# 模块：存储层（storage）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-storage.md`](rust-storage.md)。**

> 代码位置：`src/infoworld/storage/`
> 相关设计：[总体设计](../information-butler-design.md) §6.1–§6.4 存储方式/数据目录/逻辑模型/一致性、§13 安全与密码保险库；[IPC 契约](../ipc-contract.md) §5 方法白名单、§6 桌面 DTO 映射；[RAG 设计](../rag-agent-mcp-design.md) §2 数据模型（schema v3）、§4.2 `storage/vectors.py`；[Agent 历史设计](../agent-history-design.md) §2 数据模型（schema v4）；[持久记忆设计](../persistent-memory-design.md) §5 数据模型（schema v5）、[本轮实施契约](../persistent-memory-implementation.md) §3；[第七轮审查](../implementation-review-round7.md) §2；[第六轮审查](../implementation-review-round6.md) §1.1、§2、§5；[第三轮审查](../implementation-review-round3.md) §3、§4；[第二轮审查](../implementation-review-round2.md) §4.5

## 职责与边界

- 管理进程内唯一的 SQLite 连接：WAL/外键/忙等待、schema v6 建表与 v0–v5 迁移、`BEGIN IMMEDIATE` 事务与嵌套 savepoint、`read()` 与 `snapshot_read()` 两种读取语义（`database.py`）。
- 提供参数化仓储与批量读取（items/sources/assets/documents/chunks/revisions），把行映射回领域模型（`repositories.py`）。
- 构造安全的全文查询（FTS5 `trigram`/`unicode61` 与 LIKE 回退），把可见性与过滤 SQL 收敛到一处（`search.py`、`sql_filters.py`）。
- 维护分块索引代际：影子重建、原子切换、保留上一代、逐文档重分块（`index.py`）。
- 维护内容寻址对象库：临时文件流式写入、哈希分桶、按内容物理去重、对象键校验（`object_store.py`）。
- 维护向量索引代际与精确余弦检索：影子重建、增量嵌入、pending 补齐、失败降级（`vectors.py`）。
- 以独立文件保存模型凭据：Windows DPAPI / 其他平台 `0600`、原子写入、明文仅供进程内 provider 装配（`secrets.py`）。
- 不负责：分块与解析算法本身（`parsing/chunking.py` 提供 `chunk_text`，storage 只做持久化与代际管理）、嵌入计算（`rag/embeddings.py`）、RRF 融合与回答（`rag/hybrid.py`）、任务表（`jobs/repository.py` 用 `CREATE TABLE IF NOT EXISTS` 自管 `jobs`/`job_metadata` 与 `JOB_SCHEMA_VERSION`）、进程级单写入者仲裁（由常驻核心与 `runtime/core.json` 保证，见 `docs/implementation-review-round2.md` §4.5）。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/storage/__init__.py` | 导出 `Database`、`SCHEMA_VERSION`、各仓储、索引管理器、对象库与查询助手 |
| `src/infoworld/storage/database.py` | 连接配置、schema v1–v5 定义与迁移、读写上下文、一致读快照、事务/savepoint、关闭 |
| `src/infoworld/storage/index.py` | `IndexManager`：分块代际状态、重建、逐文档重分块、旧代际裁剪 |
| `src/infoworld/storage/object_store.py` | `ObjectStore`/`StoredObject`/`sha256_file`：SHA-256 分桶对象库 |
| `src/infoworld/storage/repositories.py` | 7 个仓储与行映射、JSON 编解码、批量读取、全文检索实现 |
| `src/infoworld/storage/search.py` | 查询词元化、FTS5 MATCH 构造、LIKE 转义、摘要生成、分词器选择 |
| `src/infoworld/storage/secrets.py` | `SecretStore`：模型凭据文件、DPAPI/base64 保护、原子写入、旧键迁移 |
| `src/infoworld/storage/sql_filters.py` | 检索通道共用的可见性子句与过滤子句生成 |
| `src/infoworld/storage/vectors.py` | `VectorRepository`/`VectorIndexManager`/`EmbeddingIndexStatus`：向量代际与余弦检索 |

## 当前实现

### 目录与文件（由调用方决定）

- `storage` 自己不解析数据根目录：`InfoService` 传入 `<data_dir>/infoworld.db`、`<data_dir>/objects`、`<data_dir>/secrets.json`（`src/infoworld/services/info_service.py` 的 `_DEFAULT_DATABASE_FILENAME`/`_DEFAULT_OBJECTS_DIRECTORY` 与 `SecretStore(self._data_dir)`）。
- 对象库内部再使用 `<objects>/.tmp` 存放未完成的写入。

### 连接、模式与迁移（`database.py`）

- `SCHEMA_VERSION = 6`；`Database(path, *, timeout=5.0)` 支持 `:memory:`（此时 `path` 属性为 `None`），文件路径 `expanduser().resolve()` 后创建父目录，失败抛 `StorageError`。
- 连接配置：`foreign_keys=ON`、`busy_timeout=5000`、`synchronous=NORMAL`、`journal_mode=WAL`、`wal_autocheckpoint=1000`；`row_factory=sqlite3.Row`、`isolation_level=None`、`check_same_thread=False`，用 `threading.RLock` 串行化。
- 表：v1 `items/sources/assets/documents/revisions/app_metadata/schema_migrations` + `documents_fts`；v2 `ALTER items`（`category`、`tags_json`）、`index_generations`、`chunks` + `chunks_fts`；v3 `embedding_generations`、`chunk_embeddings`、`agent_audit`；v4 `agent_sessions`、`agent_messages` 及各自索引；v5 新增 13 张 `memory_*` 表——8 张语义表（`memory_events`、`memory_entries`、`memory_entry_revisions`、`memory_evidence`、`memory_demands`、`memory_snapshots`、`memory_outbox`、`memory_suppressions`）与 5 张支撑表（`memory_checkpoints`、`memory_cursors`、`memory_confirmations`、`memory_audit`、`memory_integrity_checks`）。v5 只建记忆表，**不依赖 `jobs` 表存在**（核心库先于 `JobQueue` 创建）；v6 仅 `ALTER items ADD COLUMN format TEXT`（可空，不回填、不清理旧 `tags_json`）。
- 迁移按 `PRAGMA user_version` 分支（0/1/2/3/4/5）：新库一次建到 v6；旧库在同一 `transaction()` 内按版本分支补齐后续版本组（v1 还要补建 `chunks_fts`；v≤5 补 v6 的 `items.format`），然后写 `schema_migrations(version=6)` 与 `PRAGMA user_version = 6`；版本大于 6 抛 `SchemaError`；迁移不 backfill 分块、分类或行为历史。
- FTS 分词器先试 `trigram`，失败回退 `unicode61`，结果写入 `app_metadata['fts_tokenizer']` 并通过 `Database.fts_tokenizer` 暴露；`chunks_fts` 用同一分词器创建；FTS5 不可用抛 `SchemaError`。
- `read()` 只加锁返回共享连接、不发 `BEGIN`：单语句/单表读取与**需要写副作用**的读取（如 `MemoryService.find` 要写 `memory_cursors` 游标）用它，但多条 SELECT 之间不构成一致快照。
- `snapshot_read()` 从同一数据库文件另开第二个只读连接（`query_only=ON`），`BEGIN` 后先执行一次读把 WAL 快照钉住，再在 `with` 块内交出连接，退出时 `ROLLBACK` 并关闭连接；供组成/完成度/需求/上下文/实时概览/快照构建等跨表聚合使用，保证跨语句看到同一提交点。`:memory:` 库无法开第二连接，退回共享连接（语义与 `read()` 相同）。
- `transaction()` 顶层 `BEGIN IMMEDIATE`，嵌套用 `SAVEPOINT infoworld_sp_<depth>`，`sqlite3.Error` 包装为 `StorageError`，其他异常回滚后原样抛出；`close()` 幂等，重复使用抛 `database_closed`。

### 仓储（`repositories.py`）

- `ItemRepository`：`insert`（含 `format`）、`update_metadata`（title/summary/category/tags/current_revision/updated_at/deleted_at，不改 `format`）、`update_classification`（同时改类别/标签/格式，不动时间戳）、`get(include_deleted=False)`、`list(limit, offset, item_type, security_level, include_deleted)`（`created_at DESC, id DESC`）、`list_by_ids`（一次 `IN (...)`）。
- `SourceRepository`、`AssetRepository`、`DocumentRepository`、`RevisionRepository`：`add` 与 `list_for_item(s)`；批量版本按 `IN (...)` 分组返回 `dict[item_id, list]`，供聚合读取固定次数查询（`docs/implementation-review-round3.md` §4；对应 `docs/ipc-contract.md` §6 的一次请求返回详情负载）。
- `DocumentRepository.add(conn, document, *, item_title)` 同时写 `documents` 与 `documents_fts`；`ChunkRepository.add` 同时写 `chunks` 与 `chunks_fts`（body 为 `heading\ncontent` 或正文）。
- `ChunkRepository.delete_for_document(document_id, generation=None)` 与 `delete_generation` 先按 id 删 FTS 行再删块；其余为 `list_for_document(generation=...)`、`count_for_generation`。
- `SearchRepository.search(...)`：`generation <= 0` 时走文档级 `documents_fts` 兼容路径（只排除已删除/secret，不按修订过滤）；否则按 `should_use_fts` 选 chunk FTS 或 LIKE，并按文档去重（每文档保留最佳块）；`security_level=SECRET` 抛 `InvalidQueryError`；chunk 级 SQL 固定带 `i.deleted_at IS NULL`、`i.security_level <> 'secret'`、`d.revision = i.current_revision`。
- `SearchRepository.search_chunks(...)`：chunk 级命中供混合召回，无代际时返回空列表而不降级到文档级；LIMIT 前放 headroom（`limit*4`，上限 400）；LIKE 路径用 `make_snippet` 生成摘要且 `bm25_rank=0.0`。

### 查询构造（`search.py`、`sql_filters.py`）

- `tokenize_search_query`：`\w+` 提取词元，拒绝空/纯符号、>32 词或单词 >128 字符，按 `casefold` 去重；`build_fts_match` 把每个词元包成双引号并以 ` AND ` 连接，含 `"` 或 NUL 的词元被拒。
- `should_use_fts(tokenizer, tokens)`：`trigram` 要求每个词元 ≥3 字符；`unicode61` 要求不含 CJK；否则走 LIKE。`escape_like`/`like_pattern` 转义 `\ % _`，SQL 统一 `ESCAPE '\'`；`make_snippet(text, tokens, *, max_chars=180)` 在首个命中词附近截取并用 `[...]` 标记。
- `visibility_clauses(item_alias="i")` 固定返回 `deleted_at IS NULL` 与 `security_level <> 'secret'`；`item_filter_clauses(filters, item_alias="i")` 生成 `primary_type`、`category`、逐标签 `json_each(tags_json)`、`updated_at >=/<=`、`security_level` 的绑定参数子句。

### 分块索引代际（`index.py`）

- `IndexManager(database, *, chunker_version=CHUNKER_VERSION, max_chars=DEFAULT_MAX_CHARS)`；`chunker_version` 写入每个 `DocumentChunk`，`rebuild()` 同时把它写入 `app_metadata['chunker_version']`。
- `ensure_current()`：活动代际存在、`status='ready'` 且 chunker 版本一致才复用，否则 `rebuild()`；`status()` 在无活动代际时返回 `status='empty'`。
- `rebuild()` 在单个事务内把遗留 `building` 代际标为 `failed`，取 `MAX(generation)+1`，从 `documents JOIN items` 逐文档写块，统计并置 `ready`，更新 `app_metadata['active_index_generation']`，最后删除 `< generation-1` 的旧代际（保留上一代）。
- `chunk_document(conn, document, *, item_title, generation=None, created_at=None)` 在调用方事务内先删该文档在当前代际的块再重写；`generation <= 0` 时返回 0。服务层在 `capture_*`、解析任务与 `update_item` 里与条目/文档同事务调用。

### 对象库（`object_store.py`）

- `ObjectStore(root)` 创建 `root` 与 `root/.tmp`；`put_file` 边读源文件边算 SHA-256 写临时文件，`fsync` 后 `os.replace` 到 `ab/cd/<sha256>`；目标已存在则删临时文件并返回 `created=False`（物理去重）。源文件只读。
- `put_bytes`、`sha256_file(path)`（返回 `(hexdigest, size)`）、`path_for(key, must_exist=True)`（正则校验键，拒绝路径穿越）、`exists`、`cleanup_temporary_files()`；结果值对象为 `StoredObject(key, sha256, size_bytes, created)`。

### 向量索引（`vectors.py`）

- `VectorRepository`：`add_many(conn, generation, rows)` 以 `ON CONFLICT(chunk_id, generation) DO UPDATE` 覆盖写、`delete_for_item`、`count_for_generation`、`search(...)`（解码 float32 BLOB；维度不符或解码失败的行跳过；`similarity <= 0` 丢弃；`heapq.nlargest` 取 Top-N）。
- `VectorIndexManager(database, *, embedder=None, batch_size=32)`：`batch_size` 限 1–256；`status()` 汇总活动代际、`index_generation`、`expected_chunk_count`、`pending_chunks`、`usable`、`provider_available`、`last_error`；无代际时状态为 `disabled`（未配置 embedder）或 `empty`。
- `rebuild()`：读取活动分块代际中当前修订的块（排除已删除/secret），超过 `_MAX_REBUILD_CHUNKS = 200_000` 抛 `vector_index_too_large`；分批在事务外嵌入；提交前复核分块代际未变（否则 `vector_index_generation_changed`），事务内写 `building→ready` 代际、切换 `app_metadata['active_embedding_generation']`、清 `embedding_last_error`、裁剪旧代际只留上一代。
- `ensure_current()`：可用即返回；embedder 未配置或 provider 不可用则原样返回；`rebuild()` 抛出的异常被吞掉并写入 `app_metadata['embedding_last_error']`（`code: message`，截断 500 字符）。
- `search_text(query, *, limit=20, filters=None)`：无 embedder / 不可用 / query 为空返回空列表，查询向量维度与代际不符抛 `embedding_dimension_mismatch`；`index_document`/`index_item`/`pending_item_ids(limit=100)`/`index_pending(limit=100)` 支持增量与补齐，写入前复核活动嵌入代际未变（否则返回 0 等待重试）。

### 秘密存储（`secrets.py`）

- `SecretStore(data_dir)` 读写 `<data_dir>/secrets.json`，结构 `{"version": 1, "secrets": {...}}`；条目键为 `llm_api_key`（旧版单提供商）与 `llm_api_key:<provider_id>`。
- `provider_secret_name(provider_id)` 要求 `^[a-z][a-z0-9_-]{0,63}$`，非法值抛 `ValidationError` 且不回显；`validate_api_key` 拒绝空/纯空白/超 `MAX_API_KEY_CHARS=8192`/含 NUL、CR、LF 的值。
- Windows 用 DPAPI CurrentUser 加密后 base64（`protection: "dpapi_current_user"`）；其他平台仅 base64（`protection: "none"`）并依赖 `0o600`。文件 DACL 由 `runtime/acl.py` 的受保护 DACL 提供（仅 SYSTEM 与当前用户，见 `docs/implementation-review-round3.md` §3）。
- `_write` 先写 `mkstemp` 临时文件并 `fsync`，调用 `runtime.acl.restrict_file_to_current_user` 后再 `os.replace`，并对最终文件再强化一次；读写与解码失败统一转 `SecretStoreError`（值校验失败仍抛 `ValidationError`），不回显路径或内容。
- `migrate_legacy_api_key(provider_id)` 只复制旧条目、不删除、幂等；`clear_api_key`/`clear_provider_api_key` 幂等。
- 明文读取只有 `read_api_key`/`read_provider_api_key`（进程内 provider 装配用）；模型设置 DTO 只返回 `api_key_configured`/`api_key_source`（`services/info_service.py` 的 `model_settings`）。

## 不变量与安全约束

- 一个 `Database` 实例持有一条连接并自行串行化；写操作必须走 `transaction()`，顶层 `BEGIN IMMEDIATE` 串行化写事务，嵌套调用用 savepoint 而不是提前提交外层工作单元。
- `PRAGMA foreign_keys = ON` 与 WAL 在每个连接上设置；子表均 `ON DELETE CASCADE`，`chunk_embeddings` 经 `chunks`/`items` 级联清理。
- 所有 SQL 值都用 `?` 绑定；唯一拼接的是固定列名与别名（`sql_filters.py` 只插入固定别名）。
- FTS 是物化派生表、没有触发器：`documents_fts`/`chunks_fts` 只能由仓储在同一事务内手工同步。
- 检索只返回 `d.revision = i.current_revision` 的块，并必须排除已删除与 `security_level='secret'` 的条目；repository 与服务层还会显式拒绝把 `security_level` 过滤设为 `secret`。
- 分块与向量都是派生数据：`documents` 是唯一事实来源；查询只读活动代际（`app_metadata.active_index_generation` 与 `active_embedding_generation`），重建失败不污染当前代际。
- 旧代际只保留一代（`keep_from = generation - 1`），更老的代际连同 FTS/向量行删除。
- 对象按 SHA-256 物理去重，键固定为 `ab/cd/<sha256>`；写入必须经临时文件 + `fsync` + `os.replace`；源文件只读。
- 秘密只写入独立文件，不进入 SQLite、FTS、向量、日志或响应 DTO；对外只暴露 `api_key_configured`/`api_key_source`，明文读取仅限进程内 provider 装配；写入前先限制权限，失败按 `secret_store_error` 报错。
- 秘密文件权限：Windows 用受保护 DACL（仅 SYSTEM 与当前用户，无继承/拒绝项），其他平台 `0o600`；权限无法设置或校验不通过时按写入失败处理，不降级为宽松权限。
- schema 版本只增不减：`user_version > SCHEMA_VERSION` 拒绝启动；`schema_migrations` 记录目标版本。
- 迁移原子性：新库建到 v6 或任一旧库升级，都在单个 `BEGIN IMMEDIATE` 事务内完成全部版本组；任一条 DDL 失败整体回滚，`user_version` 只在提交前最后写入，不会留下半迁移库。jobs 的 v1→v2 表重建由 jobs 模块自管（见 [后台任务](jobs.md)）。
- v5 记忆表的枚举、安全级、区间、跨字段一致性与“同键只有一行 ready 快照”全部由 SQL `CHECK` 与部分唯一索引表达；聚合/学习/上下文路径在 SQL 之前对 secret 与未知安全值 fail closed（细节见 [持久记忆](memory.md)）。
- 一致读：需要跨语句一致快照的聚合必须用 `snapshot_read()`；`read()` 只用于单语句/单表读取与需要写副作用的读取（如 `find` 写游标）。快照连接是 `query_only`，退出时必定 `ROLLBACK` 并关闭，不提交任何东西。
- 进程级单写入者由常驻核心保证（`runtime/core.json` 存在时 CLI/MCP 必须走 IPC），`Database` 本身不做跨进程锁。

## 已知限制

- 向量检索是 Python 内暴力余弦扫描，未实现 ANN；Reranker 未实现。来源：`docs/implementation-review-round6.md` §5。
- 默认 `local_hashing` 只是词法近似信号，不承诺语义召回；OpenAI 兼容/Ollama 的真实端点、超时、鉴权与维度差异未实机验收（测试用可替换传输层）。来源：`docs/implementation-review-round6.md` §5。
- 远端 provider 首次构建向量代际可能同步阻塞设置更新/启动；`ensure_current()` 在 provider 未配置时只返回不可用状态、不记录 `last_error`。来源：`docs/implementation-review-round6.md` §5。
- 一次向量重建超过 `_MAX_REBUILD_CHUNKS = 200_000` 块会直接拒绝（`vector_index_too_large`），没有后台分片重建。
- 对象没有引用计数、删除或回收：`ObjectStore` 只有 `put_file`/`put_bytes`/`path_for`/`exists`/`cleanup_temporary_files`。来源：`docs/information-butler-design.md` §6.4 要求"以引用计数管理"。
  - 与设计差异：物理去重已实现，引用计数与回收站语义未实现。
- 没有条目/文档的硬删除路径（代码中无 `DELETE FROM items|documents`），软删除只写 `items.deleted_at`；`documents_fts`/`chunks_fts` 因此没有对应的清理代码。来源：`docs/information-butler-design.md` §6.4 的"永久清除需删除索引、对象引用"。
  - 与设计差异：永久清除流程未实现。
- `Database.read()` 不发 `BEGIN`，批量读取的每条 SELECT 各自独立；聚合读取需要同一快照时必须改用 `snapshot_read()`（v5 起组成/完成度/需求/上下文/实时概览/快照构建已这样做）。`docs/implementation-review-round3.md` §4 描述的“在单个读事务内完成”仍不适用于 `read()`。
  - 与设计差异：普通 `read()` 路径不保证同一快照；本轮以新增 `snapshot_read()` 收敛记忆聚合，未改写旧仓储读取。
- 标签过滤依赖 SQLite `json_each`（JSON1）；代码没有检测缺少 JSON1 的构建。未验证：该场景下的失败方式。
- `generation <= 0` 的文档级检索兼容路径不按 `d.revision = i.current_revision` 过滤，直接使用该分支可能命中旧修订的 `documents_fts` 行；服务层始终传活动分块代际，因此正常入口不会走该分支。
- schema 迁移只覆盖 v0–v5 → v6，且只做 DDL 与版本记录、不做数据校验或 backfill（记忆表不反填行为历史，v5 旧条目的 `items.format` 保持 `NULL`）；v1 库的分块依赖服务启动时 `IndexManager.ensure_current()` 重建。
- `snapshot_read()` 每次聚合都新开并关闭一个只读连接，没有连接池；长聚合会持有读事务并暂时阻止 WAL checkpoint，未在 5 万条目/100 GB 量级实测其开销与 WAL 增长。
- 未验证：`:memory:` 数据库路径下 `snapshot_read()` 退回共享连接后的并发一致性（该路径只在测试中使用，语义等同 `read()`）。
- 非 Windows 平台秘密值只是 base64、不是加密，仅靠 `0600`；见 `docs/ui-provider-storage-review.md` §「保留边界」。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_storage_database.py` | 首次打开创建目录与库，校验 WAL、外键、`user_version`、`schema_migrations` 与表集合；`items.format` 列存在（v6）；`Item.format` 往返与 `update_classification` 同时刷新类别/标签/格式；v5→v6 升级只加列、旧条目 `format` 为 `NULL`；Python 异常回滚事务；外键拒绝孤立行；绑定参数不执行 SQL；`user_version` 高于支持版本抛 `SchemaError`；`close()` 幂等且关闭后使用抛 `database_closed` |
| `tests/test_storage_objects.py` | `put_file` 的 `ab/cd/<sha256>` 键、内容正确、源文件不变、无残留临时文件；相同内容只落一份；`put_bytes` 去重与空文件；`sha256_file` 只读（大小与 mtime 不变）；非法键（含 `../items`）拒绝；缺失对象/源文件报 `ObjectStoreError`；`cleanup_temporary_files` 清理废弃临时文件 |
| `tests/test_storage_search.py` | FTS 与 LIKE 回退（中文短词走 LIKE、`score=0.0`、摘要含 `[...]`）；标题命中；`item_type`/`security_level` 过滤与 `limit`；查询 secret 抛 `InvalidQueryError`；FTS 特殊字符（`NEAR(`、`*`、`OR 1=1 --`、注入字符串）按字面量处理；token 化、转义与摘要助手 |
| `tests/test_storage_vectors.py` | 空库状态 `empty`；重建记录 provider/model/dimensions 与计数；`search_text` 排序、过滤与不可用时空结果；增量 `index_item` 与 `pending_item_ids`/`pending_chunks`；分块代际变化后失效、`ensure_current` 重建并裁剪到 ≤2 代；provider/维度切换保留上一代；不可用 provider 降级、provider 异常写入 `last_error`；向量检索排除已删除与 secret 条目；新库含 v3/v4/v5 表且 `schema_version == 6` |
| `tests/test_memory_foundation.py` | v5 建记忆表与新表集合、v4→当前版本迁移、`snapshot_read()` 与 `read()` 语义、事件表 CHECK 约束、单事务回滚；设置/审计/抑制签名等记忆基础助手（细节见 [持久记忆](memory.md)） |
| `tests/test_index_generations.py` | 收入后生成分块、`index_status` 计数与检索命中；解析后分类刷新与检索；chunker 版本变化触发新代际与手动重建；旧修订的块不参与检索；v1 库迁移后由服务重建分块并可检索 |
| `tests/test_secret_store.py` | 写-读-替换-清除与临时文件清理；Windows DPAPI + 受保护 ACL（仅 SYSTEM 与当前用户、无继承/拒绝项）、非 Windows `0600`；损坏文件报错不回显内容；非法值不落盘且不回显；`provider_secret_name` 作用域与非法 id；每提供商密钥独立增删；旧密钥迁移只复制一次且保留旧条目 |

## 变更记录

- 2026-11-28：核心 schema 升到 v6，`items` 新增可空 `format` 列（v≤5 升级仅 ALTER、不回填）；`ItemRepository.insert/update_classification` 同步写入格式；涉及 `src/infoworld/storage/{database,repositories}.py`、`tests/test_storage_database.py`、若干 schema 版本断言；验证：`pytest -q tests/test_storage_database.py tests/test_memory_foundation.py` → 通过（见本轮总体验证记录）。
- 2026-11-27：核心 schema 升到 v5（新增 13 张 `memory_*` 表，v0–v4→v5 单事务迁移）并新增 `Database.snapshot_read()` 一致读快照（第二只读连接 + `query_only` + `BEGIN` + 首读钉住 WAL 快照，内存库回退共享连接）；`read()` 保持单语句/写副作用读取语义；涉及 `src/infoworld/storage/database.py`、`src/infoworld/storage/__init__.py`、`tests/test_memory_foundation.py`、`tests/test_storage_vectors.py`；验证：`pytest -q` → 1122 passed（详细结果见 `docs/implementation-review-round7.md`）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

