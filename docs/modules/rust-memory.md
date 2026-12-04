# Rust 持久记忆（M6 `iw-memory`）

> 相关设计：[`../persistent-memory-design.md`](../persistent-memory-design.md)、[`../persistent-memory-implementation.md`](../persistent-memory-implementation.md)
> 覆盖代码：`crates/iw-memory/`
> 状态：**已交付（2026-11-29，M6 T0–T7 全部通过）**；M7 起 CLI/MCP 已接入，桌面仍无记忆视图。

## 职责与边界

`iw-memory` 负责持久记忆投影：设置/事件/需求/组成/完成度/条目/证据/遗忘/快照/上下文/维护任务。复用既有 13 张 memory 表和 jobs v2；core 负责组合，Agent 通过 MemoryReadPort 使用真实服务。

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

- `memory_settings` v1 默认关闭采集/query，保留期/阈值/上下文/完整性/时区字段与旧语义一致；load 损坏/未知版本回退安全默认，DB 错误透传。merge 白名单、revision+1/hash，组合 helper 同事务写审计、快照 stale、游标失效与 outbox，失败整体回滚。
- 时区 `system` 先环境再本地偏移，内置 EU/US/AU 规则与 Python 城市，未知/路径形态输入 memory_invalid_query且不回显；日历窗口左闭右开，DST 间隙前移/重叠较早，UTC 微秒↔RFC3339。
- 事件只记显式行为，关闭学习零写入且不建密钥；action_id 幂等/冲突，60 秒 HMAC 突发只折叠非空 session 的同类重复，无 session 不折叠。query 默认不落库/不返回，显式开启才存且强制 private+local_only；secret 拒绝，open 不晋升。
- 事件+outbox+首次观察水位同事务，outbox 幂等键、水位、状态/重试/checkpoint 与保留期清理复用现有表；不复制正文、不碰权威表。

## 不变量与安全约束

1. 默认不采集行为、不存 query；secret/未知策略 fail closed。
2. 记忆不复制正文、不删除权威数据；引用必须绑定 revision/content hash/算法版本。
3. 复用既有 schema/jobs，不新增迁移；jobs 不反依赖 memory，core 负责组合。
4. 令牌、秘密、路径和正文不得进入审计；一次性确认与重放拒绝不可削弱。

## 已知限制

设置/时区/事件/outbox、需求/组成/完成度、条目/遗忘/快照/上下文/维护与 core/Agent 接入均已交付。内置表外 IANA 名称需显式支持，不能静默 UTC；跨进程并发/性能与真实桌面未验证。

### 需求、计量与完成度

- 7/30/90 左闭右开窗口、活跃日/会话/衰减/delta 与 checkpoint；状态优先级 suppression/forget > reject > 有效确认 > 阈值 > 归档，pin 不越过拒绝。计数刷新不增语义 revision，确认/反馈/语义变化写完整修订。
- 组成七计量/九维，secret/deleted/未知策略聚合前排除；同 hash 跨 item 去重，异 size 使唯一字节 null+partial；unknown 是显式桶，不被当完成。
- 完成度 item×当前 revision×五能力，绑定任务/活动代际，unknown 不入分母、N/A 不进分母、取消不覆盖更晚成功；source_persisted 只读最新完整性结果，不同步 hash 大对象。

### 条目、遗忘、快照与上下文

- EntryStore 当前投影+完整修订同事务，确认绑定 revision/content hash/evidence epoch/未撤销；证据一行一来源、严格策略与 stale/secret/删除隔离，派生无证据归档、可信用户 note 可保留 missing。
- 一次性令牌只存哈希，绑定 operation/target/revision/hash/audience/action/epoch/scopes，事务消费，重放/过期/篡改失败；forget 先 HMAC suppression，再删派生条目/证据/关联事件并失效快照/游标，绝不删权威数据。
- `clear_behavior_history(token)`（T5.1）在同一事务里先消费 `memory_clear_behavior_history`/`memory_scope` 一次性令牌，再删全部 `memory_events`、全部派生需求（`kind='demand' AND is_derived=1`，revisions/evidence/滚动窗口按 forget 级联）、所有滚动窗口、**观测水位 `memory_observation_started_at`**（清除后不得再声称被抹掉的时段「已被观测」，下一条新事件重新起算）、失效 ready 快照/全部游标并把 demands checkpoint 推进到 outbox head；不写 suppression，用户手写 preference/note/非派生 demand 保留（只有派生条目会因失去证据被归档），下一次读取从空事件历史重算，新行为可重新推导需求；审计 details 只有 `events`/`derived_demands`/`kept_entries` 计数。
- 快照全键匹配、building→ready 原子切换，失败保旧 payload，无 ready 返回 bootstrap/partial不暗切 live；上下文 active/可信确认/证据/权限/相关/suppression 全满足，默认≤6条/2000字、摘录≤280。
- MemoryService 门面保持 audience/read_mode/事务；cloud 无授权即 memory_cloud_denied；MemoryReadPort 由 core 真实提供，记忆内容不进入 item/向量检索或历史。

### 维护与 core

- bootstrap/rebuild/verify/cleanup 实现 JobHandler，core 每 pass 与 parse/embed 同注册；verify 只做 managed exists/reference stat，不声称字节 hash，cleanup 不碰权威数据/Agent 历史，派生写前复核 running。
- core 显式入口在业务成功后 best-effort 记录固定事件，关闭学习零写入、不建密钥、不回溯；query 仅显式开启才落库且强制 private/local_only；记忆写/遗忘/反馈/确认/快照/维护均经服务。

## 测试

