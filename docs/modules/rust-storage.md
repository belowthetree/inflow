# 存储层（Rust `inflow-storage`）

> 覆盖代码：`crates/inflow-storage/`（`src/` 约 7.1k 行、`tests/` 约 6.2k 行）、`crates/inflow-domain/src/models.rs`、`crates/inflow-domain/src/retrieval.rs`
> **状态：schema v17 已交付（2026-12-19）**。 默认数据根目录自 2026-12-20 起更正为 `~/.inflow`；不自动从 `~/.infoworld` 或 `~/.infoflow` 迁移，需由用户手动改名。在 v14 之上依次增量交付：v15 外部订阅 3 张表（`subscriptions`、`subscription_items`、`subscription_runs`）、v16 定期订阅简报 2 张表（`subscription_digests`、`subscription_digest_runs`）与 v17 `SUBSCRIPTIONS_REBUILD_V17_DDL` 扩展 `subscriptions.kind` CHECK 纳入 `'local_maildir'`（重建事务前按需关闭外键以避免级联误删并校验 `foreign_key_check`）。facade 见 [`rust-core.md`](rust-core.md)，流水线见 [`rust-pipeline.md`](rust-pipeline.md)，订阅架构见 [`../subscription-design.md`](../subscription-design.md)。

## 职责与边界

`inflow-storage` 是重写后核心的持久化层：SQLite 连接与事务、schema、仓储、全文检索、向量索引、内容寻址对象库、数据目录解析、平台密钥与 ACL。

- 依赖方向：`inflow-domain ← inflow-storage`，**只能**依赖 `inflow-domain`。解析、任务、RAG、Agent、记忆都是它的上层，反向依赖一律禁止。
- 它只提供数据访问原语，不含用例编排：什么时候建索引、要不要重解析、何时提示用户，属于 `inflow-core`（M1.5 起）。
- 不读环境变量拼路径：路径解析统一走 [`crate::paths`]，任何模块都不许自己拼数据目录。
- 不向上暴露密钥：`secrets::SecretFile::read_provider_api_key` 只给内部调用方，公开面只有 `api_key_configured()`。

## 关键文件

| 路径 | 作用 |
| --- | --- |
| `src/schema.rs` | 全库唯一当前 DDL、`SCHEMA_VERSION=17`、历史迁移与 `subscriptions`（含 v17 `'local_maildir'` 重建迁移）/ `subscription_items` / `subscription_runs` / `subscription_digests` / `subscription_digest_runs` / `item_vectors.source_revision` / `pipeline_stage_runs.input_fingerprint` 等约束 |
| `src/subscriptions.rs` | 外部订阅与简报存储原语（schema v15–v17）：`subscriptions` CRUD、事务级 `mark_item_seen_if_absent` / `attach_ingested_item`（L1/L2 去重与所有权台账）、软删除保留“已见过”防复活、`subscription_runs` / `subscription_digests` / `subscription_digest_runs` 运行与候选窗口查询及 `plan_subscription_deletion` 安全删源规划 |
| `src/watch.rs` | 外部监控目标存储原语（schema v10）：`WatchTargetKind`、`WatchMode`、`WatchDriveKind`、`WatchTargetStatus`、`WatchTargetRecord`、`upsert_watch_target`（保留显式用户 `watch_mode`）、`set_watch_mode`、`update_watch_state`、`mark_dirty_while_running`、`list_watch_targets`、`watch_targets_for_items`（500 分批零 N+1）与 `delete_watch_target` |
| `src/snapshots.rs` | 条目视觉快照存储原语（schema v9）：`SnapshotRole`（`primary` / `contact_sheet`）、`SnapshotKind`（`model_3d`）、`ItemSnapshot`、`upsert_item_snapshots`、`snapshot_by_id`、`snapshots_for_item_latest`、`snapshots_for_item_revision`、`latest_primary_snapshots_for_items` 与 `latest_snapshots_for_items`（按 500 分批零 N+1） |
| `src/folders.rs` | 文件夹快照与索引目录树（schema v8）：`upsert_snapshot_with_entries`、`list_entries`（名称/路径/已存摘录搜索）、采样/预览条目列表与 promoted 子文件链接 |
| `src/search_history.rs` | 搜索历史存储原语（schema v7）：`record_instant_click` / `upsert_agent_search`（同轮 10 分钟跨 kind 合并）、`list_page`（置顶优先/关键词过滤）、`set_pinned`、`delete_entry` 与 `clear_entries`（级联清理独占 `agent_sessions`） |
| `src/db.rs` | `Db`：打开/配置/迁移、`write`（BEGIN IMMEDIATE）、`read`、`snapshot`、`integrity_check`、错误映射、时间戳微秒换算 |
| `src/repositories.rs` | items / sources / assets / documents / chunks / revisions 的读写与聚合 |
| `src/search.rs` | 查询分词与安全化、trigram MATCH 与 LIKE 两条路径、片段生成、过滤器 SQL |
| `src/index.rs` | 索引代际状态机、`Chunker` trait、重建/单文档索引/旧代际裁剪 |
| `src/vectors.rs` | `Embedder` trait、f32 BLOB、点积检索、嵌入代际与增量补建 |
| `src/entity_vectors.rs` | 分类/标签/叙事实体向量：按 provider/model/维度身份写入、跳过未变化文本、事务内守卫 `index_entities_with_guard`、余弦近邻查询、使用计数（单 key `usage_count` 与批量 `usage_counts`）与"仍在使用"（live）计数 |
| `src/item_vectors.rs` | 条目级向量（schema v5；v13 增 `source_revision`；v14 迁移严格重派生）：分块向量均值、事务内 upsert（带 `source_revision`）/ 单行读 / 删除 / 按身份计数、事务内与连接精确余弦近邻 `nearest_items_in`/`nearest_items`（校验 `source_revision = current_revision`、跳过软删除与 secret 与损坏行）、`item_text_hash`、`expected_item_text_hash`、整代回填 `backfill_generation` 与迁移期 `rebuild_verified_for_migration` |
| `src/vault.rs` | 密码保险箱（schema v6）：DPAPI 保护的 master key（`<data>/vault.key`）、AES-256-GCM 封存 / 解封（AAD = `item_id`）、`secrets` 表 CRUD 与 `items_with_secret` |
| `src/objects.rs` | SHA-256 内容寻址对象库（原子写、物理去重、临时文件清理） |
| `src/paths.rs` | 数据目录优先级、`bootstrap.json`、`DataPaths`、`prepare_data_dir`（建目录 + ACL 门禁） |
| `src/platform/mod.rs`、`win.rs`、`unix.rs`、`macos.rs`、`null.rs` | `SecretStore`/`DirAcl` trait；Windows（DPAPI + SDDL）、POSIX（`0700`/`0600` + `geteuid` 回读校验）、macOS（登录钥匙串 KEK + `ring` AES-256-GCM 与 `INFOWORLD_KEYCHAIN_PATH` 隔离钥匙串）及 fail-closed 空实现；另提供 `preferred_ui_languages()` OS 首选显示语言列表探测（Windows `GetUserPreferredUILanguages`/`GetUserDefaultLocaleName`、macOS `CFLocaleCopyPreferredLanguages`、Unix `LC_ALL`/`LC_MESSAGES`/`LANG`） |
| `src/secrets.rs` | `secrets.json`（v1）：按 provider 读写、legacy 迁移、文件 ACL 收紧 |
| `../inflow-domain/src/models.rs` | `Item`/`Source`/`Asset`/`Document`/`Revision`/`DocumentChunk`/`ItemDetail`/`SearchResult` |
| `../inflow-domain/src/retrieval.rs` | `SearchFilters`、`ChunkSearchHit`、`VectorHit` |

## 当前实现

### 连接与事务

- `Db::open(path)`：建父目录 → 打开写连接 → 配 PRAGMA → 迁移/校验 schema。写连接放在 `Mutex<Connection>` 里，**所有写操作串行**。
- PRAGMA：`journal_mode=WAL`（读回校验确实是 `wal`）、`synchronous=FULL`、`foreign_keys=ON`、`busy_timeout=5000`、`wal_autocheckpoint=1000`。
- `Db::write(|tx| ...)`：`BEGIN IMMEDIATE` → 闭包 → 成功 `commit`、失败 `rollback`。**没有隐式嵌套**：仓储只拿 `&Transaction`，组合多个写操作就是放进同一个 `write` 闭包。
- `Db::read(|conn| ...)`：每次开一条 `query_only` 只读连接。这是相对 Python 的有意改动（Python 在 `RLock` 下复用同一连接，`read` 套在 `write` 里会死锁）；代价是每次读多一次 `sqlite3_open`。
- `Db::snapshot(|conn| ...)`：只读连接 + `BEGIN DEFERRED` + 一次 `SELECT` 钉住 WAL 快照，闭包内多条语句看到同一状态，退出 `ROLLBACK`。跨表的记忆聚合用它。
- 时间戳：所有 `*_at` 列存 **UTC 微秒整数**，`db::ts_to_micros` / `ts_from_micros` 是唯一换算点。`inflow_domain::validate::utc_now()` 返回微秒对齐时间，所以域对象落库再读回是精确相等的。
- 错误映射：`rusqlite::Error` → `IwError`（`storage_error`），message 里的数据库路径与数据目录被替换成 `<db>` / `<data-dir>`（§9.10）。
- `integrity_check()` / `foreign_key_violations()` 暴露给测试与维护任务。

