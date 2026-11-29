# 第十五轮审查记录：Rust 重写 M6（持久记忆）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §8 M6、§9；[`persistent-memory-design.md`](persistent-memory-design.md)；[`persistent-memory-implementation.md`](persistent-memory-implementation.md)
> 基线：M5 已交付，workspace **1156 passed / 0 failed / 0 ignored**，Python **1162 passed**，桌面 Rust **59 passed / 1 ignored**，前端 **86 passed**。
> 状态：**已交付（M6 T0–T7 全部通过，2026-11-29）；下一步 M7**
> 模型：实现子代理使用官方 `deepseek-account/deepseek-flash`；每批主代理审查真实 diff 并亲跑验收。

## 1. 目标与边界

交付 `crates/iw-memory`：设置与隐私、显式行为事件、7 种计量/维度桶、item×五能力完成度、7/30/90 天需求、条目/语义修订/证据、确认/遗忘/抑制、快照/outbox/完整性、自动上下文、四个维护 handler 与 core/Agent 接入。

- 复用现有 schema 的 13 张 `memory_*` 表、jobs v2、agent 表与 DPAPI；不新增 schema，不复制正文到记忆表，不删除权威 items/sources/assets/documents/chunks/jobs/Agent 历史。
- `iw-memory → iw-domain/iw-storage/iw-jobs`；core 负责装配；jobs 不反依赖 memory。Agent 的 MemoryReadPort 由 core 提供真实实现，禁止假记忆。
- 默认 `collection_enabled=false`、`store_query_text=false`；关闭学习零写入，不回溯历史，不存 query。secret/未知安全值在聚合/学习/索引/上下文之前 fail closed。
- 秘密/路径/query/标题/正文/ref/preview 不进审计；一次性确认令牌只存哈希、绑定目标/修订/内容哈希/受众并事务内消费，重放失败。
- 记忆服务保持 snapshot/live 语义：snapshot 无 ready 快照只返回 bootstrap/partial，不暗中切 live；实时读使用一致快照。

## 2. T0 冻结公共契约（主代理）

### 2.1 基础类型、设置与隐私

- `MemoryAudience = local|cloud`；cloud 需要受信路由授权，公共调用默认 local，未知策略 fail closed。`iwmem1.<base64url>` 绑定 entry/revision/content hash/算法版本；引用校验/旧 revision/篡改/遗忘语义保持。
- `MemorySettings` version 1 保留旧字段与默认：collection_enabled=false、store_query_text=false、事件 180 天、日快照 90 天、月快照 12 月、半衰期 30 天、30 日阈值 5 次/3 活跃日/3 会话、上下文 6 条/2000 字、完整性 7 天、time_zone=system；合并白名单、settings_revision/hash、损坏回退。
- 时间使用 UTC 微秒；时区/日历窗口支持 system/IANA 与内置规则，左闭右开、DST 间隙/重叠稳定，未知时区不静默当 UTC。
- 事件/需求/条目/证据/快照/游标/确认/审计的 DTO 保留 Python 字段；稳定 `memory_*` 错误码复用 domain，不新增未经审查的码。

### 2.2 事件、需求与条目

- `EventRequest` 固定 origin=user_explicit；action_id 幂等/冲突；60 秒突发折叠；query_text 只在显式 store_query_text 且 private+local_only 时落库且 DTO 永不返回；open 不晋升。写入与 outbox 同事务。
- 7/30/90 窗口 raw/qualified/active_days/sessions/previous/delta/decayed_score/watermark/coverage；状态优先级 forget/suppression > reject > 有效确认 > 阈值 > 90 天归档；pin 只影响排序/保留；计数刷新不增语义 revision。
- 条目 create/confirm/reject/pin/unpin/correct/自动晋升归档的当前投影+完整修订同事务；确认绑定 revision/content_hash/evidence_epoch；语义变化清旧确认；可信用户 note 与派生 demand/preference 的 active 规则保持。
- 证据一行一种来源，必须 source_revision/source_hash，取条目与来源最严格 security/cloud；来源变化 stale/删除/升级 secret 隔离；无证据派生条目 archived+missing，可信用户原创 note 保留 missing；派生 demand 跳过逐事件证据。
- forget 需要一次性目标绑定令牌，先 suppression（HMAC）→隔离 pending outbox→删条目/证据/关联事件→快照 stale/游标失效→outbox/审计；绝不删权威数据。解除只允许定向授权，不恢复已删内容。

### 2.3 组成、完成度、快照与上下文

- 七种计量与单值/多值/来源/资产桶；secret/deleted/未知排除，hash 冲突 managed_unique_bytes=null+coverage partial，来源维度字节 N/A；独立总计不桶加和。
- 完成度 item×当前 revision×source_persisted/canonical_text/classification/fts/vector；任务/代际绑定，unknown 不 complete、N/A 不进分母、失败/取消不掩盖当前；source_persisted 只读最新完整性结果，不同步 hash 大对象。
- 快照 building→ready 原子切换，失败不覆盖上一 payload，读取必须匹配设置/权限代际/受众/算法版本/水位，不回退 stale/failed/building。
- 自动上下文同时满足 active、可信原创/有效确认、证据 supported、当前 audience/策略允许、无 suppression/reject/来源删除未复核、结构化相关；默认≤6 条/2000 字、摘录≤280，suppression 无法验证 fail closed。

