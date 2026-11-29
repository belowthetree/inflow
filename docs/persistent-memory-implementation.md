# 持久记忆实现契约（v5 / jobs v2 / memory_settings v1）

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-memory.md。

> 文档类型：实施计划 + 跨层契约（本轮交付用）。设计依据：`docs/persistent-memory-design.md`。
> 交付后的真实状态写入 `docs/modules/memory.md`，审查记录见 `docs/implementation-review-round7.md`；本文只记录本轮拆分、文件边界与固定接口。
> 状态：**已交付（P0–P3 核心）**。schema v5、jobs v2、`memory/` 模块、API/IPC/CLI/MCP/Agent 工具与测试均已落盘；未交付项见第 1 节与 `docs/modules/memory.md` 的「已知限制」。

## 1. 本轮范围

**交付（Python 核心 + API/IPC/CLI/MCP/Agent 工具）：**

- 核心 schema v5：八张语义表 + 四张支撑表 + `memory_settings` v1 + v1→v5 迁移；
- jobs schema v2：通用 subject、能力版本字段、memory 任务类型、v1→v2 表重建迁移；
- `infoworld/memory/`：设置、事件、需求投影、组成、完成度、条目/修订/证据、遗忘与抑制、检索与 ref、上下文、快照、状态、后台任务；
- 显式入口行为采集（`ApplicationAPI`）、13 个固定方法 + 设置与审计方法的 API/IPC 白名单；
- CLI `memory ...`、MCP `memory:read`（默认不授予）、Agent `memory_find`/`memory_read` 只读工具；
- 测试与文档。

**本轮明确不交付（必须在模块文档「已知限制」中列出）：**

- 桌面 Rust/React 记忆视图（无 UI）；
- 受控 source-delete 与 security/cloud-change 服务路径（仅提供 outbox 事件约定，不声称闭环）；
- 历史行为回填（`backfill_status` 恒为 `none`，无回填功能）；
- 物理完整性校验的 hash 计算（`memory_verify` 只做存在性探测，不 hash 大对象）；
- 可中断/分片的长任务重建（重建有界执行，不宣称可暂停续跑）；
- P4 本地语义分类（intent 只来自显式入口或确定性映射）；
- 断点续传式导出/全清 CLI 交互（只提供受确认令牌保护的服务方法）。

## 2. 文件所有权（并行任务不得越界）

| 任务 | 允许修改 |
| --- | --- |
| S1 基础（已完成，主代理） | `storage/database.py`、`storage/__init__.py`、`domain/memory.py`、`domain/errors.py`、`memory/{__init__,settings,timezones,outbox,audit,permissions,suppression_key,entry_store,confirmations}.py`、`tests/test_memory_foundation.py`、`tests/test_memory_entry_store.py`、`pyproject.toml` |
| S2-A jobs v2 | `jobs/models.py`、`jobs/repository.py`、`jobs/queue.py`、`jobs/worker.py`、`jobs/__init__.py`、`tests/test_jobs_v2.py`、`api/application.py` 中 `list_jobs` 一处（`item_id` 可为空） |
| S2-B 组成 | `memory/composition.py`、`tests/test_memory_composition.py` |
| S2-C 完成度 | `memory/completeness.py`、`memory/integrity.py`、`tests/test_memory_completeness.py` |
| S2-D 条目/证据/遗忘/上下文 | `memory/entries.py`、`memory/evidence.py`、`memory/context.py`、`tests/test_memory_entries.py`、`tests/test_memory_context.py` |
| S2-E 事件与需求 | `memory/events.py`、`memory/demands.py`、`tests/test_memory_events.py`、`tests/test_memory_demands.py` |
| S2-F 快照与状态 | `memory/snapshots.py`、`memory/status.py`、`tests/test_memory_snapshots.py`、`tests/test_memory_status.py` |
| S3 门面与任务（主代理） | `memory/service.py`、`memory/jobs.py`、`memory/__init__.py` |
| S4 API/IPC | `api/application.py`、`api/serialization.py`、`ipc/protocol.py`、`ipc/application.py`、`tests/test_memory_api.py` |
| S5 CLI/MCP/Agent | `cli.py`、`mcp_server.py`、`agent/tools.py`、`agent/registry.py`（仅 memory 工具相关）、`tests/test_memory_cli.py`、`tests/test_memory_mcp.py` |
| S6 文档 | `docs/modules/memory.md`、`docs/modules/{storage,jobs,services-api,ipc-runtime,mcp,cli,agent}.md`、`docs/ipc-contract.md`、`README.md`、`docs/implementation-plan.md`、`docs/implementation-review-round7.md` |