### 外部监控目标（schema v10，2026-12-08）

- schema v10 在 v9 之上新增 `watch_targets(item_id PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE, target_kind, watch_mode, canonical_path, drive_kind, status, last_size_bytes, last_mtime_us, last_sha256, last_fingerprint, last_event_at, last_synced_at, last_pipeline_at, consecutive_triggers, cooldown_until, dirty_while_running, deferred_reason, last_error_code, updated_at)` 与两张索引（`idx_watch_targets_status`、`idx_watch_targets_path`）；全库现为 **42 张普通表 + 2 张 FTS5 虚表**。
- `db.rs` 提供 v9 → v10 单事务幂等迁移（及 v1–v9 顺序推进至 v10），通过 `backfill_watch_targets` 仅从库内既有未删除 `items`/`sources`/`assets`/`folder_snapshots` 轻量化回填初始监控目标（**0 磁盘 I/O**），并 re-export `pub use rusqlite::Connection;` 供上层通过 `read_metadata`/`write_metadata` 在只读/写事务内读写配置。
- `src/watch.rs` 提供事务内 upsert（重同步时不覆盖用户显式设置的 `watch_mode`）、状态与元数据/指纹更新、`dirty_while_running` 置位/清除、列表查询与按 500 分批的 `watch_targets_for_items`（供 `inflow-core` 零 N+1 水合 `LibraryItem.watchStatus`）。

### 条目视觉快照（schema v9，2026-12-08）

- schema v9 在 v8（含 `folder_snapshots` / `folder_entries`）之上新增 `item_snapshots(id, item_id REFERENCES items(id) ON DELETE CASCADE, revision, role, kind, object_key, sha256, mime_type, width, height, byte_size, renderer, metadata_json, created_at)`，带 `UNIQUE (item_id, revision, role)` 约束与 `idx_item_snapshots_item(item_id, revision DESC, role)` 索引；全库现为 **41 张普通表 + 2 张 FTS5 虚表**。
- `db.rs` 提供 v8 → v9 幂等迁移（及 v1–v8 顺序推进至 v9），零业务数据改写；`src/snapshots.rs` 提供事务内按 `(item_id, revision)` 替换写入 `upsert_item_snapshots`、单条主键读 `snapshot_by_id`、单条目最新版本读取 `snapshots_for_item_latest` 与按 500 分批的 `latest_primary_snapshots_for_items` / `latest_snapshots_for_items`（供 `inflow-core` 零 N+1 水合列表、检索命中与 Agent 呈现）。

### 文件夹快照与条目列表（folders，schema v8）

- `upsert_snapshot_with_entries(tx, snapshot, entries)` 在单事务内替换 `(item_id, revision)` 快照并重写 `folder_entries`；上一快照中未删除的 `linked_item_id` 按 `relative_path` 自动继承。
- `list_entries(conn, snapshot_id, FolderEntryQuery)` 支持 `parent_path`（`""` = 根）懒展开、格式/类型过滤、稳定排序与 `limit`/`offset` 分页；`total` 与列表使用同一 WHERE 和参数。
- `search` 对 `name`、`relative_path` 与**已存** `folder_entries.excerpt` 做 SQLite `lower()` 子串匹配；NULL 摘录不匹配，三列共用 `escape_like` 生成的 pattern 并统一 `ESCAPE '\'`，`%`/`_`/`\\` 保持字面量。只读库内已抽样摘录，不触发采样或磁盘 I/O；SQLite `lower()` 仍只保证 ASCII 大小写。

### 搜索历史（schema v7）

- `record_instant_click` 以 trim 后的 query、规范化 `search_mode` 与完整 `filters_json` 精确匹配最近 `updated_at` 在十分钟滑动窗口内的 `agent` 或 `instant_click` 行，原地更新点击条目、结果数和时间；命中 Agent 行时保留 kind、session、置顶与创建时间，不再产生一条同关键词的“本地检索”。
- `upsert_agent_search` 先按 `kind='agent' + session_id` 更新本 session；没有本 session 行时，才可按相同十分钟窗口与匹配键采纳最近的 `instant_click`，将其改为 Agent 并绑定 session，同时保留 id、clicked item、pinned 与 created_at。不同 Agent session 互不采纳或改绑；窗口外、不同 query/mode/filters 新建记录。
- 该规则只影响新写入，schema 仍为 v7；既有重复行不做启发式迁移。删除/清空采纳后的历史仍按 session 级联清理独占 Agent 会话，不触碰条目库或持久记忆。

### schema v6（`PRAGMA user_version = 6`）

v6 在 v5 上新增 `secrets(id, item_id UNIQUE REFERENCES items(id) ON DELETE CASCADE, key_id, nonce, ciphertext, created_at, updated_at)`（`nonce` 12 字节、`ciphertext ≥ 16` 字节，`idx_secrets_item`）。它只存**密文**：`item_id` 是「描述条目 → 密钥」的唯一索引，也是 AES-256-GCM 的 AAD；描述本身是普通条目（documents / chunks / FTS / 向量 / 流水线照常）。v1–v5 打开时在同一个 `BEGIN IMMEDIATE` 中补齐并推进 v6；旧业务行不改写，并发 opener 幂等，失败回滚。

### schema v5（`PRAGMA user_version = 5`）

v5 在 v4 上新增 `item_vectors(item_id, text_hash, provider_id, model, dimensions, vector, updated_at)`：每个条目一行，由其分块向量均值得到，主键 `item_id`（随 `items` 级联删除），按当前 embedding 身份覆盖；`idx_item_vectors_identity(provider_id, model, dimensions)` 支撑按身份过滤。读路径（`item_vectors::nearest_items`）join `items` 并排除软删除与 secret 条目，无法解码或宽度不符的行跳过。v1–v4 打开时在同一个 `BEGIN IMMEDIATE` 中补 locks、流水线六表、实体向量表与条目向量表并推进 v5；旧业务行不改写，并发 opener 幂等，失败回滚。

v4 在 v3 上新增 `entity_embeddings(kind, entity_key, text_hash, provider_id, model, dimensions, vector, updated_at)`，`kind` 限定 `category`/`tag`/`narrative`，主键 `(kind, entity_key)`；向量按当前 embedding 身份覆盖，读路径按身份过滤，旧身份行忽略而不是混排。v3 的流水线六表（`pipeline_runs`、`pipeline_stage_runs`、`pipeline_logs`、`item_relations`、`narratives`、`narrative_items`）保持不变。

schema v2 的历史差异（仍有意义）：

| 维度 | Python | 这里 | 理由 |
| --- | --- | --- | --- |
| 迁移 | `schema_migrations` 表 + v1→v6 链 | 当前 `user_version = 6`；v1–v5→v6 补 locks、流水线六表、`entity_embeddings`、`item_vectors` 与 `secrets`，版本更高直接 `schema_error` | 方案 §2.1/D3：没有兼容包袱；显式 immediate 分支 |
| 时间 | ISO-8601 `TEXT` | `INTEGER` UTC 微秒 | 可排序、更紧凑、无解析步骤（§7.2） |
| FTS | 试 `trigram`，退回 `unicode61` | 恒为 `trigram` | bundled SQLite 必有 FTS5；S6 证明 trigram 严格更优 |
| `job_metadata` | 独立表 | 并入 `app_metadata` | §7.1 |
| jobs 输入/结果列 | 无 | 无（按现有列原样转录） | 现状没有 payload 列，M2 需要时再走 `user_version = 2` |

`app_metadata` 里固定写入 `fts_tokenizer = trigram`；打开既有库时读回校验，缺失或不符 → `schema_error`（不允许"猜"分词器）。`schema::TABLES` 是可枚举的表清单，schema 一致性测试与 `verify_schema` 都用它。

M2 新增 `locks(name, owner_id, fencing_token, acquired_at, expires_at)`，用于 worker/维护的跨进程互斥。v6 当前为 **37 张普通表 + 2 张 FTS 虚表**；所有新表均有外键/JSON/状态约束，关系端点固定 `from_item_id < to_item_id`，叙事成员使用复合主键，实体向量表与条目向量表用 `length(vector) = dimensions * 4` 约束 BLOB 宽度。

### 密码保险箱（`vault`，2026-12-04，M3 T3.1）

