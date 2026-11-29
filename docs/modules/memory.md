# 持久记忆（memory）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-memory.md`](rust-memory.md)。**

> 覆盖代码：`src/infoworld/domain/memory.py`、`src/infoworld/memory/`、`src/infoworld/storage/database.py`（schema v5）、`src/infoworld/jobs/`（jobs v2）、相关 IPC/CLI/MCP/Agent 接入。
> 设计依据：`docs/persistent-memory-design.md`；本轮实施计划与文件边界：`docs/persistent-memory-implementation.md`。

## 职责与边界

持久记忆回答三个不同问题，且三者互不替代：

1. **数据组成**：当前数据由什么构成、逻辑量与受管对象量各是多少；
2. **处理/可用性完成度**：已保存的数据当前有多少能按预期读取、解析、分类和检索；
3. **高频需求**：用户明确、反复在做的动作，哪些达到确定性门槛可以成为可管理记忆。

三层模型固定：

| 层 | 内容 | 重建 |
| --- | --- | --- |
| A 事实与快照 | 当前组成、完成度；日/月快照 | 从权威表重算，快照带算法版本与水位 |
| B 可重建投影 | `memory_events`、`memory_demands`、滚动窗口 | 可从保留期内事件与算法重放 |
| C 可修订条目 | note/preference/demand、语义修订、证据、反馈、遗忘 | 计数刷新不写修订；用户确认/拒绝/pin/遗忘是持久事实 |

不做的事：不复制正文到记忆表、不删除原始信息/来源/资产/Agent 历史、模型候选不等于事实、secret 永不参与、默认不采集行为且不存 query、不把任务成功率当成处理完成度。

本轮不交付（见「已知限制」）：桌面记忆视图、受控 source-delete 与 security/cloud-change 服务、历史行为回填、大对象 hash 校验、可暂停/分片重建、P4 本地语义分类。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `domain/memory.py` | 固定枚举、算法版本常量、`subject_json/subject_hash` 规范化、`iwmem1.` ref、`coverage()` |
| `domain/errors.py` | `memory_*` 稳定错误码 |
| `storage/database.py` | schema v5（13 张 `memory_*` 表）、v1→v5 迁移、`snapshot_read()` 一致读快照 |
| `memory/settings.py` | `app_metadata.memory_settings` version 1、`settings_hash`、合并校验 |
| `memory/timezones.py` | IANA/内置规则时区、左闭右开日历窗口、DST 间隙/重叠规则 |
| `memory/outbox.py` | `memory_outbox` 追加/消费、逐投影 checkpoint |
| `memory/audit.py` | 脱敏审计（字段白名单） |
| `memory/permissions.py` | `permission_epoch`、行为观察起点水位 |
| `memory/suppression_key.py` | 遗忘签名 HMAC 密钥文件、签名、抑制记录读写 |
| `memory/entry_store.py` | 条目当前投影 + 完整语义修订（同事务）、确认有效性 |
| `memory/confirmations.py` | 一次性、目标绑定确认令牌（哈希存储、事务内消费） |
| `memory/events.py` | 显式行为事件采集（幂等、突发、脱敏） |
| `memory/demands.py` | 7/30/90 滚动需求、衰减、阈值与状态机 |
| `memory/composition.py` | 七种计量、维度桶、可加性、完整性冲突 |
| `memory/completeness.py` | item × 五能力微聚合、unknown/coverage |
| `memory/integrity.py` | 物理可用性观测（存在性/hash 不符结果）读写 |
| `memory/entries.py` | 条目 upsert/反馈/证据/遗忘/`find`/`read` |
| `memory/evidence.py` | 证据链接、最严格安全策略、来源新鲜度 |
| `memory/context.py` | 有界、按权限过滤的自动上下文 |
| `memory/snapshots.py` | 日/月快照、building→ready 原子切换、保留期 |
| `memory/status.py` | `memory_status` 诊断聚合 |
| `memory/jobs.py` | `memory_bootstrap/rebuild/verify/cleanup` 执行体 |
| `memory/service.py` | `MemoryService` 唯一门面（audience/read_mode/事务边界） |
| `api/application.py`、`ipc/*`、`cli.py`、`mcp_server.py`、`agent/*` | 传输与入口，全部经门面，不写 SQL |

## 当前实现

### schema v5 记忆表与迁移

记忆表自 v5 起存在，当前核心 `SCHEMA_VERSION = 6`（v6 只加了 `items.format`，不改记忆表）。核心库先于 JobQueue 创建，因此 v5 只创建记忆表，**不依赖 jobs 表存在**。

八张语义表：`memory_events`、`memory_entries`、`memory_entry_revisions`、`memory_evidence`、`memory_demands`、`memory_snapshots`、`memory_outbox`、`memory_suppressions`；五张支撑表：`memory_checkpoints`、`memory_cursors`、`memory_confirmations`、`memory_audit`、`memory_integrity_checks`（共 13 张 `memory_*` 表，DDL 注释区分语义表与支撑表）。