禁止：`git commit/push`、修改他人文件、修改 `memory/__init__.py`（主代理整合）、真实用户数据目录（测试一律 `tmp_path`）、绕过应用服务直接写库（模块内部即服务层，允许参数化 SQL）。

## 3. 已完成的基础层（可直接使用）

### 3.1 表（`Database.transaction()` / `read()` / `snapshot_read()` 提供连接）

列名以 `src/infoworld/storage/database.py::_SCHEMA_V5_TABLES` 为准，要点：

- `memory_events(id, action_id UNIQUE, event_type, origin, intent, session_id, subject_type, subject_id, subject_json, subject_hash, burst_fingerprint, occurred_at, captured_at, is_counted, duplicate_of_event_id, promotion_eligible, security_level, cloud_policy, query_text, algorithm_version, created_at)`；CHECK：`origin='user_explicit'`、security 仅 `normal|private`、`query_text` 非空时必须 `private+local_only`、`is_counted=0` 必须有 `duplicate_of_event_id`。
- `memory_entries`：`EntrySnapshot.raw_fields()` 的键即列；`fields()` 给出可直接绑定的 SQL 值。
- `memory_entry_revisions(entry_id, revision, kind, status, origin, is_derived, title, content, intent, subject_json, security_level, cloud_policy, pinned, user_confirmed_at, confirmed_revision, confirmed_content_hash, confirmed_evidence_epoch, evidence_state, evidence_epoch, content_hash, actor, change_reason, created_at)`。
- `memory_evidence(id, entry_id, evidence_type, event_id, message_session_id, message_sequence, item_id, confirmation_revision, source_revision, source_hash, observed_at, created_at, security_level, cloud_policy)`；CHECK 要求恰好一种外部证据来源。
- `memory_demands(entry_id, window_days, raw_event_count, qualified_count, active_days, distinct_sessions, retained_window_first, retained_window_last, previous_qualified_count, delta, decayed_score, half_life_days, window_start, window_end, time_zone, as_of, observation_started_at, backfill_status, window_coverage, algorithm_version, event_watermark, settings_hash, updated_at)`；主键 `(entry_id, window_days)`，CHECK `window_days IN (7,30,90)`、`delta = qualified_count - previous_qualified_count`。
- `memory_snapshots(id, snapshot_kind, granularity, scope_json, scope_hash, period_start, period_end, as_of, time_zone, state, payload_json, algorithm_version, source_watermark, settings_hash, permission_epoch, audience, coverage_json, created_at, completed_at, stale_at)`；同键只有一行可 `ready`（部分唯一索引）。
- `memory_outbox`、`memory_checkpoints`、`memory_suppressions`、`memory_cursors`、`memory_confirmations`、`memory_audit`、`memory_integrity_checks` 列名见 DDL。
- `app_metadata` 键：`memory_settings`（`memory/settings.py`）、`memory_permission_epoch`、`memory_observation_started_at`（`memory/permissions.py`）。

### 3.2 工具