- `Vault::new(<data dir>)` 的 master key 是 32 个随机字节，经平台 `SecretStore`（Windows DPAPI `CurrentUser`）保护后以 `{"version":1,"key_id":"vault-aes256gcm-v1","protected":"<base64>"}` 写入 `<data>/vault.key`；写入顺序是临时文件（`create_new`）→ `sync_all` → `restrict_file` → **硬链接发布**（目标已存在则失败，绝不覆盖已有 key）→ 再 `restrict_file`；ACL `Unsupported` 或失败一律 `secret_store_error` 且不保留文件。非 Windows 平台 null store fail-closed（`secret_not_supported`），不会创建保险箱。
- `seal(item_id, plaintext)`：校验 `item_id` 36 字符、明文 `1..=16 KiB`；AES-256-GCM + 12 字节随机 nonce + AAD = `item_id`。`open(item_id, sealed)`：key_id / nonce 长度 / 密文长度校验后解密，失败一律 `secret_store_error` + `details["reason"]`（`decrypt_failed` / `key_unavailable`），**不返回半截明文**；key 字节与明文副本用后清零。
- 损坏的 key 文件不会被静默重建（否则旧密文永久不可解）；第二个进程同时首建 key 时 adopts 已发布的 key。
- `upsert_secret`（`ON CONFLICT(item_id)` 覆盖 key_id/nonce/ciphertext/updated_at，保留 id 与 created_at）、`secret_for_item`、`delete_secret_for_item`、`items_with_secret`（去重后按 64 分批）。`SealedSecret` / `StoredSecret` 的 `Debug` 只打印长度，不打印密文。
- 不变量：明文、密文、绝对路径都不进错误消息 / `details` / `Debug`；密钥明文只在 `seal` / `open` 的进程内存与返回值里。

### 仓储（`repositories`）

无状态自由函数：写收 `&Transaction`，读收 `&Connection`。

- items：`insert_item`、`get_item`、`list_items(ListQuery)`、`items_by_ids`、`update_item_classification`（只改分类派生字段）、`update_item`、`update_item_with_revision_guard`、`count_items`；新增 `list_category_counts` 只统计未删除且 trim 非空的 category，按 `count DESC, category ASC` 返回 `(name,count)`，供桌面分类栏一次 snapshot 读取。
- **Agent 分类 CAS**：`update_item_classification_with_guard` 要求 id + current_revision + 旧 category + 旧 tags 全部匹配，只更新新 category/tags；保留 format、revision 和 updated_at，返回 false 时零写入，供流水线识别过期/并发结果。
- **乐观并发**：`update_item_with_revision_guard` 在**同一事务**内 `SELECT` → 比较 `expected_revision` → 冲突返回 `revision_conflict`（details 带 `item_id`/`expected_revision`/`actual_revision`）且零写入 → 校验 id 不变、revision 严格递增 → 写回。
- sources / assets / documents / revisions / chunks 各有单条与批量接口；批量（`*_for_items`）按 500 个 id 分批（低于 SQLite 999 参数上限）、空输入零 SQL、缺失 id 跳过、不产生空分组。
- `add_document(tx, document, item_title)` 在**同一事务**里写 `documents` 与 `documents_fts`；`add_chunks` 只写 `chunks`（`chunks_fts` 归索引层写，避免两个写点）。
- 聚合：`item_detail` / `item_details` 一次读齐 item + sources + assets + documents + revisions。
- 反查：`find_active_item_by_file_path(conn, path)` 按 `sources.kind='file' AND uri_or_path` 精确匹配最新一条未删除 item；`find_active_managed_image_by_sha256(conn, sha256, source_url, security_level)` 按托管图片 `sha256`、可选规范化 `source_url` 与安全级别 `security_level` 在未删除 `image` 条目中做逻辑去重（防止 `normal`/`private` 跨级别误去重，均不触发 schema 迁移，维持 v14）。
- 迁移：`migrate_local_items_to_cloud(tx)`（旧云端默认的一次性放宽）、`migrate_private_items_to_local_only(tx)`（`private_local_only_v1`：单条 `UPDATE items SET cloud_policy='local_only' WHERE security_level='private' AND cloud_policy='cloud_allowed'`，含软删行，不改 revision/时间戳，不入队任务，二次执行返回 0）与 `migrate_secret_descriptions_to_cloud(tx)`（`secret_description_cloud_v1`：把既有活跃密码条目的描述从历史强制 `private + local_only` 提升为 `normal + cloud_allowed`，仅匹配 `EXISTS (SELECT 1 FROM secrets ...)` 且 `deleted_at IS NULL` 的行，不动普通 `private` 条目、不改 revision/时间戳，返回迁移的 `Vec<ItemId>` 供上层补排流水线）。
- 分页：`limit == 0` 返回空、`limit > 1000` 截到 `MAX_LIST_LIMIT`。

### 全文检索（`search`）

- 分词：`\w+` 等价切分（`char::is_alphanumeric()` 或 `_`），最多 32 个词、单词语义 128 字符上限，大小写不敏感去重；空查询 → `invalid_query`。
- 构造：每个词加双引号、` AND ` 连接；词内含 `"` 或 NUL → 拒绝。用户输入的 `OR`/`NEAR`/`*`/`-`/`^`/`:` 都是字面量。
- **路径分流（S6 结论）**：所有词都 ≥ 3 个字符 → FTS5 `MATCH` + `ORDER BY bm25(...)`（命中不足 `limit` 时再按 `LIKE` 补齐仅在分类/标签命中的条目并按 id 去重，保留 title/body 命中的 BM25 排序与分值）；否则 → 原表 `LIKE`。2 字中文查询在 trigram 上恒为 0 行，所以这条分流不是优化而是正确性。
- **分类与标签参与关键词召回（2026-12-08）**：`LIKE` 谓词覆盖 `content`、`title`、`COALESCE(i.category, '')` 与 `EXISTS (SELECT 1 FROM json_each(i.tags_json) ...)`，让 Agent 流水线或用户维护的分类与标签（含任意长度词项）都能自然参与关键词/混合检索，不针对任何特定条目类型做硬编码。
- **LIKE 转义按词决定**：词里没有 `%`/`_`/`\` → 裸 `LIKE ?`（保住 trigram 的 LIKE 索引优化，S6 实测 2.85 ms → 23.8 ms 差距）；有则用 `LIKE ? ESCAPE '\'` + 转义 pattern，语义与 Python 一致。
- 可见性（两条路径都加）：`items.deleted_at IS NULL`、`items.security_level <> 'secret'`、`documents.revision = items.current_revision`（旧修订的 chunk 不可见）、chunk 路径还要求 `chunks.generation = ?`；过滤器覆盖 item_type / category / 全部 tags（`json_each`）/ updated 时间窗 / security_level。
- 返回：文档级 `SearchResult`（score = `-bm25`，越大越好）；chunk 级 `ChunkSearchHit`（`bm25_rank` 保留 FTS5 原值，LIKE 路径为 `0.0`，排序按 `updated_at DESC`）。片段来自 FTS5 `snippet()`（MATCH 路径）或 `make_snippet`（LIKE 路径）。

### 索引代际（`index`）

- `Chunker` trait 由上层注入（M3 的 `inflow-parsing` 实现），`inflow-storage` 不知道分块算法，只知道版本号与切好的 `ChunkDraft`。
- 代际状态机：`active_generation` 只认 `ready` 的最大代际；`ensure_current` 发现分块器版本变化或无 ready 代际就重建；`rebuild` 在**一个写事务**里完成：残留 `building` 标 `failed` → `MAX+1` 建 `building` → 逐文档写 `chunks` + `chunks_fts` → 标 `ready` → 用 `COUNT(*)` 重算两列计数 → 裁剪 `< generation-1` 的旧代际。
- 重建期间旧 ready 代际仍然可读（测试用一个独立连接在事务进行中检索验证）。
- `index_document` / `reindex_item`：要求目标代际 ready；按 `(document_id, generation)` 先删后插，幂等；`reindex_item` 覆盖该 item 的全部 revision 文档。
- M1.5 新增 `index_document_in_transaction`：不自行开事务，在调用方的 `&Transaction` 内完成同一代际检查、chunks + `chunks_fts` 替换和计数刷新；`index_document` 只做 `Db::write` 委托，二者共用同一实现。收入可把 item/source/document/revision 与索引进同一事务，任一步失败整体回滚。
- FTS 虚表没有外键：`chunks_fts` 行在删 chunk/裁剪代际时**显式删除**；`chunks`/`chunk_embeddings` 走 `ON DELETE CASCADE`。
- `chunks_fts.body = heading + "\n" + content`（无 heading 时只用 content），与现状一致——只出现在小节标题里的词也能命中。

### 向量索引（`vectors`）