- 枚举、布尔、区间、长度、跨字段一致性全部用 SQL CHECK 表达：事件 `origin='user_explicit'`、安全级仅 `normal|private`、`query_text` 非空必须 `private+local_only`、`is_counted=0` 必须指向被折叠事件；条目 `kind/status/origin/evidence_state` 固定枚举、`demand` 必须有 intent 与 subject_hash、确认三元组同时存在；证据 CHECK 保证恰好一种外部来源；需求 `delta = qualified_count - previous_qualified_count`、`window_days IN (7,30,90)`；快照部分唯一索引保证同键只有一行 `ready`。
- 迁移：新库一次建到当前版本（v6）；旧库在同一事务内按版本补齐后续版本组（v5 建记忆表，v≤5 再执行 v6 的 `items.format`）；jobs 版本独立在 `job_metadata.schema_version`（v2，见 `docs/modules/jobs.md`）。
- `Database.snapshot_read()`：第二个只读（`query_only=ON`）连接 + `BEGIN` + 一次读钉住 WAL 快照，供组成/完成度/需求/上下文等跨表聚合使用；内存库退回共享连接。`read()` 仍只用于单语句/单表读取与需要写副作用（如游标）的读取。

### 设置（`memory_settings` v1）

- 默认关闭行为学习、关闭 query 存储；180 天事件保留、90 天日快照、12 个月快照、30 天半衰期、30 日门槛（5 次/3 个活跃日/3 个会话）、上下文 6 条/2000 code point、完整性结果 7 天新鲜期、`time_zone="system"`。
- 写入：`merge_memory_settings` 只接受白名单键，未知键/非法值/空 patch 拒绝；每次成功写入递增 `settings_revision`，`settings_hash = sha256(canonical payload)`（**包含** revision，因此每次设置写入都会使依赖快照/游标失效）。
- 效果：`update_settings` 在同一事务内保存、写 `settings_update` 审计（并按需写 `collection_enabled/collection_disabled/query_text_enabled`）、把所有 ready 快照标 stale（reason `settings_changed`）、删除全部游标、追加 outbox。
- 缺省或损坏 payload 一律回退到安全默认值（不因损坏配置放开采集）。

### 时间与时区

- `resolve_time_zone("system"|IANA)`：优先 `zoneinfo.ZoneInfo`；解释器无 IANA 数据时使用内置规则时区（Europe/London、Europe/Berlin、Europe/Paris、America/New_York、America/Chicago、Asia/Shanghai、Asia/Tokyo、Australia/Sydney），`system` 先读 `INFOWORLD_TIME_ZONE`/`TZ`，否则解析当前本地偏移为 `UTC±HH:MM`；无法解析的名称报 `memory_invalid_query`，绝不静默当 UTC。Windows 安装依赖已加入 `tzdata`。
- 窗口：`window_bounds(as_of, days, zone)` 以用户时区本地日历向前推 N 天、保持本地时刻再解析回 UTC，左闭右开；DST 间隙向前顺移、重叠取较早 instant（fold=0）；`previous_window_bounds` 用同规则再推 N 天；`active_days` 按本地自然日去重。

### 行为事件（B 层输入）

- `EventRequest(action_id, event_type, session_id, intent, filters, query_text, occurred_at, promotion_eligible, security_level, cloud_policy)`；`origin` 固定 `user_explicit`，intent 缺省时按确定性映射（search/ask/open→retrieve、capture→capture、update→organize、export→export）。
- 学习关闭时 `record` 返回 `None`（显式入口因此不会失败也不会写入）；secret 安全级拒绝（`memory_invalid_query`）。
- `action_id` 全库唯一：同 id 同规范化载荷幂等返回原事件、不刷新计数与活动时间；同 id 不同载荷 → `memory_action_conflict`。
- 60 秒突发：`burst_fingerprint = HMAC(本地密钥, canonical{event_type,intent,subject_json,normalized_query})`；仅当 `session_id` 非空时，同 session+event_type+intent+subject_hash+fingerprint 且窗口内的后续事件写 `is_counted=0` 并链接 `duplicate_of_event_id`；无 session 只按 action_id 去重，不把所有 NULL 折叠成一桶。
- `query_text`：只在 `store_query_text=true` 时落库，且强制 `private+local_only`；否则丢弃。任何 DTO/列表都不返回 query_text。
- `open` 的 `promotion_eligible` 固定为 0（显式传 true 也会被强制为 0）；其余缺省为 1。
- 同一事务追加 outbox（`aggregate_type="memory_event"`、`operation="recorded"`、watermark 含 event_id/occurred_at）；首次采集时写观察起点水位。
- `cleanup` 按 `event_retention_days` 删除过期事件（依赖级联处理折叠副本与证据），返回删除数，不触碰 suppressions/权威表。

### 需求投影（B 层）

- `ensure_entry`：按 `(kind='demand', intent, subject_hash)` 复用现存条目（跳过 rejected），否则用 `EntryStore.create` 建 `candidate`/`origin=rule`/`is_derived=true`；先算遗忘签名并查 suppression，命中返回 `None`（不创建、不复活）。
- `refresh_entry`：用 7/30/90 三个窗口计算 `raw_event_count`（含折叠副本，仅解释采集量）、`qualified_count`（`is_counted=1 AND promotion_eligible=1`）、`active_days`、`distinct_sessions`、`retained_window_first/last`、`previous_qualified_count`、`delta`、`decayed_score=Σ0.5**(age_days/half_life_days)`（负龄按 0，未来事件不入窗），写 `memory_demands`（含 `settings_hash`、`algorithm_version="demand-v1"`、`event_watermark=COUNT(memory_events)`、`observation_started_at`、`window_coverage`、`backfill_status="none"`）。
- 状态机优先级：forget/suppression > reject > 有效确认 > 阈值评估 > 90 天归档；pin 只影响排序与保留、不参与晋升。未确认 active 跌破阈值→candidate；有效确认保持 active（`activity_state=confirmed_assertion`）；非 pinned 未确认 90 天无活动→archived；pinned 或有效确认 90 天无活动→保持 active 且 `activity_state=stale`；archived 出现新事件→先 candidate；rejected 不被自动复活。计数刷新只走 `touch_statistics`（不增 `current_revision`），状态变化走 `EntryStore.update`（写语义修订，`actor=rule`）。
- `list_demands`：返回 `demands/count/limit/windows/status/as_of/time_zone/algorithm_version/settings_hash/backfill_status/observation_started_at`，条目 DTO 含三窗口与 `emerging`，排序固定 `pinned DESC, qualified_count DESC, decayed_score DESC, updated_at DESC`。
- 派生 demand 的「证据」是匹配 `(intent, subject_hash)` 的事件集合，本轮**不写逐事件 `memory_evidence` 行**；证据重算对派生 demand 直接跳过（`skipped=True, reason="derived_demand_evidence"`），因此不会被误判 missing 而归档。