- `infoworld.domain.memory`：枚举、`canonical_json`、`sha256_hex`、`subject_json/subject_hash/normalize_subject_filters/derive_subject`、`classify_intent`、`entry_content_hash`、`encode_ref/decode_ref`、`coverage()`、算法版本常量（`COMPOSITION_ALGORITHM_VERSION` 等）。
- `infoworld.memory.settings`：`MemorySettings`（`settings_hash`、`with_patch`）、`load_memory_settings(conn)`、`save_memory_settings(conn, s)`、`merge_memory_settings`.
- `infoworld.memory.outbox.MemoryOutbox`：`ensure_checkpoints`、`append(...)->sequence|None`（幂等）、`pending`、`mark_processing`、`mark_done(..., projections=...)`（同事务推进 checkpoint）、`mark_failed`、`checkpoint`、`advance_checkpoint`、`lag`、`stats`、`prune_done`；投影名常量 `PROJECTION_DEMANDS/COMPOSITION/COMPLETENESS/ENTRIES/CONTEXT`。
- `infoworld.memory.audit`：`record_audit(conn, operation=..., actor=..., outcome=..., target_kind=..., target_id=..., details=...)`（只保留白名单字段）、`list_memory_audit`、`MEMORY_AUDIT_OPERATIONS`。
- `infoworld.memory.permissions`：`permission_epoch`、`bump_permission_epoch`、`observation_started_at`、`mark_observation_started`。
- `infoworld.memory.suppression_key`：`load_or_create_suppression_key(data_dir)`、`suppression_signature(...)`、`semantic_key_hash`、`compute_signature`、`create_suppression`、`delete_suppression`、`suppression_exists`。
- `infoworld.memory.entry_store.EntryStore`：`get/require/get_revision/create/update/confirm/reject/set_pinned/touch_statistics/delete/insert_revision`；`EntrySnapshot`（`to_dict()`、`raw_fields()`、`fields()`）；`confirmation_is_valid(entry)`；`SEMANTIC_FIELDS`。
- `infoworld.memory.confirmations.ConfirmationService`：`issue(conn, operation=..., target_kind=..., target_id=..., expected_revision=..., content_hash=..., audience=..., now=...)`、`consume(...)`、`prune_expired`；操作名常量 `CONFIRMATION_OPERATIONS`（`memory_forget`、`memory_rebuild`、`memory_clear_behavior_history`、`memory_clear_all`、`memory_release_suppression`）。
- `infoworld.memory.timezones`：`resolve_time_zone("system"|IANA)` → `MemoryTimeZone(name, zone)`、`window_bounds(as_of, days, tz)`、`previous_window_bounds`、`local_day`、`local_to_utc`、`active_day_count`。

## 4. 各模块接口（实现必须匹配，主代理据此集成）

### 4.1 `memory/composition.py`（S2-B）

```python
class CompositionService:
    def __init__(self, database: Database, *, settings_loader=load_memory_settings) -> None
    def totals(self, conn, *, as_of: datetime, time_zone: MemoryTimeZone, audience: str = "local", include_deleted: bool = False) -> dict
    def composition(self, conn, *, dimension: str, as_of: datetime, time_zone: MemoryTimeZone, from_time: datetime|None = None, to_time: datetime|None = None, audience: str = "local", include_deleted: bool = False) -> dict
    def overview(self, conn, *, as_of: datetime, time_zone: MemoryTimeZone, audience: str = "local") -> dict
```

返回（`composition`）：

```json
{
  "dimension": "tag",
  "buckets": [{"key": "work", "item_count": 2, "asset_count": 3,
    "inline_bytes": 0, "logical_bytes": 250, "managed_logical_bytes": 200,
    "referenced_bytes": 50, "managed_unique_bytes": 100,
    "additive": false, "additive_item_count": false,
    "not_applicable": []}],
  "totals": {"item_count": 2, "asset_count": 4, "inline_bytes": 20,
    "logical_bytes": 270, "managed_logical_bytes": 200,
    "referenced_bytes": 50, "managed_unique_bytes": 100,
    "additive": false, "not_applicable": []},
  "range": {"from": "...", "to": "..."},
  "as_of": "...", "time_zone": "Asia/Shanghai",
  "algorithm_version": "composition-v1", "settings_hash": "sha256:...",
  "audience": "local", "coverage": {"state": "full", "unknown_count": 0, "stale": false, "reasons": []},
  "additive": false
}
```

`overview` 返回 `{"totals": {...}, "by_primary_type": [...], "by_storage_mode": [...], "as_of", "time_zone", "algorithm_version", "settings_hash", "audience", "coverage"}`。

规则：默认 active（`deleted_at IS NULL`）且 `security_level IN ('normal','private')`，secret/未知在聚合前 fail closed；七种计量按设计 §6.2；多值维度（`tag/source_kind/source_app/storage_mode/mime_type`）桶默认 `additive=false`、`additive_item_count=false`；`source_kind/source_app` 的 asset/bytes 指标为 `null` + `not_applicable`；同 hash 不同 size → `managed_unique_bytes=null`、`coverage.state=partial`、reason `hash_size_conflict`；NULL/空串/未知枚举归 `unknown`；`created_month` 按请求时区分桶（UTC 转本地 `YYYY-MM`）；总计独立计算，不由桶求和；空库零值。

### 4.2 `memory/completeness.py` + `memory/integrity.py`（S2-C）