- `Embedder` trait 由上层注入（M4 的 `inflow-rag` 实现本地哈希 / 内置 ONNX / OpenAI 兼容 / Ollama）。实现方必须 **L2 归一化**并保证 `dimensions()` 与实际宽度一致。
- `Embedder::is_remote()`（默认 false）标记会把文本发出本机的 provider：远端重建只选 `cloud_policy = 'cloud_allowed'` 的 chunk，逐条目 `index_document_with_guard` 同样过滤；`progress_for(db, cloud_allowed_only)` 与 `pending_items_for(db, limit, cloud_allowed_only)` 让覆盖计数/回填与索引口径一致，`local_only` 条目不会永远显示为 pending。
- 查询语义在 `Embedder::embed_query`（默认委托 `embed`），`search_text` 只走这条路径；BGE 等需要 query instruction 的 provider 覆写它，避免查询被套上 document 前缀。loopback 端点由 `inflow-rag` 的 `is_remote` 判定，storage 不解析 URL。
- `rebuild_with_progress(db, embedder, &mut |completed, total| ...)` 在快照后与每批嵌入后回调；`rebuild` 保持原签名（no-op 回调）。进度按 chunk 计，远端 provider 的 total 已排除 local_only。
- BLOB 布局：小端 f32 密排，与 Python `struct.pack("<Nf")` 字节级一致（有断言）。相似度是**点积**（向量已归一化），`similarity <= 0` 与非有限值丢弃；维度不符、BLOB 解不开、域字段解析失败的行**逐行跳过**，单条脏数据不影响整体检索。
- 代际：`MAX(generation)+1`；先在一个事务里标残留 `building` → `failed` 并插 `building`，嵌入在事务外进行，再用第二个事务复核 chunk 代际未变、写向量、置 `ready`、写指针、清错误、裁剪旧代际。中途 chunk 代际变了 → `vector_index_generation_changed` 并把该代际标 `failed`。
- 错误记录在 `app_metadata`：`active_embedding_generation`、`embedding_last_error`（`"{code}: {message}"`，截 500 字符）。
- 嵌入文本 = `items.title + "\n" + items.category + "\n" + items.tags.join(" ") + "\n" + chunks.heading + "\n" + chunks.content`（空段跳过，对所有可见条目通用，不做类型硬编码；远端路径仍只选 `cloud_policy = 'cloud_allowed'` 的条目）。
- `ensure_current` 吞掉嵌入错误并降级返回状态（供状态页展示），`rebuild` 传播错误；`search_text` 在不可用时返回空 Vec，由上层决定是否置 `degraded`（§9.6）。
- 增量：`pending_items` 找"有当前代际 chunk 但缺向量"的 item，`index_pending` 批量补建。
- **条目级向量（2026-12-04，M4）**：三条写入路径都在写分块向量的同一事务里写 `item_vectors`，且**从不为此调用 embedder**——`finish_generation` 在重建收尾整代重算（`item_vectors::backfill_generation`：先清掉该身份旧行，再用**一条** `SELECT … FROM chunk_embeddings WHERE generation = ? ORDER BY item_id, chunk_id` 有序扫描，边读边按条目结算 `mean_normalized` 与 `item_text_hash`，内存只持有当前条目的分块），`index_document_with_guard` 只重写它碰的那个条目（guard `Skip` / 代际已变 / 无分块三条提前返回路径不写），`ensure_current` 对「有分块向量但没有条目向量」的既有库做一次性回填（失败被吞，语义通道保持不可用直到下次重建）。均值不可得（宽度不一致 / 非有限 / 互相抵消）时不写行，增量路径则删除该条目的旧行。回填条件是「该身份下条目向量数为 0」，已有任意行就不再整代补齐；指针回滚不会恢复上一代的条目向量（主键是 `item_id`）。单次扫描仍带一次临时排序（没有 `(generation, item_id, chunk_id)` 复合索引），100k 时是一次全代排序。
- **实体 live 计数（2026-12-04，M4 T4.3d）**：`entity_vectors::live_entity_count` 的分类 / 标签分支改为「先对可见条目做一次 `GROUP BY` 得到 live 标签集合，再与 `entity_embeddings` join 计数」，取代原来「每条实体行一次相关 `EXISTS`」（O(实体行数 × 条目数)）。可见性与匹配口径不变（软删除与 secret 不计；标签两侧都用 SQLite `lower()`，仅 ASCII）；叙事分支保留 EXISTS（`narratives` 表小）。`usage_counts`（批量）与 `usage_count`（单 key）不变。

### 对象库（`objects`）

SHA-256 内容寻址：key 形如 `ab/cd/<sha256>`（严格 70 字节小写 hex）。写入顺序为「`<root>/tmp/put-<uuid>.tmp` → 写完 → `sync_all` → 原子 `rename`」，失败只留临时文件不留半截对象；同内容第二次写入命中已有文件，返回 `deduplicated = true`；`put_file` 1 MiB 分块流式读取；`cleanup_temporary_files` 只扫 `<root>/tmp/*.tmp`。M3 新增 `read_bytes(key, max_bytes)` 有界只读辅助，供 parse handler 按 asset 大小+1 读取并校验 SHA-256/长度；错误不含物理路径。

### 数据目录（`paths`）与 ACL

- 优先级：显式参数 → `INFOWORLD_DATA_DIR` → `<默认根>/bootstrap.json` → 默认根（`INFOWORLD_HOME` 或 `~/.inflow`）。`DataDirSource` 为 `Explicit`/`Environment`/`Settings`/`Default`，只有后两者允许界面改写（`can_update`）。
- `bootstrap.json`（`{"version":1,"data_dir":"<绝对路径>"}`）**故意宽容**：文件缺失、JSON 损坏、版本不符、字段类型不对、含 NUL、超 4096 字符一律读成 `Ok(None)` 回落默认目录——一个坏掉的 locator 不该让本地库打不开（与现状一致）。相对路径按 locator 所在目录解析，`~` 展开，未知字段忽略。
- `update_bootstrap_data_dir`：先建目录并用探针文件验证可写，再「临时文件 → `sync_all` → 原子 rename」写 locator；只写 locator，不碰目标目录里的数据库。
- `prepare_data_dir`：建 `objects/`、`models/`、`tmp/`（数据库文件本身由 `Db` 创建）→ `DirAcl::harden_dir` → **只有 `Hardened` 才算成功**，`Unsupported` 返回 `runtime_acl_error`（§9.17：无法强化就拒绝启动写入）。

### 平台能力与密钥（`platform`、`secrets`）

- `SecretStore`：Windows 用 DPAPI CurrentUser（`CryptProtectData`/`CryptUnprotectData`，`CRYPTPROTECT_UI_FORBIDDEN`，输出 blob 用 `LocalFree` 释放）；空实现返回 `secret_not_supported`，**绝不**降级成明文或伪加密。
- `DirAcl`：SDDL 与现状一字不差——目录 `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;<用户 SID>)`，文件 `D:P(A;;FA;;;SY)(A;;FA;;;<用户 SID>)`；SID 来自 `OpenProcessToken` + `GetTokenInformation(TokenUser)` + `ConvertSidToStringSidW`（不拼用户名）；写后**读回校验**：必须 protected、allowed 恰为 `{SY, 用户}`、目录还要求可继承 ACE 恰为 `{SY, 用户}`，出现 deny → `runtime_acl_error`。
- `secrets.json` v1：`{"version":1,"entries":{"llm_api_key:<provider>":{"kind":"dpapi_current_user","data":"<base64>"}}}`。`kind` 不是 `dpapi_current_user` 时读取即 `secret_not_supported`（不返回明文）。写入「临时文件 → `sync_all` → `restrict_file` → rename → `restrict_file`」，ACL 任一步失败即 `secret_store_error`。`migrate_legacy_api_key` 把旧 `llm_api_key` 复制到新 provider 但**保留**旧槽。

## 不变量与安全约束

1. **一个写事务一个单元**：所有写入走 `Db::write`，失败整体回滚；条目与解析文档、文档与 FTS 行都在同一事务（§9.2）。
2. **条目修订号单调**：`update_item_with_revision_guard` 在事务内做比较与写入，冲突不写库（§9.9、§9.15）。
3. **对象先落盘后提交**：失败最多留下孤儿对象，不会出现"库里有键、盘上没内容"（§9.3）。
4. **索引只读活动代际**：检索必须带 `generation = <ready 代际>`；代际裁剪保留当前与上一代（§9.4）。
5. **检索可见性**：软删除、`security_level = 'secret'`、旧 revision 的 chunk 一律不可检索；`SearchFilters` 无法把 secret 选进来。
6. **密钥只写不读**：公开面只暴露 `api_key_configured`；`secrets.json`、ACL、DPAPI 错误信息都不含密钥与绝对路径（§9.10）。
7. **ACL fail-closed**：目录无法强化到「当前用户 + SYSTEM」时拒绝启动写入；非 Windows 平台不提供明文兜底（§9.17）。
8. **SQL 全参数绑定**：只有 `IN (...)` 的占位符是拼出来的，值全部绑定；`LIKE` 的 `%`/`_` 按词决定转义形态。
9. **稳定错误码**：SQLite 失败统一 `storage_error`，schema 不符 `schema_error`，对象缺失 `object_store_error`，密钥不可用 `secret_not_supported` / `secret_store_error`，ACL `runtime_acl_error`。
10. **文件夹列表检索只查已存摘录**：搜索不触发采样/磁盘 I/O；`COALESCE(excerpt, '')` 保证 NULL 安全，`escape_like + ESCAPE '\'` 对名称、路径和摘录三列统一生效。

