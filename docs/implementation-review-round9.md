# 第九轮审查记录：Rust 重写 M1（存储层）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §7（数据契约）、§8 M1、§9（不变量）
> 当前状态文档：[`modules/rust-storage.md`](modules/rust-storage.md)、[`modules/rust-workspace.md`](modules/rust-workspace.md)
> 日期：2026-11-28　｜　范围：`crates/iw-storage/**`、`crates/iw-domain/src/{models,retrieval}.rs`、`crates/iw-domain/tests/**`、根 `Cargo.toml`

## 1. 本轮交付

| 交付 | 内容 |
| --- | --- |
| schema v1 | 28 张表 + 2 张 FTS5 虚表，`PRAGMA user_version = 1`；时间戳改 `INTEGER` UTC 微秒；FTS 固定 `trigram`；`schema_migrations` 与 `job_metadata` 删除/并入；`schema::TABLES` 可枚举，`verify_schema` 与一致性测试共用 |
| 连接与事务 | `Db`：写连接 `Mutex<Connection>` + `BEGIN IMMEDIATE`、只读连接、快照读（`BEGIN DEFERRED` + 首读钉住）、`integrity_check`/`foreign_key_violations`、SQLite→`IwError` 映射（路径脱敏） |
| 仓储 | items / sources / assets / documents / chunks / revisions 的读写与批量聚合；`documents` + `documents_fts` 同事务；乐观并发 `update_item_with_revision_guard`；分页上限 1000 |
| 全文检索 | 分词与 MATCH 构造安全化、trigram `MATCH` 与 `LIKE` 按"最短词长度"分流、`LIKE` 按词决定是否 `ESCAPE`、可见性（软删除/secret/旧修订）与全部过滤器 |
| 索引代际 | `Chunker` trait、`active_generation`/`ensure_current`/`rebuild`/`index_document`/`reindex_item`/`prune_generations`；重建期间旧代际仍可读 |
| 向量 | `Embedder` trait、与 Python 字节级一致的 f32 BLOB、点积检索、嵌入代际与增量补建、失败记录与降级 |
| 对象库 / 路径 / 平台 | 内容寻址对象库（原子写、去重、清理）；数据目录四级优先级 + 宽容 bootstrap + `prepare_data_dir` ACL 门禁；DPAPI `SecretStore`、SDDL `DirAcl`、`secrets.json` |
| 领域值对象 | `iw-domain::models`（Item/Source/Asset/Document/Revision/DocumentChunk/ItemDetail/SearchResult）与 `iw-domain::retrieval`（SearchFilters/ChunkSearchHit/VectorHit） |

任务分派：主代理先写 `schema.rs` + `db.rs` + 领域模型（跨模块契约），再用 4 个并行工作包补齐 `repositories`、`search`+`index`、`vectors`、`paths`+`objects`+`secrets`+`platform`，文件所有权互不重叠；完成后由主代理逐项复核、直接修掉发现的问题，再跑全量门禁。

## 2. 审查发现与处理

| # | 发现 | 处理 |
| --- | --- | --- |
| 1 | **`chunks_fts.body` 丢了 heading**：我最初给 A2 的契约写成 content-only，而 Python 是 `heading + "\n" + content`——小节标题里的词会检索不到，属于静默的召回回退 | 主代理直接改 `index.rs`（`fts_body`），并补测试 `a_word_that_only_appears_in_the_heading_is_still_searchable`；A2 另加了 body 拼接的精确断言 |
| 2 | **`LIKE ESCAPE` 与 trigram 加速冲突**：Python 用 `ESCAPE '\'`（通配符当字面量），但 S6 实测加了 `ESCAPE` 会让 trigram 的 LIKE 优化失效（2.85 ms → 23.8 ms） | 改为按词分流：不含 `%`/`_`/`\` 用裸 `LIKE ?`，含则用 `ESCAPE` + 转义 pattern；两条路径各有测试 |
| 3 | **检索漏了"只读当前修订"**：`test_index_generations.py::test_search_ignores_chunks_from_an_older_item_revision` 要求旧 revision 的 chunk 不可见 | A2 在两条路径都加 `documents.revision = items.current_revision`（chunk 路径另加 `generation = ?`） |
| 4 | **bootstrap 语义弄反了**：我最初要求"损坏即报错"，而现状是损坏/版本不符回落默认目录（坏 locator 不该让本地库打不开） | 改契约并让 A4 重做：`DataDirSource` 用 `explicit/environment/settings/default`，损坏读作 `Ok(None)` |
| 5 | **`utc_now()` 纳秒精度导致时刻往返不相等**：`Utc::now()` 带纳秒，落库按微秒截断，读回的值与域对象不等 | `utc_now()` 改为按 `timestamp_micros()` 重建（微秒对齐）；`db` 单测改成断言"微秒精度往返 + 亚微秒为 0" |
| 6 | `iw-domain` 里 `clean_tags` 触发 `clippy::manual_contains`（A1 报的阻塞） | 改用 `HashSet` 去重 |
| 7 | 跨工作包的 lint 阻塞（`into_document` 的 `wrong_self_convention`、`tests/vectors.rs` 的 dead code） | 让对应 agent 在收工前修掉，未使用 `#[allow]` 绕过 |
| 8 | 根 `Cargo.toml` 需要 `libsqlite3-sys` 关 debug info，否则 MSVC 14.44 的 `cl -Z7` 报 `D8050` | 加 `[profile.dev.package.libsqlite3-sys] debug = false`，并写进模块文档的构建注意 |