```python
class CompletenessService:
    def __init__(self, database: Database, *, settings_loader=load_memory_settings) -> None
    def completeness(self, conn, *, as_of: datetime, time_zone: MemoryTimeZone, audience: str = "local", expectation: str = "semantic", limit: int = 200, include_items: bool = True) -> dict

# memory/integrity.py
def record_check(conn, *, item_id, asset_id=None, result, checked_at, now=None) -> str
def latest_checks(conn, item_ids: Sequence[str]) -> dict[str, dict]   # item_id -> {"result","checked_at","asset_id"}
```

返回：

```json
{
  "units": {"succeeded": 7, "pending": 1, "failed": 0, "unsupported": 0,
            "unknown": 1, "not_applicable": 2},
  "applicable_count": 8, "known_success_rate": 0.875, "complete": false,
  "completion_state": "incomplete",           // 或 "not_applicable" / "complete"
  "complete_item_count": 2, "eligible_item_count": 3,
  "metadata_coverage": {"score": null, "applicable_required_fields": 0,
                        "present_required_fields": 0, "state": "no_schema"},
  "business_plan_completion": null, "expected_completion": null,
  "items": [{"item_id": "...", "primary_type": "note", "expectation": "semantic",
             "units": {"source_persisted": "succeeded", "canonical_text": "succeeded",
                       "classification": "succeeded", "fts": "succeeded",
                       "vector": "not_applicable"},
             "unit_details": {"source_persisted": {"record_exists": true,
                "availability_state": "succeeded", "checked_at": "...",
                "freshness": "fresh"}},
             "item_complete": true, "unknown_count": 0}],
  "as_of": "...", "time_zone": "...", "algorithm_version": "completeness-v1",
  "settings_hash": "sha256:...", "audience": "local",
  "coverage": {"state": "partial", "unknown_count": 1, "stale": false, "reasons": [{"code": "stale_check","count": 1}]}
}
```

规则（设计 §7.2–7.5）：

- 只映射 `items.current_revision`；capability 独立绑定版本，历史成功不得掩盖当前失败；
- 阶段状态固定六值；`cancelled` → `pending` + `blocked_reason=cancelled`；
- `vector` 依 `load_rag_settings(conn).embedding.enabled`（若该字段不存在则以 provider 是否可用/是否有活动向量代际判断，具体以代码为准并在文档写清）→ 禁用时 `not_applicable`；启用时必须覆盖当前 revision 的活动 chunks 才算 succeeded；
- `source_persisted` 用 `memory_integrity_checks` 最新记录：inline 直接 succeeded；managed/reference 无记录 → `unknown` + `freshness=never`；记录过期（超过 `integrity_check_max_age_days`）→ `unknown` + `stale_check`；`missing`/`hash_mismatch` → failed；
- 微聚合公式：`known_success_rate = succeeded / (succeeded+pending+failed+unsupported)`（分母为 0 时 `null`），`complete = applicable>0 and succeeded==applicable and unknown==0`，`completion_state` 三值；unknown 不进分母但令 `coverage.state=partial`；
- `metadata_coverage` 因尚无类型 Schema 返回 `score=null` + `state="no_schema"`（不得扣分、不得造假），`business_plan_completion`、`expected_completion` 均为 `null`；
- 不得同步 hash 100 GB 或探测路径；只读最近校验结果。

### 4.3 `memory/events.py` + `memory/demands.py`（S2-E）

```python
@dataclass(frozen=True, slots=True)
class EventRequest:
    action_id: str
    event_type: str
    session_id: str | None = None
    intent: str | None = None
    filters: Sequence[Mapping[str, str]] = ()
    query_text: str | None = None
    occurred_at: datetime | None = None           # 缺省 = now
    promotion_eligible: bool | None = None        # 缺省：open→False，其余→True
    security_level: str = "normal"
    cloud_policy: str = "local_only"

class MemoryEventService:
    def __init__(self, database: Database, data_dir: str | Path, *, outbox: MemoryOutbox | None = None) -> None
    def record(self, conn, request: EventRequest, *, settings: MemorySettings, now: datetime) -> dict | None
    def find_by_action(self, conn, action_id: str) -> dict | None
    def list_events(self, conn, *, intent=None, subject_hash=None, session_id=None, from_time=None, to_time=None, limit: int = 100) -> list[dict]
    def cleanup(self, conn, *, settings: MemorySettings, now: datetime) -> int
    def burst_fingerprint(self, *, event_type: str, intent: str, subject_json: str, query_text: str | None) -> str
```

