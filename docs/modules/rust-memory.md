# Rust 持久记忆（M6 `inflow-memory`）

> 覆盖代码：`crates/inflow-memory/`
> 状态：**已交付（2026-11-29，M6 T0–T7 全部通过）**；M7 起 CLI/MCP 已接入，桌面仍无记忆视图。

## 职责与边界

`inflow-memory` 负责持久记忆投影：设置/事件/需求/组成/完成度/条目/证据/遗忘/快照/上下文/维护任务。复用既有 13 张 memory 表和 jobs v2；core 负责组合，Agent 通过 MemoryReadPort 使用真实服务。

## 关键文件

| 路径 | 当前作用 |
| --- | --- |
| `src/contracts.rs` | 记忆枚举、`iwmem1.` 引用、subject/哈希、算法版本与公共上限 |
| `src/lib.rs` | crate 公开出口 |
| `src/settings.rs` | memory_settings v1、白名单合并、settings hash 与组合失效事务 |
| `src/timezones.rs` | system/内置规则时区、UTC 微秒、左闭右开日历窗口与 DST |
| `src/events.rs` | 显式行为事件、幂等/冲突、HMAC 突发折叠、query 隐私与保留期 |
| `src/outbox.rs` | 同事务 outbox、逐投影 checkpoint、重试与裁剪 |
| `src/demands/**` | 7/30/90 需求窗口：`dto`、`store`、`state_machine`、`event_scan`、`audit`、`service` |
| `src/entries/**` | 条目服务：`command`（CRUD/反馈/证据）、`query`（find/read/授权）、`confirmation`、`forget`（跨表事务）、`cursor`、`audit` |
| `src/session_preferences.rs` | 会话后候选偏好（T5.3b）：标签合并/排序、确定模板、抑制判重、message 证据与候选条目 |
| `src/composition.rs` | 七计量/九维、桶/N/A、hash 冲突与覆盖 |
| `src/completeness.rs` | item×五能力、当前 revision/代际、unknown/N/A 与完整性观测 |
| `src/entry_store.rs` | 当前投影+完整语义修订与确认绑定 |
| `src/evidence.rs` | 证据严格策略、来源变化/失效与 secret 隔离 |
| `src/confirmations.rs` | 一次性目标绑定令牌、哈希存储与事务内消费 |
| `src/suppression.rs` | HMAC 抑制、fail-closed 检查与定向解除 |
| `src/snapshots.rs` | building→ready 原子切换、失败保留与保留期 |
| `src/context.rs` | 有界、权限/证据/抑制过滤的自动上下文 |
| `src/status.rs` | 设置/水位/任务/完整性/审计诊断聚合 |
| `src/jobs.rs` | bootstrap/rebuild/verify/cleanup 真实维护 handler |
| `src/service.rs` | MemoryService 唯一门面、事务/audience/snapshot 语义 |

## 当前实现

T0 仅交付隐私安全的公共值对象与纯函数：规范化 subject、canonical JSON/SHA-256、语义内容哈希、事件意图映射、`iwmem1.` 编码/解码与完整校验；记忆枚举保留旧 wire 值。

### 设置、时区、事件与 outbox

- `memory_settings` v1 默认**开启行为采集**（`demand_collection_enabled = true`，产品决策 3）且**不存 query 文本**（`store_query_text = false`，只留规范化哈希）；保留期/阈值/上下文/完整性/时区字段与旧语义一致；load 损坏/未知版本回退安全默认，DB 错误透传。**从持久化 map 读取时缺省 `demand_collection_enabled` 键也回退为 `true`，显式存过 `false` 的库保持关闭**。关闭方式：CLI `inflow memory update-settings --disable-collection`，core `update_memory_settings({"demand_collection_enabled": false})`（也可用 `MemorySettings` 构造时置 `false`）。merge 白名单、revision+1/hash，组合 helper 同事务写审计、快照 stale、游标失效与 outbox，失败整体回滚。
- 时区 `system` 先环境再本地偏移，内置 EU/US/AU 规则与 Python 城市，未知/路径形态输入 memory_invalid_query且不回显；日历窗口左闭右开，DST 间隙前移/重叠较早，UTC 微秒↔RFC3339。
- 事件只记显式行为；默认开启，用户关闭学习后零写入且不建密钥；action_id 幂等/冲突，60 秒 HMAC 突发只折叠非空 session 的同类重复，无 session 不折叠。query 文本默认不落库/不返回（只留规范化哈希），显式开启 `store_query_text` 才存且强制 private+local_only；secret 拒绝，open 不晋升。
- 事件+outbox+首次观察水位同事务，outbox 幂等键、水位、状态/重试/checkpoint 与保留期清理复用现有表；不复制正文、不碰权威表。