### 数据组成（A 层实时）

- `CompositionService.totals/composition/overview`，只读传入连接；范围默认 `deleted_at IS NULL AND security_level IN ('normal','private')`，cloud 受众额外要求 `normal + cloud_allowed` 并排除 private；secret/未知安全值在 JOIN/聚合/计数之前排除。
- 七种计量：`item_count=COUNT(DISTINCT item)`、`asset_count=COUNT(DISTINCT asset)`、`inline_bytes`、`logical_bytes`（全部资产）、`managed_logical_bytes`、`referenced_bytes`、`managed_unique_bytes`（仅 managed 按 sha256 去重，每个唯一 hash 计一次 size）。
- 维度：单值 item `primary_type/category/security_level/created_month`；多值 `tag`；来源多值 `source_kind/source_app`（只给 item_count + source_count，6 个资产/字节指标为 `null` 并列入 `not_applicable`）；资产多值 `storage_mode/mime_type`。
- NULL/空串/未知枚举/非法 tags JSON 进入 `unknown`；`created_month` 按请求时区 `YYYY-MM`；总计独立计算，桶相加无意义；`additive` 恒 false，`additive_item_count` 只在单值 item 维度且桶和等于独立总计时为 true。
- 同 hash 不同 size → 受影响范围 `managed_unique_bytes=null`、`coverage=partial`、reason `hash_size_conflict`，其余指标照常。
- 每维度 1–3 条批量聚合（实测：单值/tag/资产 5 条读语句、来源 4、created_month 6、overview 7），无逐 item N+1、不读文件、不 hash 对象。

### 完成度（A 层实时）

- 单元 = `items.current_revision` × `source_persisted|canonical_text|classification|fts|vector`；每个能力独立绑定 `(job_type,item_id,revision[,generation])`，历史 revision 或旧代际的成功不掩盖当前失败；`cancelled→pending + blocked_reason`，`unsupported` 只来自解析器稳定错误码。
- `source_persisted` 严格区分 `record_exists/availability_state/checked_at/freshness=fresh|stale_check|never`：inline 直接成功；managed/reference 只读 `memory_integrity_checks` 最新一条，无记录→unknown+never，超期→unknown+stale_check，`missing/hash_mismatch`→failed。同步查询绝不探测路径或 hash 大对象。
- `vector` 适用性 = embedding provider 可用或存在活动 embedding generation；不可用且无代际→`not_applicable`，可用但未覆盖当前 chunks→failed/pending，覆盖且代际 ready→succeeded。
- 微聚合：`applicable=succeeded+pending+failed+unsupported`；`known_success_rate` 分母 0 为 null；`complete=applicable>0 and succeeded==applicable and unknown==0`；`completion_state ∈ complete|incomplete|not_applicable`；unknown 不进分母但令 `coverage=partial` 并按 code 汇总 reason；另给 `complete_item_count/eligible_item_count`。
- `metadata_coverage` 无类型 Schema → `score=null, state="no_schema"`；`business_plan_completion`、`expected_completion` 恒 null；空 tags 不扣分。`limit` 只截断明细，汇总覆盖全部范围内条目。

### 条目、修订与证据（C 层）