`record` 返回不含 `query_text` 的事件 DTO（键：`event_id, action_id, event_type, intent, subject_type, subject_id, subject, session_id, occurred_at, is_counted, duplicate_of_event_id, promotion_eligible, security_level, cloud_policy, algorithm_version`）。规则：

- 学习关闭时返回 `None`（显式入口不得因此报错）；
- `action_id` 幂等：同 id 同规范化载荷返回原事件（不刷新计数/时间）；同 id 不同载荷 → `MemoryActionConflictError`；
- 60 秒突发：同 `session_id` + `event_type+intent+subject_hash+burst_fingerprint` 的后续事件写 `is_counted=0` + `duplicate_of_event_id`；`session_id` 为空只按 action_id 去重；
- `open` 固定 `promotion_eligible=0`；
- `query_text` 只在 `settings.store_query_text` 时落库，否则丢弃（不得写库、不得进 DTO/日志）；落库时强制 `private+local_only`；
- secret 安全级拒绝（`code="memory_invalid_query"`）；
- 同事务 `outbox.append(aggregate_type="memory_event", operation="recorded", watermark={"event_id":...,"occurred_at":...})`；
- 开启采集时 `mark_observation_started`；
- `cleanup` 删除超过 `event_retention_days` 的事件（级联 duplicate/evidence），返回删除数。

```python
class DemandProjector:
    def __init__(self, database: Database, *, settings_loader=load_memory_settings, outbox: MemoryOutbox | None = None) -> None
    def ensure_entry(self, conn, *, intent: str, subject_type: str, subject_id: str | None, subject_json: str, subject_hash: str, settings: MemorySettings, now: datetime) -> EntrySnapshot | None   # 命中 suppression → None
    def refresh_entry(self, conn, entry_id: str, *, settings: MemorySettings, now: datetime, time_zone: MemoryTimeZone | None = None) -> dict
    def refresh_all(self, conn, *, settings: MemorySettings, now: datetime, limit: int = 500) -> dict
    def list_demands(self, conn, *, settings: MemorySettings, now: datetime, windows: Sequence[int] = (7, 30, 90), limit: int = 50, status: str | None = None) -> dict
    def thresholds_met(self, window: dict, settings: MemorySettings) -> bool
```

- `ensure_entry`：按 `(kind='demand', intent, subject_hash)` 找现存条目；没有则用 `EntryStore.create` 建 `candidate`、`origin='rule'`、`is_derived=True`、`algorithm_version=DEMAND_ALGORITHM_VERSION`；命中 suppression（要按 `kind+intent+subject_json+semantic` 计算签名并 `suppression_exists`）返回 `None`；
- `refresh_entry`：按设计 §8.3 计算 7/30/90 三个窗口（`window_bounds`/`previous_window_bounds`、DST、`active_days`、`distinct_sessions`、`delta`、`decayed_score=Σ0.5**(age_days/half_life_days)`）；写 `memory_demands` 行（`settings_hash`、`algorithm_version=DEMAND_ALGORITHM_VERSION`、`event_watermark`、`observation_started_at`、`window_coverage`、`backfill_status='none'`）；更新条目 `last_activity_at`/`last_evidence_at`（`EntryStore.touch_statistics`）；阈值评估用 `settings.high_frequency`，状态转移按设计 §8.5（未确认 active 跌破→candidate；有效确认保持 active；非 pinned 未确认 90 天无活动→archived；pinned/有效确认 90 天无活动→保持 active 且 `activity_state=stale`；archived 新事件→candidate；rejected 不动；触发状态变化时通过 `EntryStore.update(..., reason="promotion"/"demote"/"archive", actor="rule")` 写语义修订）；返回该条目三窗口 DTO + `activity_state`；
- `list_demands`：按 `pinned/qualified_count/decayed_score` 稳定排序，带 `raw_event_count/qualified_count/active_days/distinct_sessions/previous_qualified_count/delta/decayed_score/window_start/window_end/time_zone/as_of/observation_started_at/backfill_status/window_coverage/algorithm_version/settings_hash` 与 `emerging`（candidate 且未达阈值）；
- `event_watermark` = 当前 `memory_events` 最大的 `created_at` 无关序号；使用 `memory_outbox` head sequence 或 `COUNT(*)`（固定为「事件行数水位」并在文档写明）。

### 4.4 `memory/entries.py` + `memory/evidence.py` + `memory/context.py`（S2-D）