### 会话后候选偏好（T5.3b，默认关闭）

- `memory_settings.session_preference_candidates` 默认 `false`；与既有两个布尔键一样进 merge 白名单、payload 与 `memory_status.settings`，版本号保持 1。开/关转移各写一条审计（`session_preference_candidates_enabled` / `_disabled`），不改变 `store_query_text` / `demand_collection_enabled` 语义。
- `MemoryService::propose_session_preferences(&SessionPreferenceRequest) -> SessionPreferenceOutcome` 单事务执行：关闭 → `skipped_reason="disabled"` 零写入；`turns < 2` → `"insufficient_turns"` 零写入；记忆层自查该会话最新一条 user 消息的 `MAX(sequence)`，没有 user 消息 → `"no_session_message"` 零写入（序号空洞不会让事务失败）；label 仅接受 `category`/`tag`、按 item 去重后至少 2 个引用、按 `item_ids.len() DESC, subject_type ASC, value ASC` 取 `min(max_candidates, 3)`。
- 模板纯拼接：title `会话偏好候选：{type}={value}`（≤120 字）、content `该会话中 {turns} 次提问的答案集中在 {type}={value}（{n} 条条目）。`（≤300 字），不含查询文本、模型回答、条目标题/正文。
- **判重与遗忘都按「标签」而不是模板文本**：已有条目查询 `kind='preference' AND intent IS NULL AND origin='rule' AND is_derived=1 AND subject_json=?`（绝不匹配 user / agent 条目）；命中任何 status（candidate / active / rejected）都只补一条 `message` 证据（`message_session_id` + 真实最新 user `sequence`，`EntryService::link_evidence`，重复调用 `created == false`），不新建、不改 title/content、不 bump revision、不清确认，entry_id 记入 `refreshed`；该条目已有 `>= 20` 条证据时跳过补链（防膨胀）但仍记入 `refreshed`。没有则新建 `kind=preference / status=candidate / origin=rule / is_derived=true / normal / local_only / intent=None / evidence_state=missing`，再链接证据（`link_evidence` 内部 `recompute_evidence` → `supported`），写 outbox 与审计 `session_preference_candidate`（details 仅 `subject_type`/`subject_value`/`turns`/`item_count`），记入 `created`。
- 遗忘按标签生效：`forget` 一条会话候选（`Preference + Rule + derived + intent=None`）时，除既有 title/content 签名外再写一条标签级签名（`signature_with_key(key, Preference, None, subject_json, "session-preference-label\n{subject_json}", VERSION)`，`suppression_ids` 两行、`suppression_id` 仍是既有行）；提案路径只查 `SuppressionStore::check_session_label_identity`，命中即跳过该 label，换 turns / 条目数也不会复活。表空时短路、不建密钥；`verify_stored_suppressions` 只看 key_id/algorithm_version，新行同一把密钥、同一版本，仍能验过。
- `EntryService::create` 扩出受限 `rule` 分支：仅允许 `Preference + Candidate`，强制 `is_derived=true`、`normal`、`local_only`；其他 rule 组合 → `memory_invalid_query(field=kind)`，parser/model/system 仍 `field=origin`。既有 user / agent 路径逐字不变。
- 候选在用户 `memory_feedback(confirm)` 前不进入 `memory_context` / brief（依赖既有 `context.rs` 规则，未改动）；confirm 后、证据 `supported` 时按 local 注入。重复 proposals 幂等：同 session 同参数 = 1 条目 + 1 证据。

## 不变量与安全约束