## 已知限制

- **没有删除 API**：仓储层只提供读/写/更新，没有 `delete_item` / `delete_document`；将来加入时必须在同一事务里显式清 `documents_fts` / `chunks_fts`（FTS 虚表不参与外键级联）。
- **`Db` 没有 `close()`**：靠 `Drop` 关闭；Python 的「关闭后再用报 `database_closed`」在 Rust 里没有对应场景。
- **每次读都新开连接**：没有连接池；单次读多一次 `sqlite3_open`（数百微秒级），高频读路径（M1.5 的列表/搜索）值得在 M2 前评估一个只读连接池。
- **2 字中文查询走 LIKE 是 O(n)**：S6 在 2 万行上实测 22 ms；5 万 chunk 以上需要 CJK 二元组预分词列（未验证方案）。
- **重建持写锁**：`index::rebuild` 整段在一个写事务里，期间其他写者阻塞（WAL 读者不受影响），未做压力测试。
- **向量检索是暴力扫描**：没有 ANN；`vector_index_too_large`（20 万 chunk 上限）没有测试覆盖。
- **`GenerationStatus` 没有 `Empty` 变体**："没有嵌入代际"用 `generation == 0 && status == Failed` + `last_error` 表达，`index`/`search` 的 match 因此不必多一个分支。
- **`prepare_data_dir` 已接入 `inflow-core` 启动**：顺序固定为 `resolve_data_dir → prepare_data_dir → Db::open → index::ensure_current`。ACL 无法强化的分支本机未复现；数据目录准备失败不建库已有测试。
- **非 Windows 分支只在编译期检查**：本机只有 MSVC 工具链，`platform/null.rs` 的测试标记为「本机未执行」；`~user` 形式不展开。
- **ACL 只在 NTFS 临时目录验证过**：FAT32/exFAT/网络盘、对象 ACE、回调 ACE 未验证（与现状同样只处理普通 allow/deny ACE）。
- **`Db` 不校验表结构细节**：`verify_schema` 只比对表是否存在，不做列级比对；换来的是启动开销低。
- **不打开 Python 时代的旧库**：旧 Python 实现 `user_version` 为 5/6，高于 Rust 的 `SCHEMA_VERSION=3`，`Db::open` 直接报 `schema_error`（"database schema version 5 is newer than supported version 3"）并在 Tauri setup 阶段 panic。这是方案「开发态不兼容旧实现」的有意决策，没有迁移路径；遇到过旧数据的机器需先把旧数据目录（默认 `%USERPROFILE%\.infoworld`）改名备份再启动（2026-11-29 本机实测：重命名为 `.infoworld.python-backup-20261129` 后全新建库启动正常）。错误目前是 panic 而非友好提示，用户体验上属于已知粗糙点。

## 测试

| 文件 | 数量 | 覆盖点 |
| --- | --- | --- |
| `inflow-domain/tests/models.rs` | 24 | 标题归一化、时间戳顺序、修订号下限、tags 去重与上限、format/category 空白、source uri、asset 存储模式与 object_key 约束、document sha256、chunk span、detail 聚合、search score 有限性 |
| `inflow-domain/tests/retrieval.rs` | 9 | 空过滤器、secret 不可选、时间窗校验、tags 上限与去重、category 上限、两种命中的字段访问 |
| `inflow-storage/tests/schema.rs` | 23 | 全表与全部迁移（含 v12/v13→v14 幂等补列、`item_vectors` 混合修订与部分嵌入严格重派生/失效、活跃代际指针遵循及仅未就绪代际清理）及并发 opener |
| `src/watch.rs` 单测 | 2 | `watch_targets` 读写/批量水合/`dirty_while_running` 往返、重同步保留显式用户 `watch_mode` 与状态迁移 |
| `src/snapshots.rs` 单测 | 3 | `upsert_item_snapshots` 写入/修订覆盖、单条与最新修订读、500 分批批量主快照/全快照水合、非法字段与校验拒绝 |
| `src/folders.rs` 单测 | 2 | 快照/条目懒展开、目录优先、预览图、修订继承 `linked_item_id`；`list_entries` 的 excerpt 检索（excerpt-only 命中与 total、NULL 摘录、`%`/`_` 字面量、parent 仍 AND） |
| `src/vault.rs` 单测 + `inflow-storage/tests/vault.rs` | 3 + 10 | 往返与 nonce 唯一、AAD 绑定、篡改 / nonce 长度 / key_id 拒绝、key 文件创建 / 复用 / 缺失 / 损坏、校验错误码、CRUD 与覆盖语义、`items_with_secret` 分批、硬删除级联、真实 DPAPI 往返（Windows）、null store 拒绝（非 Windows）；单测：`Debug` 不打印密文、第二次建 key adopts 已有 key、错误不回显输入 |
| `src/entity_vectors.rs` 单测 | 5 | 实体向量写入/近邻排序、身份变化隐藏旧行、空条目跳过与失败不写入、超长 key/text 拒绝、重复索引为 no-op、live 计数忽略已停用标签/已删除叙事 |
| `src/item_vectors.rs` 单测 + `inflow-storage/tests/item_vectors.rs` | 内联 + 19 | `mean_normalized`、入参校验、往返与身份过滤、`nearest_items` / `nearest_items_in` 过滤 stale revision / 软删 / secret / 损坏行、`item_text_hash` / `expected_item_text_hash`、`usage_counts` 与 `live_entity_count`；`lib` 含 `index_entities_with_guard` 全部跳过/选择提交单测 |
| `inflow-storage/tests/repositories.rs` | 22 | 往返与字段、分类 CAS、format/revision/时间保留、过滤、批量、乐观并发、回滚、级联与崩溃恢复；分类计数排序、空/空白类别、软删除与删空分组；`migrate_private_items_to_local_only`；`migrate_secret_descriptions_to_cloud`（仅提升活跃密码条目描述、不触碰软删或普通 `private` 条目、幂等） |
| `inflow-storage/tests/search.rs` | 17 | 分词与拒绝、MATCH 构造与字面量、CJK 判定、两条 LIKE 形态、snippet 边界、文档级/ chunk 级命中、secret/deleted/旧 revision 过滤、bm25 符号；分类与标签在 LIKE 及 FTS 补全路径下的通用召回与可见性保护 |
| `inflow-storage/tests/search_history.rs` | 7 | 同 kind 十分钟合并、置顶/过滤、删除清空与 session 级联；同轮 agent→instant / instant→agent 均只一行，kind/session/点击/置顶/创建时间保留，不同 Agent session 隔离，窗口外及不同 query/mode/filters 新建 |
| `inflow-storage/tests/index.rs` | 17 | `ChunkDraft` 校验、首次构建、版本变化重建、重建期间旧代际可读、building/failed 不计入活动代际、残留 building 退休、裁剪只留两代、单文档索引立即可搜、代际必须 ready、重复索引无重复行、heading 单独可搜、**调用方事务内提交/回滚、故障 chunker 回滚、委托一致性** |
| `inflow-storage/tests/vectors.rs` | 48 | BLOB 与 Python 字节兼容、幂等写入、维度拒绝、排序/limit/负相似度丢弃、跨代际隔离、脏行跳过、filters、代际生命周期、provider/模型/维度变化重建、增量 pending、guarded 写入与取消安全、expected/pending 可见性计数、失败记录与降级恢复、嵌入文本包含标题/分类/标签/小节标题/正文、远端重建排除 local_only 与 scoped 计数、检索只走 query 侧、重建 chunk 进度；**条目向量**：重建后等于分块均值、增量成功 / Skip / 代际已变 / 无分块、身份切换后旧身份无行、`ensure_current` 回填不调用 embedder 且二次不回填、均值抵消无行 |
| `inflow-storage/tests/objects.rs` | 12 | key 形状、去重、恶意 key 拒绝、缺失对象报错、原子写无残留、临时文件清理、大文件分块 |
| `inflow-storage/tests/paths.rs` | 11 | 四级优先级、`can_update`、损坏 bootstrap 回落、相对路径/`~`/未知字段、更新后重读一致、写入不覆盖目标库、非法形状不落盘 |
| `inflow-storage/tests/platform.rs` | 12 | SDDL 内容只含 SY+用户、新建文件继承、`current_sddl`、DPAPI 往返、空实现 fail-closed |
| `inflow-storage/tests/secrets.rs` | 9 | 写入→读回、磁盘无明文、provider 隔离、clear、legacy 迁移、非法 id/超长 key 拒绝、密文损坏报错 |
| `inflow-storage/tests/concurrent.rs` | 1 | **3 个进程各写 5 行**，全部落库、integrity 与 fk 干净 |

Python 侧断言来源（`test_storage_database/objects/search/settings/vectors`、`test_index_generations`、`test_secret_store`、`test_runtime_acl` 共 62 个用例）已逐类映射到上表；未 1:1 翻译（方案 §10：不追求逐行对应，追求断言覆盖）。