```python
class EntryService:
    def __init__(self, database: Database, data_dir: str | Path, *, store: EntryStore | None = None, outbox: MemoryOutbox | None = None) -> None
    def create(self, conn, *, kind, title, content, intent=None, subject=(), status="candidate", origin="user", security_level="normal", cloud_policy="local_only", actor="user", now) -> dict
    def update(self, conn, *, entry_id, expected_revision, title=None, content=None, intent=None, subject=None, actor="user", now) -> dict
    def feedback(self, conn, *, entry_id, action, expected_revision, actor="user", now) -> dict
    def forget(self, conn, *, entry_id, expected_revision, actor="user", now, confirmation: Mapping[str, Any]) -> dict
    def find(self, conn, *, kind=None, status=None, origin=None, intent=None, query=None, subject=None, pinned=None, derived=None, limit=20, cursor=None, audience="local", settings, now) -> dict
    def read(self, conn, *, ref, offset=0, limit=2000, audience="local", settings, now) -> dict
    def evidence_payload(self, conn, entry_id) -> dict
    def link_evidence(self, conn, *, entry_id, evidence_type, event_id=None, item_id=None, message_session_id=None, message_sequence=None, source_revision=None, source_hash=None, confirmation_revision=None, observed_at=None, now) -> dict
    def recompute_evidence(self, conn, *, entry_id, settings, now) -> dict
```

`find` 返回 `{"entries": [...], "count": n, "limit": n, "cursor": "..."|None, "audience": "...", "coverage": {...}}`；`read` 返回 `{"ref": ..., "entry": {...}, "current": bool, "revision": n, "content": "...", "offset": n, "next_offset": n|None, "audience": ..., "coverage": {...}}`（按 Unicode code point 切分 `content`）。

规则：

- 外部不能伪造 `actor/origin/user_confirmed_at/confirmed_*`：这些字段只在服务端可信上下文写入；`upsert` 的调用方参数白名单见 §5；
- `feedback`：`confirm`（仅 `confirmed` 走 `EntryStore.confirm`）、`reject`、`pin`、`unpin`；都写语义修订与审计；`pin` 不改变 confirm 状态；
- 人工 upsert 命中 suppression → `MemorySuppressedError`（details 带 `suppression_id`）；
- 证据：`memory_evidence` 一行一种来源；链接时计算最严格 `security_level`（private>normal）与 `cloud_policy`（local_only>cloud_allowed）；来源 revision/hash 变化 → 证据 `source_changed`（`evidence_state='stale'`）+ 重算条目；
- `forget`：调用方先用 `ConfirmationService.consume(..., operation="memory_forget", target_kind="memory_entry", target_id=entry_id, expected_revision=...)`；事务内先 `create_suppression`（签名见 §3.2），再硬删条目（级联 revisions/evidence/demands），删关联 `memory_events`（`event_id` 来源证据的事件）与相关 pending outbox，失效相关游标与快照（`mark_stale`/删除对应聚合，标 partial），写 outbox + 审计；返回 `{"entry_id", "suppression_id", "forgotten_at", "deleted": {"revisions": n, "evidence": n, "events": n, "demands": n, "cursors": n, "snapshots": n}}`；**不得删除 items/sources/assets/documents/chunks/jobs/agent 表**；
- `find` 字面匹配大小写敏感、有界 `limit`（默认 20，最大 100）、固定排序 `pinned DESC, updated_at DESC, id DESC`；游标写 `memory_cursors`（`query_hash` + `up_to_sequence`/`snapshot_id` + `audience` + `settings_hash` + `permission_epoch`），查询/排序/audience/settings_hash/permission_epoch 变化 → `MemoryScopeChangedError`，过期/回收 → `MemoryCursorExpiredError`；游标允许其后新增资料不影响旧页；
- `read` 支持旧修订：`current=false`；ref 指向已遗忘 → `MemoryNotFoundError`；ref 解析用 `decode_ref`，`content_hash` 必须与库中修订一致，否则 `MemorySourceChangedError`（或 `MemoryInvalidRefError`，按实现择一并写文档）；
- 所有读取按**当前**证据权限重新鉴权（旧修订也一样）。

```python
class ContextBuilder:
    def __init__(self, settings_loader=load_memory_settings) -> None
    def build(self, conn, *, settings: MemorySettings, now: datetime, intent=None, subject=None, audience="local", max_entries=None, max_chars=None) -> dict
```