1. 默认采集行为但**不存 query 文本**；设置可关，关闭后零写入且不建密钥；secret/未知策略 fail closed。会话后候选偏好默认关闭，开启时也只产出 `candidate`（rule/derived），证据来自 message 且用户 confirm 前不进入上下文/摘要。
2. 记忆不复制正文、不删除权威数据；引用必须绑定 revision/content hash/算法版本。
3. 复用既有 schema/jobs，不新增迁移；jobs 不反依赖 memory，core 负责组合。
4. 令牌、秘密、路径和正文不得进入审计；一次性确认与重放拒绝不可削弱。

## 已知限制

设置/时区/事件/outbox、需求/组成/完成度、条目/遗忘/快照/上下文/维护与 core/Agent 接入均已交付。内置表外 IANA 名称需显式支持，不能静默 UTC；跨进程并发/性能与真实桌面未验证。会话后候选偏好的标签级抑制只在遗忘「会话候选」（`Preference + Rule + derived + intent=None`）时写入，用户手写的 preference 遗忘后不会抑制同名派生标签（按契约，只有候选才有标签级身份）；标签级签名与既有 title/content 签名各自独立解除。

### 需求、计量与完成度

- 7/30/90 左闭右开窗口、活跃日/会话/衰减/delta 与 checkpoint；状态优先级 suppression/forget > reject > 有效确认 > 阈值 > 归档，pin 不越过拒绝。计数刷新不增语义 revision，确认/反馈/语义变化写完整修订。
- 组成七计量/九维，secret/deleted/未知策略聚合前排除；同 hash 跨 item 去重，异 size 使唯一字节 null+partial；unknown 是显式桶，不被当完成。
- 完成度 item×当前 revision×五能力，绑定任务/活动代际，unknown 不入分母、N/A 不进分母、取消不覆盖更晚成功；source_persisted 只读最新完整性结果，不同步 hash 大对象。

### 条目、遗忘、快照与上下文

- EntryStore 当前投影+完整修订同事务，确认绑定 revision/content hash/evidence epoch/未撤销；证据一行一来源、严格策略与 stale/secret/删除隔离，派生无证据归档、可信用户 note 可保留 missing。
- 条目创建（T5.2）：`EntryService::create` 接受 `origin = user | agent`，其余 origin（rule / parser / model / system）仍报 `memory_invalid_query(field=origin)`。agent 条目被强制为 `status = candidate`、`is_derived = false`、`security_level = normal`、`cloud_policy = local_only`，且 kind 只允许 `preference` / `note`（`kind = demand` → `memory_invalid_query(field=kind)`），`actor` 记调用方给的字符串（agent 路径为 `"agent"`），因此未确认前不会进入 `memory_context`（`context.rs` 的 `trusted_original` 要求 `origin == user && kind == note`）；用户路径逐字不变（Note 仍可 Active）。
- `MemoryService::upsert_agent(&MemoryUpsertRequest)`（T5.2）：只创建、不接受已有条目（`entry_id` → `memory_invalid_query(field=entry_id)`，`expected_revision` 忽略）；标题/内容规范化、suppression 检查、outbox、审计（`entry_create`，actor `agent`）与 rebuild job 复用 `upsert` 的路径。既有 `feedback(entry_id, action, expected_revision, actor)` 复用，`reject` / `unpin` 由 core 门面按 agent 身份拦下。
- 一次性令牌只存哈希，绑定 operation/target/revision/hash/audience/action/epoch/scopes，事务消费，重放/过期/篡改失败；forget 先 HMAC suppression，再删派生条目/证据/关联事件并失效快照/游标，绝不删权威数据。
- `clear_behavior_history(token)`（T5.1）在同一事务里先消费 `memory_clear_behavior_history`/`memory_scope` 一次性令牌，再删全部 `memory_events`、全部派生需求（`kind='demand' AND is_derived=1`，revisions/evidence/滚动窗口按 forget 级联）、所有滚动窗口、**观测水位 `memory_observation_started_at`**（清除后不得再声称被抹掉的时段「已被观测」，下一条新事件重新起算）、失效 ready 快照/全部游标并把 demands checkpoint 推进到 outbox head；不写 suppression，用户手写 preference/note/非派生 demand 保留（只有派生条目会因失去证据被归档），下一次读取从空事件历史重算，新行为可重新推导需求；审计 details 只有 `events`/`derived_demands`/`kept_entries` 计数。
- 快照全键匹配、building→ready 原子切换，失败保旧 payload，无 ready 返回 bootstrap/partial不暗切 live；上下文 active/可信确认/证据/权限/相关/suppression 全满足，默认≤6条/2000字、摘录≤280。
- MemoryService 门面保持 audience/read_mode/事务；cloud 无授权即 memory_cloud_denied；MemoryReadPort 由 core 真实提供，记忆内容不进入 item/向量检索或历史。