- `EntryStore` 同事务写当前投影与完整修订：语义变化（create、confirm、reject、pin/unpin、修正、自动晋升/归档、证据状态或代际变化）递增 `current_revision` 并追加完整快照；计数刷新不改 `current_revision`、不改 `updated_at`（最近语义变化时间）。
- 语义变化会自动清空旧确认（未显式重确认时），`confirmation_is_valid` 要求 `confirmed_revision==current_revision`、hash 与 evidence_epoch 全匹配；confirm 本身写新修订并把确认绑定到该修订；reject 清空确认且拒绝再 confirm，需先手工恢复。
- `EntryService` 只信任 `kind/title/content/intent/subject`；`origin/is_derived/user_confirmed_at/confirmed_*` 由服务端上下文写入。人工新建：note 可直接 active（用户断言），preference/demand 只能是 candidate；命中 suppression 在写库前抛 `memory_suppressed`（details 含 `suppression_id`）。
- `feedback`：confirm/reject/pin/unpin 均写语义修订 + 审计；pin 不改变状态、不越过 reject/suppression/证据。
- 证据：`memory_evidence` 一行一种来源；item 证据必须显式带 `source_revision` + `source_hash`（禁止默认取最新）；链接策略取来源与条目的最严格值（security private>normal、cloud local_only>cloud_allowed，未知 fail closed）；来源修订/hash 变化→`stale` 且 evidence_epoch+1；来源删除→`source_deleted`；来源升级 secret→`quarantined`；无任何证据行的派生条目→archived+`missing`（pin/旧确认不豁免），可信用户原创 note 保留但标 missing；派生 demand 跳过。
- `find`：结构化过滤 + `instr` 大小写敏感字面匹配 + subject 规范 JSON 子串 AND；排序 `pinned DESC, updated_at DESC, id DESC`；`limit` 1–100；每条结果带 `ref`；游标为服务端 UUID，记录 `query_hash`（不存查询原文）、分页边界、`up_to_sequence`、`audience`、`settings_hash`、`permission_epoch`、过期时间；续页校验失败→`memory_scope_changed`/`memory_cursor_expired`；零命中是正常结果。
- `read`：`iwmem1.` ref 绑定 `(entry_id,revision,content_hash,algorithm_version)`；旧修订可读且 `current=false`；hash 不符→`memory_source_changed`；损坏/越界→`memory_invalid_ref`；已遗忘→`memory_not_found`；按**当前**条目策略重新鉴权；按 Unicode code point 分页（offset/limit，limit 1–8000），返回 `next_offset`，`entry` DTO 不含 content 但带 `content_length`。
- 写入同事务追加 outbox（`aggregate_type="memory_entry"`，operation `upsert/feedback/forget`）。

### 遗忘与抑制

- 高风险操作：需要一次性、目标绑定的确认令牌（`ConfirmationService`：随机 token 只存 SHA-256、绑定 operation/target/revision/content_hash/action_id/audience/expires_at，默认 300 秒、最长 3600 秒，消费在同一事务内写 `consumed_at`，重放失败）。
- forget 顺序（全在一个事务内）：校验 expected_revision → 消费令牌 → **先写**持久 suppression（HMAC 签名 + key_id）→ 隔离该条目 pending outbox（`failed/forgotten`）→ 硬删条目（级联修订/证据/需求）与证据关联事件（含折叠副本）→ 全部 ready 快照转 stale（reason `entry_forgotten`）并删除全部游标（写 `cursor_expired` 审计）→ 追加 forget outbox 与脱敏 `entry_forget` 审计 → 重建共享事件受影响条目。**不删除任何权威表与 Agent 历史**。
- suppression 签名 = keyed HMAC(canonical `{kind,intent,subject_json,semantic_key}`)，语义文本先做空白折叠与大小写折叠；密钥文件 `memory_suppression.key`（32 字节、0600、原子写），`key_id` 是密钥指纹；密钥缺失/不可读/格式错误时 fail closed（`memory_suppression_key_missing`），不会用新密钥覆盖旧文件。
- 解除 suppression 只允许 `memory_rebuild(include_forgotten=true, suppression_id=..., confirmation_token=...)`（令牌绑定 memory_release_suppression + suppression id），解除只允许未来重新学习，不恢复已删内容。

### 自动上下文

`ContextBuilder.build` 六条件同时满足才注入：`status=active`；可信用户原创断言或有效确认；派生条目 `evidence_state=supported`；调用方 audience 与条目策略允许（cloud 仅 `normal + cloud_allowed`）；无有效 suppression/reject/来源删除未复核；与当前问题的结构化 intent/subject 相关。排序：pinned → 用户确认 → 相关性 → 证据新鲜度；默认上限 6 条/2000 code point，调用参数只能收紧；单条摘录 ≤280 code point；`truncated` 覆盖超条数/超预算/摘录截断；suppression 无法验证时 fail closed（空结果 + `coverage=partial, reason=suppression_unchecked`）。候选、未确认模型偏好、原始行为日志永不注入。

### 快照与状态

- `SnapshotStore`：`begin` 只写 building 行；`mark_ready` 在同一事务内把同键旧 ready 标 stale（reason `superseded`）再切新行，部分唯一索引保证同键唯一 ready；`mark_failed` 只写失败行并把上一 ready 标 stale + partial（**不覆盖 payload**）；`mark_stale` 按 scope/kind 失效；`find_ready` 要求 `settings_hash/permission_epoch/audience/algorithm_version` 全匹配且 `state=ready`，绝不回退 stale/failed/building。
- `build_overview_snapshot` 只吃调用方已算好的 composition/completeness/demands/counts，组装 `payload={composition,completeness,demands,counts}`；日快照用用户时区当天 `[00:00,次日00:00)`、月快照用当月；`source_watermark={outbox_sequence, index_generation, embedding_generation}`；失败写 failed 行并以稳定码重抛（HTTP 层不泄 traceback）。
- `MemoryStatusService.status` 聚合 `schema_version/settings/collection/permission_epoch/outbox/projections/snapshots/jobs/integrity/counts/algorithm_versions/coverage`；`jobs` 段在 jobs 表缺失或列不全时返回 `{}`，不抛错。

### 后台任务

- 四个 job type：`memory_bootstrap`（默认设置 + checkpoint + 当日 overview 快照）、`memory_rebuild`（有界刷新需求投影 + 当日快照）、`memory_verify`（默认 100 个条目，只做存在性探测：managed 走对象库 `exists`、reference `stat`，写 `memory_integrity_checks`；**不 hash**）、`memory_cleanup`（事件保留期、快照保留期、过期确认令牌、过期游标、已消费 outbox 裁剪；删除事件后把需求 `window_coverage` 标 partial）。
- 幂等键 `<type>:memory_global:<subject_id>:<algorithm_version>`；不伪造 item UUID。`ProcessingService(memory_runner=...)` 委托执行，未注入时以不可重试的 `memory_unavailable` 失败。作业内不持长事务，progress 通过队列上报。