### 2.4 维护任务与 core

- `memory_bootstrap/rebuild/verify/cleanup` 实现 JobHandler，由 core 与 parse/embed 同注册；jobs 不反依赖 memory。幂等键沿用 memory_global，不能伪造 item UUID。
- verify 只做 managed exists/reference stat，不声称字节 hash；cleanup 事件/快照/确认/游标/已消费 outbox；重建有界、可重试，不伪装可分片长任务。
- `MemoryService` 门面保持 settings/update/record_event/overview/composition/completeness/demands/find/read/status/context/audit/upsert/feedback/request_confirmation/forget/rebuild/run_job 语义；core 提供真实 MemoryReadPort 给 Agent，MCP/CLI/桌面留 M7。

## 3. 分批任务卡与门控

### T0 — 主代理：crate、公共类型/隐私骨架

- 验收：`cmd /c scripts\check.cmd -Package iw-memory` 与全仓。
- 边界：workspace 依赖（仅确需）、`crates/iw-memory/**`、round15、模块索引/新模块文档。

### T1 — 子代理：设置、时区、事件与 outbox

- 目标：§2.1/§2.2 的设置、时区、显式事件、幂等/冲突/突发、query 隐私、outbox/checkpoint。
- 验收：iw-memory package 与 foundation/events 定向测试。
- 边界：`crates/iw-memory/src/{settings,timezones,events,outbox}.rs` 与测试；不改公共契约/workspace/core/docs。
- 依赖：T0 通过。先读 Python settings/timezones/events/outbox 与对应测试。

### T2 — 子代理：需求投影与状态机

- 目标：7/30/90 滚动统计、衰减、阈值、确认/pin/reject/suppression/归档；计数刷新与语义修订分离。
- 验收：iw-memory package、demands 定向测试与真库窗口/DST。
- 边界：`crates/iw-memory/src/demands.rs`、`tests/demands.rs`。
- 依赖：T1 通过。先读 Python demands 与测试。

### T3 — 子代理：组成与完成度

- 目标：七计量/维度/unknown/secret/hash 冲突，item×五能力、revision/代际/取消/unknown/N/A、完整性只读。
- 验收：iw-memory package、composition/completeness 定向测试。
- 边界：`crates/iw-memory/src/{composition,completeness,integrity}.rs` 与测试。
- 依赖：T2 通过。先读 Python composition/completeness/integrity 与测试。

### T4 — 子代理：条目、证据、确认与遗忘

- 目标：条目投影/修订/反馈/确认绑定、证据严格策略/失效、一次性令牌、suppression/forget/解除、find/read/游标。
- 验收：iw-memory package、entry_store/entries 定向测试，令牌重放与无正文断言。
- 边界：`crates/iw-memory/src/{entries,entry_store,evidence,confirmations,suppression,suppression_key}.rs` 与测试。
- 依赖：T3 通过。先读 Python 同名模块与测试。

### T5 — 子代理：快照、上下文、状态与维护 handler

- 目标：快照原子切换/失败/保留期、自动上下文、状态聚合、bootstrap/rebuild/verify/cleanup handler。
- 验收：iw-memory package、snapshots/context/status/jobs 定向测试与真库恢复。
- 边界：`crates/iw-memory/src/{snapshots,context,status,jobs}.rs` 与测试。
- 依赖：T4 通过。先读 Python 同名模块与测试。

### T6 — 子代理：MemoryService/core/Agent 接入

- 目标：唯一门面、core 方法与真实 MemoryReadPort、显式入口行为采集、维护任务与 parse/embed 同 worker；桌面/CLI/MCP 留 M7。
- 验收：memory/core/agent package 与全仓门禁；真库设置/事件/条目/遗忘/上下文/维护闭环。
- 边界：`crates/iw-memory/src/service.rs`、`crates/iw-core/**`（不含 desktop）、`crates/iw-agent` 仅必要集成小修；不得改 schema/Python。
- 依赖：T5 通过；公共 DTO 变化先报主代理。

### T7 — 主代理：M6 覆盖审计与全量验收

- 目标：核对 Python `test_memory_*` 与入口规格的断言映射、13 表覆盖、P0 遗忘/隐私/修订/快照、无 ignore/假绿；更新模块/方案/计划/审查记录。
- 验收：全仓 Rust、Python、desktop Rust、前端 Vitest/typecheck；真实 GUI/CLI/MCP 留 M7。

## 4. 审查记录

### 基线与规划（主代理）

- 已读取记忆当前模块文档、设计/实施契约、M5 交付边界；现有 schema 已有 13 张 memory 表与 jobs v2，不需要迁移。
- 尚未派发实现批次；先由主代理完成 T0 骨架与公共类型，避免子代理发明不兼容契约。

### T0（主代理，通过）