### 维护与 core

- bootstrap/rebuild/verify/cleanup 实现 JobHandler，core 每 pass 与 parse/embed 同注册；verify 只做 managed exists/reference stat，不声称字节 hash，cleanup 不碰权威数据/Agent 历史，派生写前复核 running。
- core 显式入口在业务成功后 best-effort 记录固定事件；用户关闭学习时零写入、不建密钥、不回溯；query 仅显式开启才落库且强制 private/local_only；记忆写/遗忘/反馈/确认/快照/维护均经服务。

## 测试

- 内联 **30**；foundation 18、events 15、demands 36、composition 18、completeness 28、entry_store 15、entries 12、forgetting 12、snapshots 14、context 4、status 8、jobs 10、service 13、session_preferences 18、clear_behavior 6。`inflow-memory` 合计 **257 passed / 0 failed / 0 ignored**；全部核心记忆/遗忘/维护/门面测试通过。
- core 组合 `tests/memory.rs` **11**（含 agent 写入门面与 T5.3b 四条）加内联/Agent 回归；全仓门禁由主代理统一执行。
- 旧 Python `test_memory_*` 共 **226 个测试函数 / 226 passed**（M8 前基线），13 张 memory 表与正文不复制断言有覆盖；M7 已交付 CLI 10 个 memory 子命令与 MCP 4 个只读记忆工具，桌面仍无记忆视图。

## 变更记录