- 内联 **30**；foundation 17、events 15、demands 36、composition 18、completeness 28、entry_store 15、entries 10、forgetting 12、snapshots 14、context 4、status 8、jobs 10、service 12、clear_behavior 5。`iw-memory` 合计 **234 passed / 0 failed / 0 ignored**；全部核心记忆/遗忘/维护/门面测试通过。
- core 组合 `tests/memory.rs` **6** 加内联/Agent 回归；全仓门禁由主代理统一执行。
- 旧 Python `test_memory_*` 共 **226 个测试函数 / 226 passed**（M8 前基线），13 张 memory 表与正文不复制断言有覆盖；M7 已交付 CLI 10 个 memory 子命令与 MCP 4 个只读记忆工具，桌面仍无记忆视图。

## 变更记录

- 2026-12-04：T5.1 新增 `MemoryService::clear_behavior_history(&self, confirmation_token) -> Result<Value>`（`entries/clear.rs`）：消费一次性 `memory_clear_behavior_history`/`memory_scope` 令牌（空 token → `validation_error(field=confirmation_token)`，其余沿用确认错误码）后，同一事务删除全部行为事件与派生需求、按 forget 级联删 revisions/evidence/滚动窗口（不写 suppression）、失效 ready 快照/全部游标并推进 demands checkpoint，保留用户手写条目并重算失去事件证据的条目；返回 `{cleared:{events,derived_demands},kept_entries,occurred_at}`，审计 details 只有计数（`AUDIT_DETAIL_KEYS` 补 `events`/`derived_demands`/`kept_entries`）。**主代理审查补充**：清除时一并删除观测水位 `memory_observation_started_at`（否则被抹掉的时段仍会被报告为「已观测」），新增用例覆盖「清除后水位为空 → 下一条事件重新起算」。涉及 `crates/iw-memory/src/{entries/{mod,clear,audit},service}.rs`、`tests/clear_behavior.rs`；验证：`cargo test -p iw-memory` **235 passed / 0 failed / 0 ignored**（clear_behavior 6）、`cargo test -p iw-core --test memory` **6 passed**、`cargo test -p iw-cli` **67 passed**、clippy `-D warnings` 与 fmt 干净。

- 2026-12-02：架构优化 Phase 3：`lib.rs` 导出面收窄（`pub mod` 20→9、公开名字 286→138、文件 168→127 行）；保留 `iw-core`/`iw-agent`/`iw-cli` 与 `tests/**` 实际使用的集合，其余模块改 `pub(crate)`；7 个仍为 `pub` 的模块因内部 unused/dead_code 警告暂留。涉及 `crates/iw-memory/src/lib.rs`；验证：`cargo test -p iw-memory -p iw-core -p iw-agent` **583 passed**、workspace **1669 passed / 0 failed**。
- 2026-12-02：架构优化 Phase 2：`settings.rs`/`entries/audit.rs`/`events.rs`/`completeness.rs`/`service.rs` 的 app_metadata 读写统一到 `iw_storage::db::{read_metadata,write_metadata,storage_error}`，删除 8 处私有 `storage_error`；损坏设置仍静默降级默认，观测水位仍保留 `ON CONFLICT DO NOTHING`。涉及 `crates/iw-memory/src/**`；验证：`cargo test -p iw-memory` **229 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-12-01：架构优化 Phase 1：`demands.rs` 3093 行拆为 `demands/**`（dto/store/state_machine/event_scan/audit/service/tests），`entries.rs` 2149 行拆为 `entries/**`（command/query/confirmation/forget/cursor/audit）；`lib.rs` 公开导出未变，`forget` 仍在调用方同一事务内删除。涉及 `crates/iw-memory/src/{demands,entries}`；验证：`cargo test -p iw-memory` **229 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）。
- 2026-11-29：M8 T1 更新入口状态：CLI/MCP 已在 M7 接入，桌面仍无记忆视图；涉及 `docs/modules/rust-memory.md`；验证：全仓门禁见 round17。

- 2026-11-29：M6 T6/T7 交付 MemoryService、core/真实 MemoryReadPort、入口事件与维护 worker，并完成 13 表/遗忘/隐私/全量审计；验证：iw-memory **229 passed**、core **74 passed**、iw-agent **191 passed**、全仓 **1393 passed**，Python 记忆规格 **226 passed**，rustfmt/clippy 通过；真实 GUI/CLI/MCP 未验证。
- 2026-11-29：M6 T5 交付快照/上下文/状态/四 handler；验证：iw-memory **217 passed**、全仓唯一 **1369 passed**，无 ignore/allow。
- 2026-11-29：M6 T4 交付条目/证据/确认/遗忘/抑制与游标；验证：iw-memory **181 passed**、全仓唯一 **1333 passed**。
- 2026-11-29：M6 T3 交付组成七计量/九维与 item×五能力完成度、完整性观测读写辅助；验证：iw-memory **135 passed**、全仓唯一 **1283 passed**。
- 2026-11-29：M6 T2 交付需求投影与状态机；验证：iw-memory **83 passed**、全仓 **1231 passed**，core 未接。
- 2026-11-29：M6 T1 交付设置/时区/事件/outbox；主代理修复时区错误回显路径形态输入并补回归。验证：iw-memory **43 passed**、全仓 **1195 passed**，rustfmt/clippy 通过；需求/core 未交付。
- 2026-11-29：M6 T0 建立 crate 与公共值对象骨架，含 `iwmem1.`/subject/算法版本/隐私契约；验证：`scripts\check.cmd -Package iw-memory` → **3 passed**，全仓 **1159 passed**；数据库与 core 集成未交付。