门禁：2026-12-02 `scripts\check.cmd` 全绿（rustfmt / clippy `-D warnings` / 106 条 `test result: ok` 朴素求和 workspace **1674 passed / 0 failed / 0 ignored**，含多进程子进程重复输出的 3 条既有口径）；`inflow-storage/tests/repositories.rs` **20 passed**。

## 变更记录

- 2026-12-16（多语言支持 Phase 1）：在 `crates/inflow-storage/Cargo.toml` 为既有 `windows` 依赖启用 `Win32_Globalization` feature（零新增 crate），在 `platform/{mod,win,macos,unix,null}.rs` 新增 `preferred_ui_languages()`（Windows `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME)` 回退 `GetUserDefaultLocaleName`、macOS `CFLocaleCopyPreferredLanguages` + `CfOwned`、Unix `LC_ALL`/`LC_MESSAGES`/`LANG`、其余空列表）及 UTF-16 双 NUL / 环境变量单测（schema 维持 v14 不变）；涉及 `crates/inflow-storage/{Cargo.toml,src/platform/{mod,win,macos,unix,null}.rs}`；验证：`cargo test -p inflow-storage --locked` **242 passed / 0 failed**（macOS `CFLocaleCopyPreferredLanguages` 编译/运行未在 Windows 验证）。

- 2026-12-16（`quick_capture_review.md` 审查修复）：`find_active_managed_image_by_sha256` 新增 `security_level: SecurityLevel` 查询条件防止 `normal`/`private` 跨安全级别去重，并在 `tests/repositories.rs` 补充 `SecurityLevel::Private` 不互相去重回归断言（维持 schema v14 不变）。涉及 `crates/inflow-storage/{src,tests}/repositories.rs`；验证：`cmd /c scripts\check.cmd` → `inflow-storage` **17 suites / 238 passed / 0 failed**。

- 2026-12-16：在 `repositories.rs` 新增 `find_active_managed_image_by_sha256` 支撑内存/扩展图片的逻辑去重查询（维持 schema v14 不变），在 `tests/repositories.rs` 补充回归用例；涉及 `crates/inflow-storage/{src,tests}/repositories.rs`；验证：`cmd /c scripts\check.cmd` → `inflow-storage` **17 suites / 238 passed / 0 failed**。

- 2026-12-15（macOS Phase 1：POSIX ACL 与 Keychain 信封密钥库）：新增 `src/platform/unix.rs`（`UnixDirAcl`：`0o700` 目录 / `0o600` 文件、`symlink_metadata` 禁软链与类型/属主 `geteuid` 回读校验、八进制 `current_sddl`）与 `src/platform/macos.rs`（`MacosKeychainSecretStore`：`SecretStoreKind::MacosKeychainAead` `"macos_keychain_aead"`、登录钥匙串单一 256-bit KEK `com.inflow.desktop.secret-store`/`kek-v1` + `OnceLock` 进程缓存 + `ring` `AES_256_GCM` `0x01 || nonce(12B) || ciphertext || tag`，以及支持 `INFOWORLD_KEYCHAIN_PATH` 定向隔离文件钥匙串，避免 `login.keychain-db` 下不同 ad-hoc 测试二进制触发 `-25308`）；更新 `src/platform/mod.rs` 按目标平台装配 `default_secret_store()` / `default_dir_acl()`；更新 `src/secrets.rs` 与 `src/vault.rs`（`SecretStoreKind` 放宽至非 `Unavailable` 并在 `#[cfg(unix)]` 下对临时文件原子设置 `OpenOptionsExt::mode(0o600)`）；同步 `crates/inflow-storage/Cargo.toml` 与 `tests/{platform,paths,secrets,vault}.rs`。涉及 `crates/inflow-storage/{Cargo.toml,src/{platform/{mod,unix,macos}.rs,secrets.rs,vault.rs},tests/{platform,paths,secrets,vault}.rs}}`；验证：Windows `cmd /c scripts\check.cmd` 通过（workspace **131 suites / 2189 passed / 0 failed / 5 ignored**），macOS（Apple Silicon M4 / macOS 15.7.4）`./scripts/check.sh` 经 `INFOWORLD_KEYCHAIN_PATH` 隔离钥匙串通过（workspace **131 suites / 2144 passed / 0 failed / 5 ignored**，含 `inflow-storage` 全部单元测试与集成测试；`desktop/src-tauri cargo test` **4 suites / 61 passed / 0 failed**）。

- 2026-12-14（schema v14 与 `item_vectors` 迁移严格重派生）：`SCHEMA_VERSION` 升至 **14**；`db.rs` 移除 `v12→v13` 迁移中仅凭 `MAX(d.revision)` 回填 `item_vectors.source_revision` 且未校验可见修订、`text_hash` 与嵌入完整性的 SQL，改为在 `version < 14` 时调用 `item_vectors::rebuild_verified_for_migration` 先清空既有 `item_vectors` 行（避免 `DEFAULT 1` 与历史混合修订或未就绪代际漏过校验），再按活跃 `ready` 分块与嵌入代际（遵循 `active_embedding_generation` 指针）仅针对当前修订全部可见分块均存在且 `content_hash` 一致、向量宽度匹配的条目重派生 `item_vectors`，其余失效待补建。涉及 `crates/inflow-storage/src/{schema,db,item_vectors}.rs`、`crates/inflow-storage/tests/schema.rs`；验证：`cargo test -p inflow-storage` **234 passed / 0 failed**（不含 `concurrent.rs`/`crash_recovery` 子进程重复输出；含 schema 23、item_vectors 19、vectors 48）。

- 2026-12-13（schema v13 与向量事务守卫）：`SCHEMA_VERSION` 升至 **13**，在 `item_vectors` 新增 `source_revision`（v12→v13 从当前可见分块修订回填）、在 `pipeline_stage_runs` 新增 `input_fingerprint`（CHECK 64 hex）；`entity_vectors` 新增 `index_entities_with_guard`（`EntityWriteCandidate`/`EntityGuardDecision`/`EntityIndexOutcome`）并公开 `text_hash`；`item_vectors` 拆分 `nearest_items_in` 并校验 `v.source_revision = i.current_revision`，新增 `expected_item_text_hash`；`vectors.rs` 写入同步传入 `d.revision`。涉及 `crates/inflow-storage/src/{schema,db,entity_vectors,item_vectors,vectors}.rs`、`crates/inflow-storage/tests/{schema,item_vectors,vectors}.rs`；验证：`cargo test -p inflow-storage` **232 passed / 0 failed**（不含 `concurrent.rs` 子进程重复行；含 lib 25、schema 21、item_vectors 19、vectors 48）。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-storage` 改为 `inflow-storage`（目录 `crates/iw-storage` → `crates/inflow-storage`、包名与全部 `inflow_storage::` 引用）；数据目录 `%USERPROFILE%\.infoworld`、数据库文件名 `infoworld.db`（含 `-wal`/`-shm`）、`INFOWORLD_HOME`/`INFOWORLD_DATA_DIR` 与错误码 `infoworld_error` 保留以兼容既有数据。涉及 `crates/inflow-storage/`、`crates/inflow-domain/src/{models,retrieval}.rs`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-09（文件夹子文件摘录可检索）：`folders::list_entries` 的 search 由名称/相对路径扩展为名称、相对路径与已存 excerpt 三列 OR；三列共用 `escape_like` pattern 参数，`COALESCE` 保证 NULL 安全，parent/格式/类型/排序/分页与扫描采样口径不变，无新增磁盘 I/O、schema 或依赖。涉及 `crates/inflow-storage/src/folders.rs`；验证：主代理复跑 `cargo test -p inflow-storage folders::tests --locked` → lib **2 passed / 0 failed**，`cargo test -p inflow-storage --locked` **226 passed / 0 failed / 0 ignored**，子代理 rustfmt 与 `cargo clippy -p inflow-storage --all-targets --locked -- -D warnings` 通过。
- 2026-12-08（外部监控目标，schema v10）：`SCHEMA_VERSION` 升至 **10**（42 张普通表 + 2 张 FTS5 虚表），新增 `WATCH_TARGETS_DDL`（`watch_targets` 表 + `idx_watch_targets_status`/`idx_watch_targets_path`、外键级联删除）及 `db.rs` v9 → v10 单事务幂等迁移（`backfill_watch_targets` 零磁盘 I/O 轻量化回填既有文件/文件夹条目，并公开 `db::Connection` re-export）；新增 `src/watch.rs` 提供完整监控目标 CRUD、显式 `watch_mode` 保留、热点冷却/`dirty_while_running` 原子更新与 500 分批 `watch_targets_for_items` 零 N+1 水合；`tests/schema.rs` 同步至 v10 并新增 `v9_to_v10_migration_creates_and_backfills_watch_targets_and_cascades_on_delete`。涉及 `crates/inflow-storage/src/{schema,db,watch,lib}.rs`、`crates/inflow-storage/tests/schema.rs`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-storage --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-storage` **225 passed / 0 failed**（不含 `concurrent.rs`/`crash_recovery` 子进程重复打印；lib 24 含 watch 2、schema 18）。