- 2026-12-16（多语言支持 Phase 4 — 会话偏好候选模板双语化）：`session_preferences.rs` 的 `propose_session_preferences_in` 增加 `locale: Locale` 参数（`ZhCn` 保持 `会话偏好候选：...` 原文，`En` 输出 `Session preference candidate: ...` 与英文摘要模板，仍保持按标签 `subject_json` 判重且不含查询正文）；`service.rs` 新增 `MemoryService::propose_session_preferences_for_locale`，保留 `propose_session_preferences` 默认 `Locale::ZhCn` 兼容签名。涉及 `crates/inflow-memory/src/{session_preferences,service}.rs`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-memory --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-memory --locked` **17 suites / 257 passed / 0 failed**。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-memory` 改为 `inflow-memory`（包名、lib 名 `inflow_memory`、目录名与全部引用）。涉及 `crates/inflow-memory/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-04：T5.3b 会话后候选偏好（默认关闭）。`memory_settings` 新增 `session_preference_candidates: bool`（默认 `false`，版本仍 1，进 merge 白名单/payload/`memory_status.settings`，开/关各写审计）；新增 `crates/inflow-memory/src/session_preferences.rs`（`SessionLabel` / `SessionPreferenceRequest` / `SessionPreferenceOutcome` 与 `propose_session_preferences_in`）与 `MemoryService::propose_session_preferences`：关闭与 `turns < 2` 零写入，无 user 消息 → `no_session_message` 零写入（证据序号由记忆层查 `MAX(sequence)`，不因空洞失败），label 过滤/排序/上限 3，**按标签判重**（`origin='rule' AND is_derived=1 AND subject_json=?`，绝不匹配 user/agent），命中任何 status 只补 message 证据（≤20 条、不改语义/不 bump revision/不清确认），遗忘按**标签级签名**跳过（`write_forget` 对会话候选追加第二行、`check_session_label_identity` 查它），新建候选为 `preference/candidate/rule/derived/normal/local_only` 并链证据，审计 `session_preference_candidate` 仅含 `subject_type`/`subject_value`/`turns`/`item_count`。`EntryService::create` 仅对 `Preference + Candidate` 放行 `origin = rule`（强制 derived/normal/local_only），user/agent 路径不变；`AUDIT_DETAIL_KEYS` 补 `subject_type`/`subject_value`/`turns`，`MEMORY_AUDIT_OPERATIONS` 补 3 个操作。新增 `tests/session_preferences.rs` 18 项（关闭零写入含不建密钥、turns/no_session_message、label 过滤/排序/上限、模板不含查询文本、幂等、按标签刷新与第二会话刷新（confirm 后不 bump/不清确认）、user/agent 同 subject 不被匹配、rejected 只补证据、忘记候选后换 counts 不复活、证据 20 条上限、审计脱敏、rule 分支限制）；`tests/entries.rs` 原「rule 一律拒绝」断言按契约改为「rule + note → field=kind、system/model 仍 field=origin」（未放宽其它断言）。验证：`cargo test -p inflow-memory` **257 passed / 0 failed / 0 ignored**（17 suites，新增 session_preferences 18）、`cargo test -p inflow-core` **272 passed / 4 ignored**、`cargo test -p inflow-agent` **234 passed**、`cargo test -p inflow-cli` **67 passed**、clippy `-D warnings` 与 `cargo fmt --all -- --check` 干净。

- 2026-12-04：T5.2 允许 agent 写入候选条目。`EntryService::create` 接受 `origin = agent`（其余非 user origin 仍拒绝），agent 条目强制 `candidate` / `normal` / `local_only` / `is_derived = false`，kind 仅 `preference` / `note`（`memory_invalid_query(field=kind)`），`NewEntry.origin` 改为透传 `request.origin`；新增 `MemoryService::upsert_agent`（只创建、`entry_id` 报 `memory_invalid_query(field=entry_id)`、`expected_revision` 忽略，复用规范化 / suppression / outbox / 审计 / rebuild job）。用户路径逐字未变。涉及 `crates/inflow-memory/src/{entries/command.rs,service.rs}`、`tests/{entries,service}.rs`；验证：`cargo test -p inflow-memory` **239 passed / 0 failed / 0 ignored**（entries 12、service 13）、clippy `-D warnings` 与 `cargo fmt --all -- --check` 干净。
  - 未在本次边界内：`crates/inflow-memory/src/entries/mod.rs` 顶部模块注释仍写「`origin` is always `user`」，需要主代理补一行说明（该文件不在本任务可写范围）。

- 2026-12-04：T5.1b 落实产品决策 3：`MemorySettings::default()` 的 `demand_collection_enabled` 由 `false` 改为 `true`（`store_query_text` 仍 `false`），`from_value` 缺省该键时的回退值同步改为 `true`（显式存过 `false` 的库保持关闭）；`apply_memory_settings_update` 的开/关转移语义、审计与 `settings_revision` 递增未变，`service.rs` 文档注释改为「默认开启」并写明关闭方式。测试按新默认修正：`foundation`/`status`/`service`/`inflow-core tests/memory.rs` 里断言「默认 false」的改为断言 `true`；需要「采集关闭」隔离的用例（`demands::disabled_collection_produces_no_events_or_demands`、`events` 的 `disabled()` fixture、`service::behaviour_events_are_gated_idempotent_and_query_private`、`inflow-core::entry_points_record_one_event_each_only_after_opt_in`、`foundation::settings_update_invalidates_derivations_in_one_transaction`）改为显式关闭/显式落一份 `demand_collection_enabled=false` 的库，其余断言原样保留（T3.3 零泄漏、T3.4 零写入未改动即通过）。涉及 `crates/inflow-memory/src/{settings,service}.rs`、`crates/inflow-memory/tests/{foundation,status,service,events,demands}.rs`、`crates/inflow-core/tests/memory.rs`、`docs/modules/rust-memory.md`；验证见回报。

- 2026-12-04：T5.1 新增 `MemoryService::clear_behavior_history(&self, confirmation_token) -> Result<Value>`（`entries/clear.rs`）：消费一次性 `memory_clear_behavior_history`/`memory_scope` 令牌（空 token → `validation_error(field=confirmation_token)`，其余沿用确认错误码）后，同一事务删除全部行为事件与派生需求、按 forget 级联删 revisions/evidence/滚动窗口（不写 suppression）、失效 ready 快照/全部游标并推进 demands checkpoint，保留用户手写条目并重算失去事件证据的条目；返回 `{cleared:{events,derived_demands},kept_entries,occurred_at}`，审计 details 只有计数（`AUDIT_DETAIL_KEYS` 补 `events`/`derived_demands`/`kept_entries`）。**主代理审查补充**：清除时一并删除观测水位 `memory_observation_started_at`（否则被抹掉的时段仍会被报告为「已观测」），新增用例覆盖「清除后水位为空 → 下一条事件重新起算」。涉及 `crates/inflow-memory/src/{entries/{mod,clear,audit},service}.rs`、`tests/clear_behavior.rs`；验证：`cargo test -p inflow-memory` **235 passed / 0 failed / 0 ignored**（clear_behavior 6）、`cargo test -p inflow-core --test memory` **6 passed**、`cargo test -p inflow-cli` **67 passed**、clippy `-D warnings` 与 fmt 干净。

- 2026-12-02：架构优化 Phase 3：`lib.rs` 导出面收窄（`pub mod` 20→9、公开名字 286→138、文件 168→127 行）；保留 `inflow-core`/`inflow-agent`/`inflow-cli` 与 `tests/**` 实际使用的集合，其余模块改 `pub(crate)`；7 个仍为 `pub` 的模块因内部 unused/dead_code 警告暂留。涉及 `crates/inflow-memory/src/lib.rs`；验证：`cargo test -p inflow-memory -p inflow-core -p inflow-agent` **583 passed**、workspace **1669 passed / 0 failed**。
- 2026-12-02：架构优化 Phase 2：`settings.rs`/`entries/audit.rs`/`events.rs`/`completeness.rs`/`service.rs` 的 app_metadata 读写统一到 `inflow_storage::db::{read_metadata,write_metadata,storage_error}`，删除 8 处私有 `storage_error`；损坏设置仍静默降级默认，观测水位仍保留 `ON CONFLICT DO NOTHING`。涉及 `crates/inflow-memory/src/**`；验证：`cargo test -p inflow-memory` **229 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-12-01：架构优化 Phase 1：`demands.rs` 3093 行拆为 `demands/**`（dto/store/state_machine/event_scan/audit/service/tests），`entries.rs` 2149 行拆为 `entries/**`（command/query/confirmation/forget/cursor/audit）；`lib.rs` 公开导出未变，`forget` 仍在调用方同一事务内删除。涉及 `crates/inflow-memory/src/{demands,entries}`；验证：`cargo test -p inflow-memory` **229 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）。
- 2026-11-29：M8 T1 更新入口状态：CLI/MCP 已在 M7 接入，桌面仍无记忆视图；涉及 `docs/modules/rust-memory.md`；验证：全仓门禁见 round17。

- 2026-11-29：M6 T6/T7 交付 MemoryService、core/真实 MemoryReadPort、入口事件与维护 worker，并完成 13 表/遗忘/隐私/全量审计；验证：inflow-memory **229 passed**、core **74 passed**、inflow-agent **191 passed**、全仓 **1393 passed**，Python 记忆规格 **226 passed**，rustfmt/clippy 通过；真实 GUI/CLI/MCP 未验证。
- 2026-11-29：M6 T5 交付快照/上下文/状态/四 handler；验证：inflow-memory **217 passed**、全仓唯一 **1369 passed**，无 ignore/allow。
- 2026-11-29：M6 T4 交付条目/证据/确认/遗忘/抑制与游标；验证：inflow-memory **181 passed**、全仓唯一 **1333 passed**。
- 2026-11-29：M6 T3 交付组成七计量/九维与 item×五能力完成度、完整性观测读写辅助；验证：inflow-memory **135 passed**、全仓唯一 **1283 passed**。
- 2026-11-29：M6 T2 交付需求投影与状态机；验证：inflow-memory **83 passed**、全仓 **1231 passed**，core 未接。
- 2026-11-29：M6 T1 交付设置/时区/事件/outbox；主代理修复时区错误回显路径形态输入并补回归。验证：inflow-memory **43 passed**、全仓 **1195 passed**，rustfmt/clippy 通过；需求/core 未交付。
- 2026-11-29：M6 T0 建立 crate 与公共值对象骨架，含 `iwmem1.`/subject/算法版本/隐私契约；验证：`scripts\check.cmd -Package inflow-memory` → **3 passed**，全仓 **1159 passed**；数据库与 core 集成未交付。