### 门面与接入

`MemoryService`（`memory/service.py`）是唯一入口，方法：`settings/update_settings/record_event/overview/composition/completeness/demands/find/read/status/context/audit/upsert/feedback/request_confirmation/forget/rebuild/run_job`。

- audience：默认 local；`audience="cloud"` 需要受信模型路由授权（`cloud_granted`），公共 API 不提供该入口，直接传 `cloud` 返回 `memory_cloud_denied`（fail closed）。
- `read_mode`：`snapshot` 只读 ready 快照，没有匹配快照时返回 `state="bootstrap" + coverage=partial(no_ready_snapshot)`，**绝不暗中切 live**；`live` 在一致读快照上实时计算并回显 `read_mode="live"`。
- 连接语义：`composition`/`completeness`/`demands`/`context`/实时 `overview`/快照构建使用 `snapshot_read()` 一致快照；`find`（会写游标）、`read`、`settings`、`status`、`audit` 使用共享读连接 `read()`；写操作各自一个事务。
- `InfoService.memory` 暴露门面；`InfoService.process_jobs` 注入 `memory_runner=self._memory.run_job`。

#### `ApplicationAPI`（15 个记忆方法）

`ApplicationAPI` 暴露 15 个记忆方法，全部登记在 `_PUBLIC_OPERATIONS`（白名单共 59 项）：`memory_get_overview`、`memory_get_composition`、`memory_get_completeness`、`memory_list_demands`、`memory_find`、`memory_read`、`memory_upsert`、`memory_feedback`、`memory_forget`、`memory_rebuild`、`memory_status`、`memory_request_confirmation`、`memory_list_audit`、`get_memory_settings`、`update_memory_settings`。

- 门面参数同名转发到 `MemoryService`，不做业务判断；`read_mode`/`dimension`/`expectation`/`mode` 等枚举与上限由门面或服务层校验。
- 时间参数 `as_of`/`from_time`/`to_time` 接受 ISO-8601 字符串或带时区 `datetime`：尾部 `Z` 归一为 `+00:00`、naive 按 UTC、空串视为未提供、非法值 → `validation_error`（`field` 为参数名）。
- `subject` 为 `[{"type": ..., "value": ...}]` 列表（原样进入规范化与 `subject_hash`）；`windows` 为天数列表（缺省 7/30/90）；`include_deleted`/`pinned`/`derived`/`include_forgotten` 必须是 JSON 布尔并原样转发，服务层严格校验（不做 `0/1` 或字符串转换）。
- `memory_upsert`/`memory_feedback`/`memory_forget` 的 `actor` 只允许 `user`（缺省即 `user`）；其他值在写库前抛 `validation_error`（`field="actor"`），外部调用方不能冒充 `agent`/`rule`。
- `memory_request_confirmation` 返回一次性令牌 DTO：`confirmation_token`、`operation`、`target_kind`、`target_id`、`expected_revision`、`audience`、`expires_at`；令牌绑定目标与受众，`memory_forget` 必填 `expected_revision` 与 `confirmation_token`，`memory_rebuild` 只在 `include_forgotten=true`（解除抑制）时要求 `suppression_id` + token。
- `ApplicationAPI.invoke` 在调用前用 `inspect.signature(...).bind(...)` 做签名绑定预检：未知/重复/缺失参数 → `validation_error`（`details.field="params"`，`details.reason` 带绑定失败原因），不再退化为 `internal_error`；预检之后调用本身仍只执行一次。
- `update_memory_settings` 要求 `settings` 为对象，内部固定 `actor="user"`；`memory_list_audit`/`memory_status`/`get_memory_settings` 无业务参数。

#### 显式入口行为采集（11 个方法）

`ApplicationAPI` 的 11 个方法可传可选 `action_id`（缺省由门面生成 `uuid4`），按固定映射各记一条顶层事件：

| 入口 | 事件 | intent | 说明 |
| --- | --- | --- | --- |
| `capture_text`/`capture_file`/`capture_url` | `capture` | `capture` | subject 为该条目 |
| `update_item` | `update` | `organize` | subject 为该条目 |
| `get` | `open` | `retrieve` | 门面固定 `promotion_eligible=false` |
| `search`/`search_details`/`search_hybrid` | `search` | `retrieve` | `query_text` 取 `query` |
| `ask`/`agent_ask`/`agent_start` | `ask` | `retrieve` | `query_text` 取 `question`；`agent_*` 透传 `session_id` |

- `query_text` 只来自 `search*` 的 query 与 `ask`/`agent_*` 的 question，其余入口不传；门面只在 `store_query_text=true` 时落库（事件 DTO 永不返回）。
- `search*` 只把 `item_type`/`category`/`tag` 转成 subject 过滤；`security_level`、时间范围与自由文本不作为 subject。
- 采集严格 best effort：门面吞掉一切异常（学习关闭、非法载荷、`action_id` 复用冲突等），已提交的业务结果绝不因此失败；学习关闭时零写入。
- `agent_ask`/`agent_start` 各只记一条 `ask`；Agent 内部工具调用（`memory_find` 等）与 `agent_events`/`agent_cancel` 不产生事件。经 `ApplicationAPI` 的其他入口（CLI/MCP/桌面）会按被调用的方法各自记事件——例如 MCP `info_capture` 捕获后再调用 `get` 会多记一条 `open`。