- 新增 `iw-memory` 与 contracts/lib：记忆 audience/read/kind/status/event/intent/capability/unit/evidence/snapshot/coverage/feedback 枚举、算法版本、subject 规范化/canonical JSON/SHA-256、语义内容哈希、`iwmem1.` 引用编码/解码与篡改校验；复用既有 schema/jobs，无迁移。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-memory` → **3 passed / 0 failed**；全仓 `cmd /c scripts\check.cmd` → **1159 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。只有值对象，数据库/维护/core 未交付。

### T1（主代理安全小修后通过）

- 官方 Flash 子代理交付 MemorySettings/时区/显式事件/outbox，17 个 foundation + 15 个 events 测试；主代理阅读真实实现，确认默认关闭零写入、action 幂等/冲突、突发折叠/无 session 例外、query 不落库/不返回、事件+outbox+观察水位同事务、设置组合失效与回滚。
- **安全审查抓到未知时区值回显**：错误 details 原样带 candidate，路径形态输入会泄露；主代理移除该值并修改旧断言为稳定 code/field，补路径输入不进入 Debug 的回归。
- 主代理亲跑 foundation/events 顺序与默认并行：17+15 全过；`cmd /c scripts\check.cmd -Package iw-memory` → **43 passed**；全仓 `cmd /c scripts\check.cmd` → **1195 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。子代理所报“1198/唯一 1195”是多进程子进程重复 stdout 计数，以唯一用例汇总为准。

### T2（主代理审查通过）

- 官方 Flash 子代理交付 DemandProjector：7/30/90 窗口、活跃日/会话/衰减、阈值/确认/pin/reject/suppression/归档、checkpoint/水位、幂等重放与完整修订。主代理审查状态优先级、有效确认失效、计数刷新不增 revision、秘密/未知策略排除。
- 36 个 demands 真库测试顺序/默认并行均通过；iw-memory **83 passed**，全仓 **1231 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。SAVEPOINT 限制采用 prepare/apply 两阶段且保留错误，不伪装逐条隔离；core 未接。

### T3（主代理审查通过）

- 官方 Flash 子代理交付七计量/九维、item×五能力完成度与完整性观测；主代理审查 cloud private 排除、hash 冲突 null+partial、当前 revision/活动代际、unknown/N/A 与最新完整性映射。
- 定向 composition 18、completeness 28 顺序/并行均通过；iw-memory **135 passed**，全仓唯一 **1283 passed**（子代理所报 1287 含重复子进程 stdout）。rustfmt/clippy 通过；verify/core 未接。

### T4（主代理审查通过）

- 官方 Flash 子代理交付条目投影/修订、证据严格策略、一次性目标绑定令牌、HMAC 抑制/遗忘/解除、find/read 游标与审计白名单。主代理审查令牌重放/篡改/过期、证据 secret/stale、权威数据保护、密钥损坏 fail-closed。
- entry_store 15、entries 10、forgetting 12 顺序/并行均通过；iw-memory **181 passed**，全仓唯一 **1333 passed**，rustfmt/clippy 通过。抑制算法升级兼容、跨语言互操作与性能压测未做。

### T5（主代理审查通过）

- 官方 Flash 子代理交付快照原子切换/失败保留/保留期、自动上下文、状态聚合与四个维护 handler。主代理审查全键 ready、旧 payload、不暗切 live、suppression 缺失 fail-closed、维护写前 running 与 verify 只存在性。
- 定向 snapshots 14、context 4、status 8、jobs 10 顺序/并行均通过；iw-memory **217 passed**，全仓唯一 **1369 passed**，rustfmt/clippy 通过；core/真实桌面未接。

### T6（主代理审查通过）

- 官方 Flash 子代理交付 MemoryService 门面、core 记忆 facade、真实 MemoryReadPort、入口 best-effort 事件与四个维护 handler 同 worker；iw-agent 零改动。主代理审查默认关闭零写入、cloud 拒绝、秘密/正文/令牌不入审计、维护幂等和遗忘闭环。
- 主代理亲跑 service 12、core memory 5 与 Agent 7；iw-memory **229 passed**、core **74 passed**、iw-agent **191 passed**，全仓 **1393 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。core verify/cleanup 的 handler 与 facade 覆盖完整，M7 再接入默认 worker/对外入口。

### T7（M6 覆盖审计与全量验收，通过）

- 规格基线 `test_memory_*` 共 **226 个测试函数 / 226 passed**，覆盖 13 张表、事件/需求/组成/完成度/条目/确认/遗忘/快照/上下文/维护/入口；无正文复制与令牌重放断言均有真实覆盖。
- P0 复核：默认不采集/不存 query、secret/未知策略 fail closed、一次性令牌/目标绑定/重放失败、遗忘不删权威数据、快照原子与旧 payload、上下文权限/抑制、维护幂等与恢复。无真实 ignore/lint allow。
- 主代理全量：workspace **1393 passed / 0 failed / 0 ignored**；Python 记忆规格 **226 passed**、全量 **1162 passed**；desktop Rust **59 passed / 1 ignored**，前端 **12 文件 / 86 passed** 与 typecheck 通过。真实 GUI/CLI/MCP 留 M7。
- M6 完成；M7 对外接口、M8 Python 清理与 Windows 发布继续。