边界合规：4 个子代理都只改自己的文件；`src/`、`tests/`（Python）、`desktop/`、`spikes/` 零改动；无 git 操作。

## 3. 验证结果（主代理亲自重跑）

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --all --check` | 通过（无输出） |
| `cargo clippy --workspace --all-targets -- -D warnings` | **0 警告** |
| `cargo test --workspace` | **286 passed / 0 failed**：`iw-domain` 138（105 lib + 24 models + 9 retrieval）、`iw-storage` 140（7 lib + 1 concurrent + 13 index + 12 objects + 11 paths + 12 platform + 17 repositories + 9 schema + 16 search + 9 secrets + 33 vectors）、`iw-testkit` 8 |
| 进程级并发 | `tests/concurrent.rs`：3 个子进程各写 5 行，全部持久化、`integrity_check` 与 `foreign_key_check` 干净 |
| 崩溃安全 | `tests/repositories.rs::crash_recovery_keeps_only_committed_rows`：子进程在事务中途 `exit(9)`，重开后已提交行在、未提交行不在、库完整 |
| `.venv\Scripts\python.exe -m pytest -q` | **1162 passed**（Python 侧零改动，回归基线） |

## 4. 已知限制与未验证项

- **`prepare_data_dir` 还没接到启动流程**：M1.5 的 `iw-core` 必须按 `resolve_data_dir → prepare_data_dir → Db::open` 顺序调用，ACL 门禁（§9.17）才真正生效。
- **非 Windows 分支只在编译期检查**：本机只有 MSVC 工具链；`platform/null.rs` 的 fail-closed 测试标记「本机未执行」。
- ACL 只在 NTFS 临时目录验证；FAT32/exFAT/网络盘、对象 ACE/回调 ACE 未验证（与现状同为普通 allow/deny ACE）。
- 删除 API 未提供；将来加删除路径必须在同一事务里清 FTS 虚表行。
- 读路径每次新开连接（无连接池）；2 字中文查询走 `LIKE` 是 O(n)（2 万行 ~22 ms）；向量检索为暴力扫描、无 ANN；`rebuild` 整段持写锁。
- `GenerationStatus` 无 `Empty` 变体，"没有代际"用 `generation == 0 && Failed` + `last_error` 表达。

## 5. 下一步（M1.5 行走骨架的入口条件）

1. `iw-core` 最小 facade：`capture_text`、`list`、`search`，串起 `paths::prepare_data_dir` → `Db::open` → 仓储 + 索引。
2. Tauri 命令替换 Mock bridge，`ts-rs` 生成 `desktop/src/bridge/generated/`，React 列表/搜索接真数据（S7 已把工具链验证完）。
3. 验收口径沿用方案 §8 M1.5：桌面真实收入一条文本 → 列表可见 → 搜索命中；重启后仍在；`npm test` 与 `cargo test` 全绿。
4. 进入 M2 之前，`iw-core` 需要决定"解析任务与条目同事务提交"的调用形态（`Db::write` 一次包住 insert_item + insert job）。