#### IPC

- `ipc/protocol.py::_APP_METHODS` 由 42 条增至 **57 条**；新增的 15 个 memory 方法沿用 `ApplicationAPI` 同名与既有白名单机制，既有 42 条方法的 allowed/required 未放宽。
- 必填项：`memory_read` → `ref`；`memory_upsert` → `kind/title/content`；`memory_feedback` → `entry_id/action/expected_revision`；`memory_forget` → `entry_id/expected_revision/confirmation_token`；`update_memory_settings` → `settings`；`memory_request_confirmation` → `operation`；其余 memory 方法无必填参数。
- 参数白名单：`memory_get_overview.read_mode/audience/as_of`、`memory_get_composition.dimension/from_time/to_time/include_deleted/audience`、`memory_get_completeness.expectation/include_items/limit/audience`、`memory_list_demands.windows/limit/audience`、`memory_find.kind/status/origin/intent/query/subject/pinned/derived/limit/cursor/audience`、`memory_read.ref/offset/limit/audience`、`memory_upsert.kind/title/content/intent/subject/entry_id/expected_revision/actor`、`memory_feedback.entry_id/action/expected_revision`、`memory_forget.entry_id/expected_revision/confirmation_token`、`memory_rebuild.mode/include_forgotten/suppression_id/confirmation_token`、`memory_request_confirmation.operation/target_id/expected_revision`、`memory_list_audit.limit/operation`；`memory_status`/`get_memory_settings` 无参数。
- 11 个采集入口的 allowed 集合新增可选 `action_id`：`capture_text`、`capture_file`、`capture_url`、`update_item`、`get`、`search`、`search_details`、`search_hybrid`、`ask`、`agent_ask`、`agent_start`；同一 `action_id` 重放同一动作幂等，不同载荷 → `memory_action_conflict`（采集层吞掉，不影响业务返回）。
- `RemoteApplicationAPI` 同步 15 个方法并逐字段透传；其 `memory_request_confirmation` 白名单不含 `audience`，远程只能申请 local 受众令牌；桌面允许列表本轮未加入任何 memory 方法。

#### CLI

- 顶层命令 17 个（新增 `memory`）；`memory` 命令组共 10 个子命令：`status`、`overview`、`composition`、`completeness`、`demands`、`find`、`read`、`settings`、`update-settings`、`audit`，全部经 `ApplicationAPI`/`RemoteApplicationAPI`，`audience` 固定 `"local"`。
- `overview` 缺省 `read_mode="snapshot"`，只有 `--live` 才实时计算；快照未就绪时输出 bootstrap 状态与 partial coverage，不切换 live。`find` 的 query 与 `read` 的 ref 均为必填位置参数；`update-settings` 只提供 `--enable-collection`/`--disable-collection`、`--store-query-text`/`--no-store-query-text`、`--half-life-days`。
- 退出码新增映射（`_exit_code_for`）：3 → `memory_not_found`/`memory_snapshot_not_found`；4 → `memory_invalid_query`/`memory_invalid_ref`/`memory_cursor_expired`/`memory_scope_changed`/`memory_revision_conflict`/`memory_source_changed`/`memory_action_conflict`；5 → `memory_confirmation_required`/`memory_disabled`/`memory_suppressed`/`memory_suppression_key_missing`/`memory_cloud_denied`。
- 没有 `upsert`/`feedback`/`forget`/`rebuild` 子命令：写入与高危操作仍只经服务/API 方法。

#### MCP

- 新增独立 scope：`memory:read`、`memory:write`；`McpPolicy.memory_scopes` 缺省空集，`allow_read`/`info:read` 不隐含记忆权限，未知 scope 在构造时抛 `ValueError`。
- 只有显式授予 `memory:read` 才注册 4 个只读工具：`memory_status`、`memory_overview`、`memory_find`、`memory_read`；工具参数不含 `audience`（固定 local）。
- `memory:write` 只记录 scope，**不注册任何写工具**（本轮无记忆写工具）。
- 未授权调用（含 scope 未授予时直接调用工具方法）返回 `memory_scope_not_allowed`，`details` 带 `scope` 与 `operation`。
- CLI `mcp serve` 新增 `--allow-memory-read`/`--allow-memory-write`，对应环境变量 `INFOWORLD_MCP_ALLOW_MEMORY_READ`/`INFOWORLD_MCP_ALLOW_MEMORY_WRITE`（取值 `_TRUTHY`）；默认不授予。

#### Agent 工具

- `ToolSpec` 新增可选 `audit_arguments`/`audit_error_details` 白名单钩子（`None` 保持旧的“摘要全部参数/保留全部 details”行为）。
- `build_info_tools(..., allow_memory=False)`：`True` 时额外注册 `memory_find`/`memory_read`（`risk="read"`、scope `memory:read`）；`find` 的 `limit` 1–100（默认 10），`read` 的 `limit` 1–8000（默认 2000）、`offset` 0–1,000,000。
- `AgentService` 固定 `allow_memory=True`；基础策略为 `{info:read, memory:read}`，`allow_writes=True` 时并集 `{info:write}`。仓库唯一生产构造点（`InfoService._agent_service()`）未开写权限，因此 LLM 工具列表为 6 个：4 个 info 只读工具 + 2 个 memory 工具。
- 审计参数白名单只有 `{limit, offset}`：query/title/content/ref/cursor/kind 等模型输入不写入 `agent_audit`；错误 details 只保留固定平面字段（`audience`/`entry_id`/`expected`/`field`/`intent`/`kind`/`limit`/`max`/`offset`/`operation`/`reason`/`revision`/`status`）。
- memory 工具只读；策略缺 `memory:read` 时返回 `scope_not_allowed`。**没有自动上下文注入**：`AgentService` 不会在构造提示词时调用 `MemoryService.context`，只有模型主动调用 `memory_find`/`memory_read` 才能读取记忆。