- 2026-12-08（3D 模型视觉快照，schema v9）：`SCHEMA_VERSION` 升至 **9**（41 张普通表 + 2 张 FTS5 虚表），新增 `ITEM_SNAPSHOTS_DDL`（`item_snapshots` 表，`UNIQUE (item_id, revision, role)`、`idx_item_snapshots_item`、外键级联删除）及 `db.rs` v8 → v9 幂等迁移；新增 `src/snapshots.rs` 提供 `SnapshotRole` / `SnapshotKind` / `ItemSnapshot` 与事务内 `upsert_item_snapshots`、单条读 `snapshot_by_id`、最新修订读及按 500 分批的批量水合查询；`tests/schema.rs` 同步至 v9 并新增 `v8_to_v9_migration_creates_item_snapshots_table_and_cascades_on_item_delete`。涉及 `crates/inflow-storage/src/{schema,db,snapshots,lib}.rs`、`crates/inflow-storage/tests/schema.rs`；验证：改动文件 `rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-storage --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-storage` **223 passed / 0 failed**（不含 `concurrent.rs` 子进程重复打印 3 条；lib 22 含 snapshots 3、schema 17）。

- 2026-12-08：去除密码检索硬编码，改为通用分类/标签可检索与嵌入能力，并新增旧密码描述云策略迁移原语。`search.rs` 通用地将 `items.category` 与 `json_each(items.tags_json)` 纳入 LIKE 路径及 FTS 命中不足 `limit` 时的补全路径（保留原有 title/body 的 BM25 分值与排序，不修改落盘正文或 FTS 虚表）；`vectors.rs` 通用地将 `items.category` 与 `items.tags_json` 纳入 `embedding_text`（本地与远端一致，远端仍严格排除 `local_only`）；`repositories.rs` 新增 `migrate_secret_descriptions_to_cloud(tx)` 仅将既有活跃密码条目的描述从历史强制 `private + local_only` 提升为 `normal + cloud_allowed`，不触碰普通 `private` 条目与密文。涉及 `crates/inflow-storage/{src/{search,vectors,repositories}.rs,tests/{search,vectors,repositories}.rs}`；验证：`rustfmt --check` 涉及文件通过、`cargo clippy -p inflow-storage --all-targets --locked -- -D warnings` 通过、`cargo test -p inflow-storage --locked` **219 passed / 0 failed**（不含 `concurrent.rs` 子进程重复打印 3 条；`repositories` 22、`search` 17、`vectors` 48）。

- 2026-12-06：同一轮搜索历史改为十分钟内按 trim query、规范化 search mode 与完整 filters 跨 `agent` / `instant_click` 合并；本地点击保留 Agent kind/session，Agent 新 session 可采纳最近 instant 并保留点击、置顶与创建时间，不互并不同 Agent session；schema v7 与既有重复行不变。涉及 `crates/inflow-storage/src/search_history.rs`、`crates/inflow-storage/tests/search_history.rs`、`docs/search-first-redesign.md`；验证：`cargo test -p inflow-storage --test search_history --offline` → **7 passed / 0 failed**，`cargo test -p inflow-storage --offline` → **217 passed / 0 failed**，`cargo clippy -p inflow-storage --all-targets --offline -- -D warnings` → 通过；全仓测试另有一项既有 `HybridSearchHit` 字段断言失败，与本次改动无关。

- 2026-12-05（Search-First 改版）：schema 升 v7（`SCHEMA_VERSION = 7`，38 张普通表 + 2 张 FTS 虚表），新增 `search_history` 表（`idx_search_history_order`、`idx_search_history_session`）与 `agent_messages.presentation_json TEXT` 可选列；`db.rs` 新增 v6 → v7 幂等迁移，补建表与列并把既有 `agent_sessions` 回填为 `search_history(kind='agent')`。新增 `src/search_history.rs` 实现 10 分钟去重合并、置顶优先分页与关键词过滤、单条删除及清空（仅级联删除不再被其他历史引用的 `agent_sessions`，绝不触碰条目库与记忆表）。涉及 `crates/inflow-storage/src/{schema,db,search_history,lib}.rs`、`crates/inflow-storage/tests/{schema,search_history}.rs`；验证（Linux 离线）：`cargo test -p inflow-storage --offline` **197 passed / 0 failed**（`schema` 15、`search_history` 2）。

- 2026-12-04（M3 T3.4）：新增 `repositories::migrate_private_items_to_local_only(tx) -> Result<u64>`——单条 `UPDATE items SET cloud_policy='local_only' WHERE security_level='private' AND cloud_policy='cloud_allowed'`，覆盖软删行、不改 `current_revision`/`created_at`/`updated_at`、不入队任务，返回改写行数（第二次执行返回 0）；供 core 的 `private_local_only_v1` 一次性迁移在同一事务内调用。`tests/repositories.rs` 新增 1 项：private 活跃 + 软删行收窄、private 已 local 与 normal 行不变、revision/时间戳保留、幂等。涉及 `crates/inflow-storage/src/repositories.rs`、`tests/repositories.rs`；验证：`cargo test -p inflow-storage` **209 passed / 0 failed / 0 ignored**（repositories 20 → **21 passed**）、clippy `-D warnings` 与 fmt 干净。

- 2026-12-04（M3 T3.1）：schema 升 v6，新增 `secrets` 表与 `vault` 模块（DPAPI 保护的 master key、AES-256-GCM 封存 / 解封、AAD = `item_id`、`upsert_secret` / `secret_for_item` / `delete_secret_for_item` / `items_with_secret`）；`ring` 成为 `inflow-storage` 的直接依赖（已在依赖树内）。主代理审查修正：key 文件发布由 `rename` 改为**硬链接**（不覆盖已有 key，跨进程首建竞争时 adopts 已发布的 key，否则先封存的密钥会永久不可解）、`SealedSecret` / `StoredSecret` 的 `Debug` 改为只打印长度（原先 `derive(Debug)` 会把密文字节打进日志，与模块文档矛盾）、解封后的 key / 明文副本清零。涉及 `Cargo.toml`、`crates/inflow-storage/{Cargo.toml,src/{schema,db,lib,vault}.rs,tests/{schema,vault}.rs}`；验证：`cargo test -p inflow-storage` **209 passed / 0 failed**（lib 19 含 3 个 vault 单测、vault 集成 10、schema 14）、clippy `-D warnings` 与 fmt 通过。

- 2026-12-04（M4 T4.3d）：修掉 1k 基准暴露的两处 O(n²)——`backfill_generation` 由「逐条目查询」改为单次有序扫描 + 流式按条目聚合（删除 `distinct_items` / `chunk_vectors`，新增 `settle_item`；内存仍按条目有界），`live_entity_count` 的分类 / 标签分支由「每条实体行一次相关 EXISTS」改为「一次 `GROUP BY` 得到 live 标签集合后 join 计数」。语义、签名与返回值不变，未加索引、未升 schema 版本。涉及 `crates/inflow-storage/src/{item_vectors,entity_vectors}.rs`、`tests/item_vectors.rs`；验证：`cargo test -p inflow-storage` **195 passed / 0 failed**、`cargo test -p inflow-core --test rag` **17 passed**、clippy `-D warnings` 与 fmt 通过；全量门禁 `scripts\check.cmd` **1846 passed / 0 failed / 4 ignored**。

- 2026-12-04（M4 T4.3a）：`entity_vectors` 新增 `usage_counts(connection, kind, keys)`（按 `MAX_USAGE_COUNT_KEYS = 64` 分批、一次查询统计多个 key；标签用 `WITH keys … LEFT JOIN counts` 把结果映射回调用方拼写，无行即缺省），`IwCore::semantic_entity_search` 改为整页一次批量取数，消除「每命中一次 `json_each(items.tags_json)` 全表扫」。匹配与可见性规则与 `usage_count` 完全一致（标签两侧都用 SQLite `lower()`，仅 ASCII）。涉及 `crates/inflow-storage/src/entity_vectors.rs`、`tests/item_vectors.rs`、`crates/inflow-core/src/rag.rs`；验证：`cargo test -p inflow-storage` **192 passed / 0 failed**、`cargo test -p inflow-core --test rag` **16 passed**、clippy `-D warnings` 与 fmt 通过。单次检索最多 100 命中 → 标签计数从最多 100 次扫描降到最多 2 次。

- 2026-12-04（M4 T4.1b）：条目级向量接入三条写入路径——`finish_generation` 重建收尾整代重算、`index_document_with_guard` 增量写该条目、`ensure_current` 对既有库一次性回填；三者都只从已存分块向量派生，不调用 embedder。`item_vectors` 新增 `item_text_hash`（分块 id + content_hash 的 SHA-256）与 `backfill_generation`（先清该身份旧行，再逐条目求均值写入，内存按条目有界）。涉及 `crates/inflow-storage/src/{vectors,item_vectors}.rs`、`tests/{vectors,item_vectors}.rs`；验证：`cargo test -p inflow-storage` **188 passed / 0 failed**（vectors 47、item_vectors 10）、clippy `-D warnings` 与 fmt 通过，`inflow-rag` / `inflow-core --test rag` / `retrieval_eval` / `scale_bench` / `inflow-pipeline` 回归通过；全量门禁 `scripts\check.cmd` **1810 passed / 0 failed / 4 ignored**。已知限制：回填只在「该身份条目向量数为 0」时触发，不会补齐部分缺失；嵌入指针回滚不恢复上一代条目向量。