返回 `{"entries": [{"entry_id","kind","title","excerpt","revision","ref","pinned","user_confirmed"}], "total_chars": n, "max_entries": n, "max_chars": n, "truncated": bool, "audience": "...", "algorithm_version": "memory-context-v1", "coverage": {...}}`。规则见设计 §10.2：`status=active`；可信用户原创断言或有效确认；派生条目 `evidence_state=supported`；cloud 只允许 `cloud_policy=cloud_allowed`；无 suppression/reject/来源删除未复核；排序 `pinned/确认优先`再按证据新鲜度；最多 `max_context_entries` 条、总长 `max_context_chars` code point；候选、未确认模型偏好、原始行为日志不得注入；单条摘录必须截断（建议 280 code point 以内）。

### 4.5 `memory/snapshots.py` + `memory/status.py`（S2-F）

```python
class SnapshotStore:
    def __init__(self, database: Database, *, outbox: MemoryOutbox | None = None) -> None
    def begin(self, conn, *, kind, granularity, period_start, period_end, as_of, time_zone, scope, settings, audience="local", permission_epoch=0, source_watermark=None, algorithm_version, now) -> str
    def mark_ready(self, conn, snapshot_id, *, now) -> dict
    def mark_failed(self, conn, snapshot_id, *, error_code, now) -> dict
    def mark_stale(self, conn, *, scope_hash=None, kind=None, reason_code="invalidated", now) -> int
    def find_ready(self, conn, *, kind, granularity, scope_hash, audience, settings_hash, algorithm_version, permission_epoch, period_start=None, as_of=None, limit=1) -> dict | None
    def latest(self, conn, *, kind=None, limit=10) -> list[dict]
    def cleanup(self, conn, *, settings, now) -> int
    def build_overview_snapshot(self, conn, *, composition, completeness, demands, settings, now, granularity="day", time_zone=None, audience="local", permission_epoch=None, scope=None) -> dict

class MemoryStatusService:
    def __init__(self, database: Database, *, outbox: MemoryOutbox | None = None) -> None
    def status(self, conn, *, settings: MemorySettings, now) -> dict
```

- `begin` 插入 `building` 行；`build_overview_snapshot` 在一致读快照上取数据（调用方决定连接，服务内不得再开连接）；成功 `mark_ready`（单事务原子切换，部分唯一索引保证同键一条 ready），失败 `mark_failed` 并把上一 ready 标 `stale` + coverage partial；
- 期间新变更通过 `source_watermark`（`outbox_sequence` + `index_generation` + `embedding_generation`）记录；`find_ready` 只在 `settings_hash/permission_epoch/audience/algorithm_version` 全匹配时返回；
- `cleanup` 按 `daily_snapshot_retention_days`/`monthly_snapshot_retention_months` 删除过期快照，保留 suppressions；
- `status` 返回 `{"schema_version": 5, "settings": {...含 settings_hash}, "collection": {"enabled","store_query_text","observation_started_at","backfill_status"}, "outbox": {...stats}, "snapshots": {"latest": [...], "ready_count", "stale_count", "failed_count"}, "projections": {"demands": {"checkpoint", "lag"}, ...}, "jobs": {"memory_bootstrap": {...}, ...}, "integrity": {"items_checked", "items_stale", "max_age_days"}, "counts": {"entries","events","suppressions","demands"}, "algorithm_versions": {...}, "permission_epoch", "coverage": {...}}`；`jobs` 段从 `jobs` 表读 memory 任务（表不存在时返回空，不抛错）。

## 5. 固定 API / DTO 契约（S4、S5 与门面共同遵守）

`MemoryService`（`memory/service.py`，主代理实现）对外方法：