## 不变量与安全约束

1. 记忆只派生与投影，不复制正文到记忆表，不删除 items/sources/assets/documents/chunks/jobs/agent_sessions/agent_messages。
2. 组成、完成度、高频需求是三套指标；业务计划完成率与 expected 完成度独立且本轮为 null；N/A、unknown 与 failed 不混用。
3. secret 与未知安全值在聚合 JOIN、bucket、需求学习、索引和上下文之前 fail closed；总数/unknown 数/错误/游标不泄露 secret 存在或数量。
4. 行为采集默认关闭；关闭时事件写入零行；开启只记开启后行为，不回溯；`query_text` 默认不存且永不返回。
5. 计数刷新与语义修订分离；用户确认绑定 `(revision, content_hash, evidence_epoch)`，语义/证据/安全变化使旧确认失效。
6. 模型候选不是事实：preference 必须有效确认才能 active；demand 自动 active 必须 `origin=rule + is_derived=true + 算法版本`；pin 只影响排序保留。
7. forget 优先级最高：先写 suppression 再删，无证据派生条目 archived+missing，pin/旧确认不豁免；解除只允许定向、一次性授权。
8. 事件/条目/记忆设置写入与 outbox 同事务；ready 快照只在指定水位、设置、权限代际、受众与算法版本全匹配时可读。
9. 所有读按当前策略重新鉴权（含旧修订与历史快照）；cloud 未知策略 fail closed。
10. 审计只写安全元数据（字段白名单），不含 query/title/content/path/ref/preview；内部错误对外只暴露稳定 code。
11. `memory_verify` 只证明存在性，不声称已校验字节；无新鲜校验结果时 `source_persisted=unknown`。
12. 迁移前不隐式回填行为历史；jobs v2 与核心 v5 各自独立迁移，任一失败不推进版本。

## 已知限制