- 2026-12-04（M4 T4.1a）：schema 升 v5，新增 `item_vectors` 表与 `item_vectors` 模块（`mean_normalized` 分块向量均值、事务内 `upsert_item_vector` / `item_vector` / `delete_item_vector` / `item_vector_count` / `nearest_items` 精确余弦近邻）；`nearest_items` join `items` 排除软删除与 secret、跳过损坏或宽度不符的行、按相似度降序 + item_id 升序；v1–v4 打开时同一 immediate 事务补表并推进 v5。**本任务不改任何现有写入路径**，嵌入写入集成属 T4.1b。涉及 `crates/inflow-storage/src/{schema,db,lib,item_vectors}.rs`、`tests/{schema,item_vectors}.rs`；验证：`cargo test -p inflow-storage` **177 passed / 0 failed**、clippy `-D warnings` 与 fmt 通过，`retrieval_eval` / `scale_bench` 自检回归通过。

- 2026-12-03（审查修正）：`entity_vectors` 新增 `live_entity_count`（当前身份下仍在使用的实体数：分类/标签至少一个可见条目、叙事仍存在），`search_entities` 遇到无法解码或宽度不符的 BLOB 行改为跳过而不是整次报错；单测增至 5 项。涉及 `crates/inflow-storage/src/entity_vectors.rs`；验证：`cargo test -p inflow-storage --lib` **12 passed**、workspace **1720 passed / 1 ignored**。

- 2026-12-03：schema 升 v4，新增 `entity_embeddings` 实体向量表与 `entity_vectors` 模块（分类/标签/叙事向量、身份过滤、跳未变化文本、近邻与使用计数）；v1/v2/v3 升级补表并推进 v4。涉及 `crates/inflow-storage/src/{schema,db,lib,entity_vectors}.rs`、`tests/schema.rs`；验证：`cargo test -p inflow-storage` 通过、`scripts\check.cmd` **1710 passed / 0 failed**。

- 2026-12-03：新增 `rebuild_with_progress`（逐批 chunk 回调，`rebuild` 保持 no-op 包装）；`embed_rows_with_progress` 在每批后报告已完成/总数。`tests/vectors.rs` 新增单调进度用例。涉及 `crates/inflow-storage/src/vectors.rs`、`tests/vectors.rs`；验证：`cargo test -p inflow-storage --test vectors` → **40 passed / 0 failed**。

- 2026-12-02：`Embedder` 新增 `is_remote()`（默认 false）与 `embed_query`（默认委托 `embed`，检索改用该路径）；远端重建/逐条目索引只选 `cloud_policy='cloud_allowed'` 的 chunk；新增 `progress_for`/`pending_items_for` scoped 计数与回填，避免 local_only 条目永久 incomplete。`tests/vectors.rs` 新增 remote rebuild 与 query-only search 用例（本地夹具改为可配置 cloud_policy）。涉及 `crates/inflow-storage/src/vectors.rs`、`tests/vectors.rs`；验证：`cargo test -p inflow-storage --test vectors` → **39 passed / 0 failed**。

- 2026-12-02：新增 `list_category_counts` 分类聚合（排除软删除/NULL/trim 空白，count desc + category asc），供核心桌面分类计数；测试覆盖排序、空白、软删除与删空分组。涉及 `crates/inflow-storage/src/repositories.rs`、`tests/repositories.rs`；验证：`cargo test -p inflow-storage --test repositories` **20 passed**、workspace **1674 passed**。
- 2026-12-02：架构优化 Phase 2：`db.rs` 新增公开 `storage_error(context, &rusqlite::Error)`（message=context、details 含 reason/key，不含路径），`metadata_error` 复用它；`inflow-memory`/`inflow-parsing`/`inflow-pipeline`/`inflow-rag` 的 app_metadata SQL 统一到 `read_metadata`/`write_metadata`（`events` 的首值优先 `DO NOTHING` 例外保留）；`inflow-pipeline` 新增 `save_settings_in(tx, ...)`。涉及 `crates/inflow-storage/src/db.rs`、`crates/iw-{memory,parsing,pipeline,rag}/...`；验证：6 个相关 crate **1191 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-11-30：schema 升 v3，新增流水线 runs/stages/logs、动态无向关系、多对多叙事六表及 v1/v2 原子升级；新增分类 CAS 仓储与 graph/迁移回归。涉及 `crates/inflow-storage/src/{schema,db,repositories}.rs`、`tests/{schema,repositories}.rs`；验证：`scripts\check.cmd` → workspace **1605 passed / 0 failed / 0 ignored**。
- 2026-11-30：新增 `find_active_item_by_file_path` 仓储查询（按 `sources.kind='file'` + 规范化路径反查最新未删除 item，供 `capture_file` 去重）。涉及 `crates/inflow-storage/src/repositories.rs`；验证：`scripts\check.cmd` → rustfmt / clippy / cargo test 全部通过。
- 2026-11-29：记录「不打开 Python 时代旧库」的已知限制与处置方式（旧 `user_version=5/6` > Rust `SCHEMA_VERSION=2`，启动 panic `schema_error`；处置：旧数据目录改名备份后全新启动）；仅文档更新，无代码改动；验证：本机 `~/.infoworld` 重命名为 `.infoworld.python-backup-20261129` 后 `inflow-desktop.exe` 默认数据目录启动 20 秒存活、新库创建成功。
- 2026-11-29：M4 T2 审查新增 `EmbeddingIndexProgress`/`progress()`，为 hybrid 提供真实 expected/pending 覆盖计数与可见性过滤；无 schema 变化。验证：vectors **37 passed**、全仓 **770 passed**，rustfmt/clippy 通过。
- 2026-11-29：M4 T1 为 EmbedHandler 新增 `GuardDecision` 与 `index_document_with_guard`/`index_item_with_guard`，guard 在写事务内、代际复核后、delete/insert 前执行；Skip 零写、Err 回滚，原入口行为不变。验证：vectors **36 passed**、storage **153 passed**、全仓 **748 passed**。
- 2026-11-29：M3 为真实 parse handler 新增 `ObjectStore::read_bytes` 有界只读辅助，managed 输入校验 key、长度与 SHA-256；无 schema 变化。涉及 `crates/inflow-storage/src/objects.rs`；验证：全仓 **711 passed**，handler 的缺失/损坏/超限对象测试通过。
- 2026-11-28：M2 schema 升 `user_version=2`，新增 `locks` 与 v1→v2 immediate 原子迁移、并发 opener 幂等及失败回滚测试；domain additive 补 `lease_expired`。涉及 `crates/inflow-storage/src/{schema,db}.rs`、`crates/inflow-storage/tests/schema.rs`、`crates/inflow-domain/src/error.rs`、`ERROR_CODES.md`；验证：`scripts\check.cmd -Package inflow-storage` → **147 passed / 0 failed**，全 workspace **356 passed**。
- 2026-11-28：M1.5 新增 `index_document_in_transaction`，让文本收入的 item/source/document/revision 与活动代际 chunks/FTS 在同一事务提交；`index_document` 委托同一实现，新增事务内提交、调用方失败、故障 chunker 和幂等测试。涉及 `crates/inflow-storage/src/index.rs`、`crates/inflow-storage/tests/index.rs`；验证：`scripts\check.cmd -Package inflow-storage` → **144 passed / 0 failed**，全 workspace **316 passed**。
- 2026-11-28：M1 落地 `crates/inflow-storage`（schema v1：28 表 + 2 FTS；`Db` 写事务/读快照/错误映射；items·sources·assets·documents·chunks·revisions 仓储与乐观并发；trigram MATCH 与按词转义的 LIKE 分流；索引代际与 `Chunker` trait；f32 点积向量索引与 `Embedder` trait；内容寻址对象库；数据目录解析与 ACL 门禁；DPAPI `SecretStore`、SDDL `DirAcl`、`secrets.json`），并新增 `inflow-domain` 的 `models`/`retrieval` 值对象与测试。涉及 `crates/inflow-storage/`、`crates/inflow-domain/src/{models,retrieval}.rs`、`crates/inflow-domain/tests/`、`Cargo.toml`（新增 `base64`/`sha2`/`rusqlite`/`windows`、`libsqlite3-sys` debug 关闭）。验证：`scripts\check.cmd` → rustfmt 通过 / clippy 0 警告 / `cargo test --workspace` **286 passed、0 failed**（domain 138、storage 140、testkit 8）；`.venv` `pytest -q` → 1162 passed（Python 侧未改动）。