| 方法 | 参数（除 conn/now） | 说明 |
| --- | --- | --- |
| `settings()` | — | 返回 `memory_settings_payload` + `defaults` 标记 |
| `update_settings(patch, actor)` | patch | 合并校验、递增 revision、写审计 + outbox |
| `record_event(...)` | `action_id, event_type, intent=None, session_id=None, filters=None, query_text=None, occurred_at=None` | 关闭时返回 `None` |
| `overview(read_mode, audience, as_of=None)` | | `snapshot` 无 ready 快照时返回 `state="bootstrap"` + `coverage.partial`，**不切换** live |
| `composition(dimension, from_time=None, to_time=None, audience, include_deleted=False)` | | 实时计算 |
| `completeness(audience, expectation=None, include_items=True, limit=200)` | | 实时计算 |
| `demands(windows=None, limit=50, audience)` | | |
| `find(...)` | `kind,status,origin,intent,query,subject,pinned,derived,limit,cursor,audience` | |
| `read(ref, offset=0, limit=2000, audience)` | | |
| `status()` | — | |
| `upsert(kind,title,content,intent=None,subject=None,entry_id=None,expected_revision=None,actor)` | | 人工新建/修正 |
| `feedback(entry_id, action, expected_revision, actor)` | | |
| `request_confirmation(operation,target_id=None,expected_revision=None,audience)` | | 返回 token |
| `forget(entry_id, expected_revision, confirmation_token, actor)` | | |
| `rebuild(mode="current", include_forgotten=False, suppression_id=None, confirmation_token=None, actor)` | mode: `bootstrap|current|snapshots` | |
| `context(question=None, intent=None, subject=None, audience, max_entries=None, max_chars=None)` | | Agent 自动上下文 |
| `audit(limit=50, operation=None)` | | |
| `run_job(job, now)` | | 后台任务 |

IPC 方法名（蛇形，`ApplicationAPI` 同名方法 + `_PUBLIC_OPERATIONS` + `ipc/protocol.py::_APP_METHODS` + `RemoteApplicationAPI`）：

`memory_get_overview`、`memory_get_composition`、`memory_get_completeness`、`memory_list_demands`、`memory_find`、`memory_read`、`memory_upsert`、`memory_feedback`、`memory_forget`、`memory_rebuild`、`memory_status`、`get_memory_settings`、`update_memory_settings`、`memory_request_confirmation`、`memory_list_audit`。

参数白名单（IPC 层严格拒绝未知参数）：

- `memory_get_overview`: `read_mode, audience, as_of`
- `memory_get_composition`: `dimension, from_time, to_time, include_deleted, audience`
- `memory_get_completeness`: `expectation, include_items, limit, audience`
- `memory_list_demands`: `windows, limit, audience`
- `memory_find`: `kind, status, origin, intent, query, subject, pinned, derived, limit, cursor, audience`
- `memory_read`: `ref, offset, limit, audience`（`ref` 必填）
- `memory_upsert`: `kind, title, content, intent, subject, entry_id, expected_revision, actor`（`kind/title/content` 必填）
- `memory_feedback`: `entry_id, action, expected_revision`（必填）
- `memory_forget`: `entry_id, expected_revision, confirmation_token`（必填）
- `memory_rebuild`: `mode, include_forgotten, suppression_id, confirmation_token`
- `memory_status`、`get_memory_settings`: 无参数
- `update_memory_settings`: `settings`
- `memory_request_confirmation`: `operation, target_id, expected_revision`（`operation` 必填）
- `memory_list_audit`: `limit, operation`

错误码固定：`memory_not_found`、`memory_snapshot_not_found`、`memory_invalid_query`、`memory_invalid_ref`、`memory_cursor_expired`、`memory_scope_changed`、`memory_revision_conflict`、`memory_source_changed`、`memory_confirmation_required`、`memory_disabled`、`memory_suppressed`、`memory_action_conflict`、`memory_suppression_key_missing`。

采集点（`ApplicationAPI`，每处生成/透传 `action_id`，关闭时静默跳过）：`capture_text/capture_file/capture_url` → `capture`；`update_item` → `update`；`search/search_details/search_hybrid` → `search`；`ask` → `ask`；`agent_ask/agent_start` → `ask`（各仅一条顶层事件）；`get` → `open`（`promotion_eligible=false`）。内部工具调用、页面刷新、重试不记录。

## 6. 测试与验收

```powershell
.\.venv\Scripts\python.exe -m pytest -q tests\test_memory_composition.py
.\.venv\Scripts\python.exe -m pytest -q tests\test_memory_*.py tests\test_jobs_v2.py
.\.venv\Scripts\python.exe -m pytest -q          # 全量，必须全绿
```

每个任务必须自带测试，覆盖：空库/未知值、权限 fail-closed、事务回滚、幂等与重试、版本/代际匹配、DTO 字段与稳定错误码。测试一律使用 `tmp_path` 与 `Database(tmp_path / "db.sqlite")`，不得写真实数据目录。

## 7. 完成交付物（每个任务在回复中给出）

改动文件清单、关键决策、已跑命令与结果、未完成/未验证项、需写入模块文档的条目草稿（含「变更记录」一行）。