- 桌面（Rust/React）记忆视图未交付；`memory:*` 方法目前只有 IPC/CLI/MCP/Agent 入口，桌面允许列表也未加入任何记忆方法。
- Agent 工具已接线（`AgentService` 固定 `allow_memory=True`、基础策略含 `memory:read`），但**不会自动注入记忆上下文**：Agent 不会调用 `MemoryService.context`，只有模型主动调用 `memory_find`/`memory_read` 才读取记忆；`context()` 目前没有生产注入路径。
- CLI 的 `memory` 命令固定 `audience="local"`，且没有 `upsert`/`feedback`/`forget`/`rebuild` 子命令，写入与高危操作只能经服务方法/API。
- 受控 source-delete 与 security/cloud-change 服务未交付：证据重算/隔离已在 `EntryService.recompute_evidence` 实现，但没有触发它的权威服务路径，因此「来源删除/升级 secret 后自动重算」的闭环未验收。
- 历史行为回填未实现：`backfill_status` 恒为 `none`，`observation_started_at` 早于窗口起点时窗口为 partial。
- `memory_verify` 不做 hash、不按资产分片、无暂停续跑；`memory_rebuild` 同步有界执行（需求刷新上限 500 条），不宣称可分片/可恢复的长任务。
- 派生 demand 不写逐事件 `memory_evidence`；其证据是 `(intent, subject_hash)` 事件集合，`recompute_evidence` 对其跳过。
- `find` 的 subject 过滤是规范化 JSON 子串匹配（可能同值前缀误匹配），`find`/`read` 不按 suppression 过滤（suppression 只阻断创建/更新/确认/pin/自动上下文）。
- 游标页上界用首屏捕获的 `max_updated_at`（条目与 outbox 无 rowid 关联），`up_to_sequence` 仅作水位记录；同一时刻并发写入的极端场景无单测。
- forget 采用粗粒度失效：删除全部游标、全部 ready 快照转 stale（无法安全打洞）。
- 类型 Schema 未实现，`metadata_coverage` 恒为 `no_schema`；`expectation` 只有请求级参数（逐条 `expectations` 仅供内部/测试）。
- 完成度 `vector` 的“启用”以 provider 可用性或活动 embedding generation 判定（`EmbeddingSettings` 没有 enabled 字段）。
- jobs v2 新任务只填 `item_revision`，`index_generation`/`embedding_generation` 为 NULL，完成度按 unknown 处理。
- `audience="cloud"` 读路径已实现过滤但默认不可达（缺受信模型路由授权）；无 private 云授权模型。
- 未做 5 万 items / 20 万 chunks / 100 GB 基准；仅以批量 SQL、语句数不变性和“不同步 hash”作为性能约束。
- 未验证多进程并发迁移、跨设备/多用户画像（明确非目标）。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_memory_foundation.py`（30） | v5 建记忆表、v4→当前版本迁移、快照读一致性、事件 CHECK、设置默认/合并/hash、subject/ref/coverage、DST 与内置时区、outbox 幂等与 checkpoint、审计脱敏、抑制签名 |
| `tests/test_memory_entry_store.py`（12） | 条目+修订同事务、统计刷新不增修订、乐观并发、确认绑定/失效、reject 语义、pin、secret 拒绝、删除级联、确认令牌一次性与绑定、`permission_epoch`/观察水位 |
| `tests/test_memory_jobs.py`（5） | bootstrap/rebuild/verify/cleanup 真实作业、存在性校验结果、保留期清理、无对象库时 fail closed |
| `tests/test_memory_service.py`（10） | 门面设置/事件门控/upsert-feedback-find-read/遗忘令牌与抑制/audience 守卫/快照 bootstrap 不切换 live/status/audit |
| `tests/test_memory_composition.py`（17） | 七计量与设计示例、unknown/secret/deleted、hash 冲突、来源维度 N/A、时区月桶、additive、无 N+1 |
| `tests/test_memory_completeness.py`（25） | 空库 N/A、unknown 不 complete、微聚合不平均、revision/代际/能力映射、cancelled、source 新鲜度、vector N/A、明细 limit |
| `tests/test_memory_events.py`（15） | 关闭零写入、幂等/冲突、突发折叠、query 不落库、open 不晋升、secret、事务回滚、保留期清理 |
| `tests/test_memory_demands.py`（23） | 7/30/90、active_days/previous/delta、衰减、DST、阈值与状态机、确认保持、90 天归档、pinned、rejected、suppression |
| `tests/test_memory_entries.py`（16） | 偏好确认、reject、pin、ref/旧修订/篡改、游标与 scope 失效、forget 级联与抑制、证据策略、派生 demand 跳过、审计脱敏 |
| `tests/test_memory_context.py`（4） | 六条件、cloud 过滤、预算与截断、排序、suppression fail closed |
| `tests/test_memory_snapshots.py`（20） | ready 原子切换、失败保留上一快照、不回退读取、保留期、watermark |
| `tests/test_memory_status.py`（8） | 各段键、jobs 表缺失、滞后/失效 coverage、counts |
| `tests/test_jobs_v2.py`（19） | v1→v2 表重建与回滚、约束、`enqueue_memory`、runner 注入 |
| `tests/test_memory_api.py`（14） | 15 个公开方法可 `invoke`、参数校验结构化、11 个入口的采集映射与关闭零写入、subject 过滤、`action_id` 幂等、Agent 内部工具不产生第二条事件、采集失败不影响业务、IPC 白名单与 `RemoteApplicationAPI` 对齐、dispatch 往返、query 只在显式开启后落库 |
| `tests/test_memory_cli.py`（7） | `status`/`settings`/`update-settings`/`audit` 输出与 JSON、`update-settings` 空补丁、`find`/`read` 往返与零命中、非法参数与稳定错误码、`overview`/`composition`/`completeness`/`demands` |
| `tests/test_memory_mcp.py`（11） | 默认无 memory scope、`info:read` 不隐含、默认不注册记忆工具、`memory:read` 注册 4 个只读工具、`memory:write` 不注册写工具、status/overview 形状、find/read 往返、边界与结构化错误、read 输出预算、status 剔除任务错误消息、内部错误不泄漏 |
| `tests/test_memory_agent_tools.py`（9） | 工具按需注册且只读、`memory:read` 必需、find/read 可用、零命中不报错、预算越界拒绝而不截断、稳定错误码、审计不含 query/title/content/ref、错误 details 脱敏、工具输出有界 |

命令（PowerShell 不展开 `*` 通配，需逐个列出文件）：

```powershell
# 记忆核心 + jobs v2（13 个文件，合计 204）
.\.venv\Scripts\python.exe -m pytest -q tests\test_memory_foundation.py tests\test_memory_entry_store.py tests\test_memory_jobs.py tests\test_memory_service.py tests\test_memory_composition.py tests\test_memory_completeness.py tests\test_memory_events.py tests\test_memory_demands.py tests\test_memory_entries.py tests\test_memory_context.py tests\test_memory_snapshots.py tests\test_memory_status.py tests\test_jobs_v2.py
# 204 passed

# 入口层（API/CLI/MCP/Agent 工具，合计 41）
.\.venv\Scripts\python.exe -m pytest -q tests\test_memory_api.py tests\test_memory_cli.py tests\test_memory_mcp.py tests\test_memory_agent_tools.py
# 41 passed

# 全量
.\.venv\Scripts\python.exe -m pytest -q
# 1122 passed
```

## 变更记录

- 2026-11-27：实现持久记忆 P0–P3 核心（schema v5、jobs v2、行为事件、7/30/90 需求、组成、完成度、条目/修订/证据、遗忘与抑制、自动上下文、日/月快照、状态与四个后台任务），并接入 `MemoryService` 门面、`InfoService`、`ApplicationAPI` 15 个方法/`_PUBLIC_OPERATIONS`、IPC 57 条白名单与 `RemoteApplicationAPI`、CLI `memory` 10 个子命令、MCP `memory:read` 只读工具与 Agent `memory_find`/`memory_read`，以及 11 个显式入口的行为采集；涉及 `domain/memory.py`、`memory/`、`storage/database.py`、`jobs/`、`api/`、`ipc/`、`cli.py`、`mcp_server.py`、`agent/`、`services/info_service.py`；验证：`pytest -q` → 1122 passed（记忆核心 13 个文件 204 passed、入口层 4 个文件 41 passed；详见 `docs/implementation-review-round7.md`）。

