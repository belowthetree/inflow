# InfoWorld 持久记忆设计：数据组成、完成度与高频需求

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-memory.md。

> 文档类型：设计 / 跨层契约，不是实现记录。  
> 当前状态：**未实现**。当前核心为 schema v4，后台队列为独立的 jobs schema v1；本文所述记忆表、服务、API、界面和任务均尚不存在。  
> 目标版本：**核心 schema v5 + jobs schema v2 + `app_metadata.memory_settings` version=1**。  
> 适用阶段：P0～P4 后续开发拆分。实现后的真实状态应写入对应 `docs/modules/*.md`，不得把本文改写成“已完成”。

## 1. 背景、目标与非目标

### 1.1 当前事实边界

当前权威事实仍由以下表及其领域服务维护：

- 信息与来源：`items`、`sources`、`assets`、`documents`、`chunks`、`revisions`；
- 处理与索引：`jobs`、`index_generations`、`embedding_generations`、`chunk_embeddings`；
- Agent 历史：`agent_sessions`、`agent_messages`。

当前核心 `SCHEMA_VERSION = 4`，v4 只新增 Agent 会话和消息，不包含记忆表（[database.py:21-297](../src/infoworld/storage/database.py#L21-L297)）。当前 `jobs.item_id` 是带 `ON DELETE CASCADE` 的非空外键，`Job` 领域模型也要求 UUID item id；现有任务类型只有 `parse_document` 和 `embed_document`（[repository.py:21-61](../src/infoworld/jobs/repository.py#L21-L61)、[models.py:51-56](../src/infoworld/jobs/models.py#L51-L56)、[models.py:111-139](../src/infoworld/jobs/models.py#L111-L139)）。因此全局记忆任务**不能假装直接复用现有 jobs**。

Agent 工具经注册表执行 scope、写权限、高风险确认、输出限流和审计，历史消息不参与检索、向量索引或模型上下文（[modules/agent.md:86-104](modules/agent.md#L86-L104)）。`agent_ask` 当前不写历史，只有流式 `agent_start` 路径落库（[modules/agent.md:106-114](modules/agent.md#L106-L114)），所以行为采集不能只依赖 schema v4 历史表。

解析失败不会伪造空正文成功；未知格式、依赖缺失和超限有稳定错误。当前 OCR/ASR 只产纯文本，模型分类、置信度与可撤销来源尚未实现（[modules/parsing.md:92-114](modules/parsing.md#L92-L114)）。完成度必须呈现这些真实缺口，不能用“任务跑过”替代“当前可用”。

当前 `update_item` 只修改 title/summary/category/tags，尚无来源永久删除或 security/cloud 更新公共命令。因此 §9.4 的闭环是后续受控 item 生命周期服务依赖：必须提供带 expected_revision、权限审计、同事务 outbox/permission_epoch 的 source-delete 与 security/cloud-change 服务路径；若这些依赖未交付，对应能力不得宣称 v5 已验收，更不能用测试直接 SQL 冒充业务闭环。

### 1.2 目标

1. 让用户回答三个不同问题：
   - **组成**：“我的数据由什么构成、占多少逻辑量和受管对象量？”
   - **处理/可用性完成度**：“已保存的数据，当前有多少能按预期读取、解析、分类和检索？”
   - **高频需求**：“我明确、反复在做什么，哪些需求值得整理成可管理的记忆？”
2. 建立三层记忆：实时事实与历史快照、可重建行为投影、可修订持久语义条目。
3. 给出可计算、可解释、可重建、可遗忘的 schema、公式、证据、时间语义与版本契约。
4. 所有入口复用核心应用服务；桌面、IPC、MCP 和 Agent 不各自发明统计或 SQL。
5. 默认不采集行为，不保存原始 query，不让模型候选直接成为事实。
6. 记忆只派生和投影，**绝不删除原始信息、来源、资产或 Agent 历史**。

### 1.3 非目标（首期明确不做）

- 多用户、组织权限、跨设备行为画像或云行为画像；
- 自动推断敏感属性、人格、情绪、健康、政治倾向等；
- 新建记忆向量库，或把语义模型作为记忆成立的前提；
- 让 Agent 历史等同于长期记忆，或让模型生成内容未经确认直接成为稳定偏好；
- 自动删除原始信息，或以“遗忘记忆”为名删除来源和聊天；
- 用固定原文轮数替代 token/字符预算，或在 dashboard 同步 hash 大对象；
- 把处理完成度与计划任务完成率、业务计划完成率混为一谈。

## 2. 参考实现：借鉴与不可照搬

### 2.1 dsh-world 的真实边界

dsh-world 的长期记忆是**聊天 SQLite 与 Agent 自写 Markdown 文件之上的只读统一门面**，不是独立通用记忆数据库。其 `MemoryService` 只提供 find/read/status/wiki（[memory.ts:21-34](../../dsh-world/src/memory.ts#L21-L34)）。聊天直接扫描既有 `records` 表，不另建 memory 表或索引（[memoryStore.ts:112-146](../../dsh-world/src/memoryStore.ts#L112-L146)）；日记和 wiki 查询时读取一层 `.md/.txt` 文件（[memoryFiles.ts:52-80](../../dsh-world/src/memoryFiles.ts#L52-L80)）。

其日记/wiki 写入由 Agent 文件工具和提示词驱动；wiki 的改正、合并、删页不是确定性合并算法（[alarm.md:27-32](../../dsh-world/templates/alarm.md#L27-L32)）。其游标 revision 是进程内计数（[memoryStore.ts:116-126](../../dsh-world/src/memoryStore.ts#L116-L126)）。这些事实不得被描述成持久化冲突系统、衰减模型或频率学习。

### 2.2 可借鉴机制

| dsh-world 已核实机制 | InfoWorld 的采用方式 |
| --- | --- |
| 工具和控制台共用 find/read 门面（[memory.ts:114-118](../../dsh-world/src/memory.ts#L114-L118)） | `MemoryService` 统一服务桌面、MCP、Agent；不暴露 SQL。 |
| ref 绑定 record/source 与正文 hash（[memoryStore.ts:44-61](../../dsh-world/src/memoryStore.ts#L44-L61)） | InfoWorld 扩展为 `iwmem1.` ref，绑定 `entry_id + entry_revision + content_hash`；旧修订保留时可读且 `current=false`。dsh-world 本身在修订后只报 sourceChanged，并不提供旧正文。 |
| 游标绑定查询、范围和资料状态（[memory.ts:111-142](../../dsh-world/src/memory.ts#L111-L142)） | 绑定结构化查询、调用方权限、`as_of`、持久化 outbox 水位和 algorithm version；不用进程内 revision。 |
| 权限预过滤、返回前复核、读取时复核（[memory.ts:207-255](../../dsh-world/src/memory.ts#L207-L255)） | 聚合前排除 secret/越权数据，异步后复核权限；范围变化使游标和请求失效。 |
| 来源失败时 `ready|partial`，不可见聊天 fail-closed（[memory.ts:122-134](../../dsh-world/src/memory.ts#L122-L134)） | DTO 返回 coverage、unknown 数、stale 原因；零命中不等于不存在。 |
| 短摘录、有界原文读取（[memoryTools.ts:18-43](../../dsh-world/src/memoryTools.ts#L18-L43)） | 自动上下文默认最多 6 条、总计 2000 字符；`memory_read` 分页。 |
| 明确区分聊天时间、日记日期、文件观测时间（[memoryStore.ts:9-10](../../dsh-world/src/memoryStore.ts#L9-L10)） | InfoWorld 使用 `eventTime/captureTime/observedTime`，并把 `as_of` 作为独立水位参数；不拿 mtime 冒充事件时间。 |

本文的 v5 表、需求聚合、upsert/feedback/forget、快照重建和自动上下文均为 **InfoWorld 新扩展**，不是 dsh-world 已有能力，也不引用其测试作为这些扩展的验收证明。字面匹配是否区分大小写、Unicode code point 分页和新旧 ref 行为均由本文单独固定。

### 2.3 不照搬

1. **不照搬全表字面扫描。** InfoWorld 以 5 万 items、20 万 chunks、100 GB 受管对象为工程基线，需要权威表索引、批量聚合、ready snapshot 和既有 FTS/向量能力。初版 `memory_find` 只做结构化过滤和记忆条目字面匹配，不新建向量索引。
2. **不照搬进程内 revision。** 重启、迁移和影子重建必须依靠持久水位。
3. **不照搬 Markdown 黑箱。** 持久条目、语义修订、证据和反馈必须结构化，原文仍由权威表管理。
4. **不虚构参考实现的频率、衰减或遗忘能力。** 本文的滚动窗口、half-life、suppression 是 InfoWorld 新设计。
5. **不照搬跨会话语境仅靠提示词保护。** InfoWorld 必须在核心聚合和模型路由前执行安全策略。

## 3. 术语、时间与三层模型

### 3.1 术语

- **事实（fact）**：当前权威表中可验证的记录，例如 item revision、asset hash、当前 document、活动 index generation。
- **行为证据（event）**：用户在显式入口发起的规范化动作，不是 Agent 内部工具调用。
- **需求投影（demand projection）**：由行为证据按固定算法重建的滚动统计。
- **记忆条目（entry）**：`preference | demand | note` 三类可修订语义记录。
- **证据链接（evidence）**：条目到事件、Agent 消息、信息条目或人工确认的版本化关联。
- **组成（composition）**：某一时点、某一权限范围内事实数据的维度分布和计量。
- **处理/可用性完成度（completeness）**：当前数据达到声明处理目标的程度。
- **高频需求（frequent demand）**：达到确定性次数、活跃日和会话数门槛的派生需求；不是模型猜测。
- **候选（candidate）**：尚未达到晋升条件或尚未得到用户确认的条目。
- **遗忘（forget）**：删除记忆语义及其证据，不删除原始信息。

### 3.2 三层职责

| 层 | 内容 | 权威性与重建 | 是否复制正文 |
| --- | --- | --- | --- |
| A：实时事实与历史快照 | 当前组成、处理完成度；日/月历史快照 | 当前值从权威表计算；快照保存算法版本和水位，可重建 | 否 |
| B：可重建投影 | `memory_events`、`memory_demands`、滚动窗口 | 事件是脱敏行为证据；聚合可删除后按事件与算法重放 | 默认否 |
| C：可修订持久条目 | preference/demand/note、语义修订、证据、反馈 | 不能仅靠计数重建；用户确认、拒绝、pin、修正和遗忘是独立事实 | 只存用户接受的最小语义，不复制来源全文 |

约束：

- Agent 历史不是长期记忆；只能作为经授权的证据来源。
- 模型候选不是事实。`preference` 未经用户确认不得为 `active`。
- `demand` 达到确定性阈值可自动 `active`，但必须 `is_derived=true` 并保留算法版本。
- 统计刷新只改 B 层，不产生 C 层语义修订。
- 保险库和 secret 不参与组成计数、需求学习、索引或模型上下文。

### 3.3 时间与版本语义

所有持久时间均为带时区 UTC；用户时区只用于展示、日/月分桶、`active_days` 和窗口边界。所有区间为左闭右开 `[from,to)`。

| timeBasis | 含义 |
| --- | --- |
| `eventTime` | 用户行为或信息事件实际发生时间；显式行为以入口接收时间为准。 |
| `captureTime` | 核心把证据或信息持久化的时间。 |
| `observedTime` | 后台实际检查文件、对象、任务或索引的时间；不能倒填成发生时间。 |

`as_of` 是独立的统计/快照水位参数，**不是 timeBasis**。它不代表所有物理对象在该时点刚被探测。每个组成、完成度、需求和快照结果必须携带 `as_of`、`algorithm_version`、`coverage`，按内容类型可选携带 `time_basis`，适用时另带 `source_watermark`、`snapshot_id` 和 `settings_hash`。

历史 `as_of` 只能读取当时持久化且当前权限仍允许的快照；v4 的当前行、会被覆盖的 job 状态和已裁剪代际不足以倒推过去。没有匹配快照返回 `memory_snapshot_not_found` 或 partial，影子重建只承诺重建**当前投影**，不得伪造历史组成或历史完成度。

## 4. 目标架构与模块边界

```mermaid
flowchart TB
    subgraph Entries[显式用户入口]
        Desktop[桌面]
        CLI[CLI]
        MCP[MCP]
        AgentAsk[agent_ask / agent_start]
    end

    subgraph API[应用边界]
        AppAPI[ApplicationAPI\n参数/白名单/action_id]
        Info[InfoService\n唯一业务写入门面]
        Tools[Agent ToolRegistry\nscope/确认/审计]
    end

    subgraph Memory[MemoryService]
        Compose[Composition\n实时组成]
        Complete[Completeness\n当前 revision 可用性]
        Demand[DemandProjector\n滚动需求]
        EntriesSvc[EntryService\n语义修订/反馈/遗忘]
        Context[ContextBuilder\n权限与字符预算]
    end

    subgraph Facts[权威事实]
        Main[(items/sources/assets\ndocuments/chunks/revisions)]
        Index[(jobs/index generations\nembeddings)]
        History[(agent_sessions/messages)]
    end

    subgraph Derived[schema v5]
        Events[(memory_events)]
        EntriesDB[(memory_entries/revisions/evidence)]
        Demands[(memory_demands)]
        Snapshots[(memory_snapshots)]
        Outbox[(memory_outbox/suppressions)]
    end

    Jobs[通用 jobs v2\nmemory bootstrap/rebuild/verify/cleanup]

    Entries --> AppAPI --> Info --> Memory
    AgentAsk --> AppAPI
    Tools --> Info
    Compose --> Main
    Compose --> Index
    Complete --> Main
    Complete --> Index
    Demand --> Events --> Demands
    EntriesSvc --> EntriesDB
    EntriesSvc --> History
    Info --> Outbox --> Jobs
    Jobs --> Demand
    Jobs --> Snapshots
    Jobs --> Complete
    Context --> EntriesDB
    Context --> Compose
```

### 4.1 模块职责

- `storage/database.py`：schema v5 迁移、外键和事务；不实现统计策略。
- `jobs/`：jobs v2 通用 subject、租约、恢复；不解释需求公式。
- `memory/`（目标新模块）：领域模型、仓储、组成、完成度、需求、条目、上下文、设置和算法版本。
- `InfoService`：唯一业务写入入口，协调权威事实事务、行为采集和 MemoryService。
- `ApplicationAPI`：显式用户入口识别、生成/传递 `action_id`、DTO 和公共操作白名单；不把 Agent 内部调用当成新用户行为。
- `agent/`：继续经 ToolRegistry 做 scope、写权限、高风险确认、审计；不直接访问 memory repository。
- `ipc/`、`mcp_server.py`：传输和独立白名单；默认不扩大权限。
- Rust/React：蛇形与驼峰映射、展示和用户确认；不重新计算公式。

## 5. 目标 schema v5

### 5.1 通用约束

1. 以下为**目标逻辑模型**，不是当前已存在 DDL。迁移实现需补齐 CHECK、外键、索引和严格字段校验。
2. 各领域 id 使用 UUID；`memory_outbox.sequence` 是单调持久水位，不作为对外 UUID。
3. 时间使用 UTC 文本，复用现有时间解析/格式化；状态、类型、origin 使用固定枚举。
4. 所有写操作经核心单写入服务和显式事务；保持外键、WAL、busy timeout。
5. JSON 字段只存规范化、可验证、最小化元数据，不存任意路径或默认正文。
6. `origin` 固定复用 `user | rule | parser | model | agent | system`；事件另有独立 `origin=user_explicit`，二者不可混淆。
7. 条目 `status` 固定 `candidate | active | rejected | archived`；`pinned` 是独立布尔，不是状态。
8. 条目 `security_level` 只能是 `normal | private`；`cloud_policy` 只能是现有 `local_only | cloud_allowed`。证据最严格规则为：安全级 `private > normal`，云策略 `local_only > cloud_allowed`。任何 secret 证据在学习前排除。

### 5.2 `memory_events`：脱敏显式行为证据

| 字段 | 约束与用途 |
| --- | --- |
| `id` | UUID 主键。 |
| `action_id` | 非空且全库唯一；由显式用户入口生成。重试携带同一 action id 和同一规范化载荷时幂等返回原事件，不刷新计数或活动时间；同 id 不同载荷返回 `memory_action_conflict`。 |
| `event_type` | `search | ask | capture | open | update | export`。 |
| `origin` | 固定 `user_explicit`；Agent 自动 search、工具重试和系统刷新不写此表。 |
| `intent` | `retrieve | summarize | organize | track_completion | convert | capture | maintain | export | unknown`。 |
| `session_id` | 可空、opaque 的**稳定逻辑会话**标识；用于突发和 distinct session 统计，不是用户身份。只有可持续关联同一交互上下文的 id 才可保存；action_id 或每次请求随机生成的 id 不得冒充会话。 |
| `subject_type` | `item | primary_type | category | tag | source | source_kind | source_app | storage_mode | mime_type | global | unknown`。 |
| `subject_id` | 规范化 item/category/tag/source 等既有 id 或枚举值；不存原始路径。 |
| `subject_json` | 显式过滤条件组成的规范数组；只含既有元数据，不包含从正文推断的“事实”。空过滤器使用 global/unknown。 |
| `subject_hash` | 对 canonical `subject_json` 的 SHA-256，用于等值聚合和索引。 |
| `burst_fingerprint` | 可空的短期行为指纹；由 event_type 与规范化 query 的 keyed HMAC 计算，只用于 60 秒突发区分，不是 subject，不进入 DTO/日志/云。不同真实 query 不得因相同 subject 被折叠。 |
| `occurred_at` / `captured_at` | 分别为 eventTime 与 captureTime。 |
| `is_counted` | 0/1；60 秒突发副本为 0，原始证据可保留但不计入 qualified_count。 |
| `duplicate_of_event_id` | 可空，指向同表被折叠事件；action 重试因唯一约束通常不会新增行。 |
| `promotion_eligible` | 0/1；`open` 固定为 0，只作支持信号，不独立晋升需求。 |
| `security_level` / `cloud_policy` | 仅 normal/private 与现有云策略；secret subject 在写入前整条排除。 |
| `query_text` | 可空；只有 `store_query_text=true` 时允许本地保存，默认 NULL，不进聚合 DTO、日志或云。非空时该事件强制 `private + local_only`，派生条目的策略不得弱于证据。 |
| `algorithm_version` | 入口规范化/确定性 intent 分类版本。 |
| `created_at` | 落库时间。 |

关键索引：`action_id` 唯一、`(session_id,intent,subject_hash,burst_fingerprint,occurred_at)`、`(intent,subject_hash,is_counted,occurred_at)`、`(occurred_at)`。

**不记录原始 event body。** subject 优先取用户显式 filters 和既有 item/category/tag/source 元数据；自由文本没有明确 subject 时归为 unknown，不让模型补造稳定 subject。

### 5.3 `memory_entries`：稳定语义条目当前投影

| 字段 | 约束与用途 |
| --- | --- |
| `id` | UUID 主键。 |
| `kind` | `preference | demand | note`。 |
| `status` | `candidate | active | rejected | archived`。 |
| `origin` | `user | rule | parser | model | agent | system`。 |
| `is_derived` | 0/1；阈值自动 active 的 demand 必须为 1。 |
| `title` / `content` | 最小必要语义文本；不是来源全文副本。 |
| `intent` / `subject_json` / `subject_hash` | demand 必需；preference/note 可用于结构化过滤。 |
| `security_level` / `cloud_policy` | 取所有有效证据最严格值；private 默认 local_only。 |
| `pinned` | 独立布尔；只影响排序和保留，不等于 confirm，不覆盖 reject、suppression、安全或证据状态。 |
| `user_confirmed_at` | 可空；只由可信用户入口写入。 |
| `confirmed_revision` / `confirmed_content_hash` / `confirmed_evidence_epoch` | 确认必须绑定 entry 修订、语义 hash 和证据代际；语义、证据或安全变化后不再视为有效确认。 |
| `current_revision` | 从 1 开始；只在语义变化时递增。 |
| `content_hash` | 当前语义快照 canonical hash。 |
| `algorithm_version` | 派生晋升、归档或候选分类算法版本；人工条目可空。 |
| `evidence_state` / `evidence_epoch` | `supported | stale | missing | quarantined` 与证据代际；无有效证据的派生条目一律 archived，pin 不能豁免。 |
| `last_evidence_at` / `last_activity_at` | 可空；证据和需求活动，不用于替代语义 updated_at。 |
| `created_at` / `updated_at` | 创建与最近语义变化时间。 |

`memory_entries` 是当前投影，`memory_entry_revisions` 是语义历史；两者必须同事务更新。计数、retained_window_last、滚动分数和 evidence watermark 刷新不得增加 `current_revision`。

### 5.4 `memory_entry_revisions`：完整语义修订

每个 `(entry_id,revision)` 唯一，保存该修订的完整语义快照，而非只有 patch：

- `entry_id`、`revision`；
- `kind/status/origin/is_derived/title/content/intent/subject_json/security_level/cloud_policy/pinned/user_confirmed_at/confirmed_revision/confirmed_content_hash/confirmed_evidence_epoch/evidence_state/evidence_epoch`；
- `content_hash`；
- `actor`、`change_reason`；
- `created_at`。

以下操作创建新修订：人工新建、confirm、reject、pin/unpin、语义修正、自动晋升、自动归档、证据安全级导致的语义状态变化。`memory_demands` 刷新、快照刷新和 outbox 水位推进不创建修订。

旧修订未删除时，`memory_read` 必须能读取并返回 `current=false`。遗忘是例外：按 §9.5 硬删这些修订。

### 5.5 `memory_evidence`：版本化证据链接

| 字段 | 约束与用途 |
| --- | --- |
| `id` / `entry_id` | UUID；entry 外键在 forget 时级联。 |
| `evidence_type` | `event | message | item | user_confirmation`。 |
| `event_id` | 可空，关联 `memory_events`。 |
| `message_session_id` / `message_sequence` | 可空，以复合外键关联 `agent_messages(session_id,sequence)`。 |
| `item_id` | 可空，关联权威 items。 |
| `confirmation_revision` | 可空，关联同 entry 的人工确认修订。 |
| `source_revision` | item 或语义来源的明确 revision；不得默认取“最新”。 |
| `source_hash` | 当时正文/语义 hash，供 source_changed 判定；不复制正文。 |
| `observed_at` / `created_at` | 证据检查与链接建立时间。 |
| `security_level` / `cloud_policy` | 链接时计算并在来源策略变化时重算。 |

CHECK 要求恰好一种外部证据来源；人工确认只能使用 confirmation revision。外部来源删除可级联删除链接，但绝不反向删除来源。链接失效后必须重算条目：无有效证据的派生条目统一 archived + evidence_state=missing，pin 或旧确认均不能让它继续显示为当前事实。

### 5.6 `memory_demands`：可重建滚动统计

主键为 `(entry_id,window_days)`，`window_days IN (7,30,90)`；entry 外键在 forget 时级联。

- `raw_event_count`：范围内匹配的非 open 原始事件数，含被突发折叠事件；只用于解释采集量；
- `qualified_count`、`active_days`、`distinct_sessions`：只基于 `is_counted=1 AND promotion_eligible=1` 的事件；
- `retained_window_first` / `retained_window_last`：当前保留证据窗口内首次/末次时间，不声称 all-time；
- `previous_qualified_count`、`delta`；
- `decayed_score`、`half_life_days`；
- `window_start`、`window_end`、`time_zone`、`as_of`；
- `observation_started_at`、`backfill_status`、`window_coverage`：分别为观察起点、`none | partial | complete` 和 `full | partial`；未覆盖完整窗口时 coverage=partial；
- `algorithm_version`、`event_watermark`、`settings_hash`、`updated_at`。

阈值、活跃日、会话数和衰减只使用 qualified 事件。open 不创建、不晋升、不刷新需求或 last_activity，只能由用户显式挂到既有需求作为 supporting 信号。action 重试不更新任何计数或时间。此表可整体删除并从仍处于保留期的 memory_events 重放，刷新不写 `memory_entry_revisions`；证据已被清理的窗口不得重建为 ready/all-time。

### 5.7 `memory_snapshots`：组成/完成度历史与 ready 快照

| 字段 | 约束与用途 |
| --- | --- |
| `id` | UUID。 |
| `snapshot_kind` | `overview | composition | completeness`。 |
| `granularity` | `day | month`；实时结果不写历史快照。 |
| `scope_json` | 规范化过滤与权限范围，不含 secret。 |
| `period_start` / `period_end` / `as_of` | 左闭右开区间和统计时点。 |
| `time_zone` | 日/月分桶时区。 |
| `state` | `building | ready | stale | failed`。 |
| `payload_json` | 聚合指标，不含正文、原始 query、原始路径或原始行为日志。 |
| `algorithm_version` | 组成/完成度算法版本。 |
| `source_watermark` | 权威 outbox sequence、index/embedding generation 等持久水位。 |
| `settings_hash` / `permission_epoch` / `audience` | 算法设置版本、权限代际和 `local | cloud` 受众；任何变化不得复用旧快照。 |
| `coverage_json` | unknown、stale 原因和部分来源状态。 |
| `created_at` / `completed_at` / `stale_at` | 构建和失效时间。 |

影子重建使用新 building 行。失败不覆盖上一 ready payload；上一可读结果标 stale + coverage=partial，新失败原因通过 `memory_status` 暴露。同一 scope/granularity/period/as_of/algorithm_version/settings_hash/permission_epoch/audience 只有一行可切换为 ready；ready 仅表示该指定水位完整且追平。

### 5.8 `memory_outbox`：同事务变更与持久水位

- `id` UUID；`sequence INTEGER` 全库单调唯一；
- `aggregate_type`、`aggregate_id`、`operation`；
- `payload_json`：只含重建所需 id、revision、generation、策略版本等，不含正文；
- `watermark_json`：item revision、event id、job updated_at、index/embedding generation 等；
- `status = pending | processing | done | failed`；
- `attempts`、`available_at`、`processed_at`、`last_error_code`；
- `created_at`。

权威信息收入/修订/删除、安全或云策略变化、处理任务完成、索引代际切换、事件写入、条目反馈和设置在**同一数据库事务**内写 outbox。唯一幂等键至少覆盖 `(aggregate_type,aggregate_id,operation,watermark_json)`，其中 JSON 必须 canonical。

每类投影有独立 checkpoint，投影写入与 checkpoint 推进必须同事务。当前 v4 `Database.read()` 只持有连接锁，没有显式跨语句读事务（[database.py:530-541](../src/infoworld/storage/database.py#L530-L541)），不能直接当作跨表一致快照。P0 必须新增 WAL 一致读快照（独立只读连接或经验证的读事务）与独立影子写入，或使用起止水位 fence 检测变化并重试；构建完成后继续 tail 追平，再在单事务内发布 checkpoint 与 ready 状态。长任务使用续租/心跳或幂等分片，不能持有单写入连接阻塞核心。

保留期清理先检查各投影 checkpoint。若数据已到期但投影滞后，不得为等待消费而无限延长隐私保留，也不得删后仍报 ready：按期限删除并立即把受影响投影标 partial、触发从剩余证据全量重建。清理水位和 ready 水位必须可审计。

### 5.9 `memory_suppressions`：遗忘后的持久签名

- `id` UUID 主键，作为 forget 返回给用户的 `suppression_id`；
- `signature` 唯一索引；
- `key_id`、`algorithm_version`；
- `forgotten_at`、`created_at`；
- 可空 `reason_code`，不得存正文、title、query、路径或原始证据 id 列表。

签名由 canonical `kind + intent + subject_json + normalized semantic key` 经 keyed HMAC 计算，不依赖被删 entry_id。密钥使用独立本地秘密存储，不进 app_metadata、DTO 或普通日志；备份只记录 key_id，密钥经秘密备份流程单独恢复。密钥缺失时禁止自动需求重建，不能因无法匹配 suppression 而放开学习；forget 若无法写入可验证签名也必须整体回滚，不得只删条目而留下可复活路径。

suppression **默认持续到独立、定向的用户解除，不设自动到期**，优先级高于 pin、confirm 和普通 rebuild。算法升级必须保留旧 canonicalizer 与 key_id 的匹配路径，同时检查历史签名；不得以 algorithm_version 或密钥轮换绕过遗忘。用户可通过显式、一次性确认的 `memory_rebuild(include_forgotten=true, suppression_id="<uuid>", confirmation_token=...)` 解除指定签名；缺少 suppression_id 的批量解除必须拒绝。若未来增加有限期“临时抑制”，必须使用另一操作类型，到期也不得自动晋升，不得把它描述为 forget。

遗忘后，自动流程不得从原始 items 或 agent_messages 重建同一语义。解除 suppression 只允许未来重新学习，不会恢复已硬删的语义、修订或证据。人工 upsert 命中 suppression 时返回 `memory_suppressed` 和 suppression_id，必须经同样的显式确认流程解除，不能静默绕过。

### 5.10 `app_metadata.memory_settings` version=1

```json
{
  "version": 1,
  "demand_collection_enabled": false,
  "store_query_text": false,
  "event_retention_days": 180,
  "daily_snapshot_retention_days": 90,
  "monthly_snapshot_retention_months": 12,
  "settings_revision": 1,
  "burst_seconds": 60,
  "half_life_days": 30,
  "high_frequency": {
    "window_days": 30,
    "min_count": 5,
    "min_active_days": 3,
    "min_distinct_sessions": 3
  },
  "max_context_entries": 6,
  "max_context_chars": 2000,
  "integrity_check_max_age_days": 7,
  "time_zone": "system"
}
```

设置更新必须合并校验、原子保存、写审计和 outbox。每次更新递增 `settings_revision` 并计算 canonical `settings_hash`；时区、vector enabled、metadata expected、阈值、保留期或其他影响投影的设置变化都会使相关快照和游标失效并排影子重算，不得无版本地改写历史口径。权限/安全策略另用独立 `permission_epoch`，不能与普通设置共用代际。`time_zone=system` 在每次统计时解析为明确 IANA 时区并写入结果。

### 5.11 jobs schema v2：通用 subject 而非伪造 item

核心 Database 先于 JobQueue 初始化，因此 core v5 只创建 memory 表，**不得假设 jobs 表已经存在**。随后独立执行 jobs v2，以表重建保留旧 id、idempotency key、status、attempts、时间戳和索引，而不是用简单 ALTER 伪装迁移。目标保留现有 `item_id` 列和 parse/embed 行为，同时新增：

- `subject_type`：`item | memory_global`；
- `subject_id`：item UUID 或固定 `global`/重建 scope key；
- `item_id` 改为可空外键，并增加 CHECK：
  - `parse_document/embed_document` 必须 `subject_type=item`、`subject_id=item_id` 且 `item_id IS NOT NULL`；
  - memory 全局任务必须 `subject_type=memory_global`、`item_id IS NULL`；
  - 不允许一条任务同时声称全局 subject 和 item 外键；
- 可空 `item_revision`、`index_generation`、`embedding_generation`：按能力绑定版本；parse 必须有 item_revision，向量任务还必须有对应 generation，避免“最新一条其他类型 job”掩盖当前失败。

v1 行迁移为 `subject_type=item, subject_id=item_id`，并从既有幂等键/产物补齐可证明的版本；不能证明的保留 NULL，由完成度映射为 unknown，不能猜。现有 parse/embed 默认幂等键 `<type>:<item_id>:r<current_revision>`、领取顺序、Worker 提交和 `info_job_status(item_id=...)` 保持兼容。同步扩展 `JobType`、Job 领域模型、Worker dispatch 和列表 DTO。新增 `memory_bootstrap | memory_rebuild | memory_verify | memory_cleanup` 使用独立幂等键 `<type>:<subject_type>:<subject_id>:<algorithm_version>`，通过 `memory_status` 查询全局进度，不伪造 item UUID。

jobs 版本仍独立存 `job_metadata.schema_version`，不能只升核心 v5 而忘记 jobs v2。只有两套迁移都成功后才允许 bootstrap 入队。长重建需要续租/心跳或幂等分片；现有 v1 无此能力时不得直接启动长事务重建。

## 6. 指标一：数据组成

### 6.1 默认范围、维度与桶

默认只统计 `items.deleted_at IS NULL` 且 `security_level IN ('normal','private')` 的 active 信息。未知安全值 fail closed；secret 在 JOIN、聚合和计数**之前**排除。删除条目只进入用户明确选择的历史/回收站口径，不混入默认 active。

支持维度及允许的计量：

- item 单值维度：`primary_type`、`category`、`security_level`、`created_month`；可按 item 关联资产计算，但资产先按 asset_id 去重；
- item 多值维度：`tag`；item_count 必须 COUNT(DISTINCT item_id)，同一 item 可在多个标签桶出现；
- 来源多值维度：`source_kind`、`source_app`；只返回去重 item_count 和来源计数，asset/bytes 指标返回 N/A，因为 v4 没有 asset→source 直接归属关系；
- 资产多值维度：`storage_mode`、`mime_type`；只汇总匹配资产，item_count 为关联去重 item 数，不暗示来源归属。

NULL、空字符串和缺失枚举统一进入 `unknown`。`created_month` 由 UTC `created_at` 转为请求时区后按 `YYYY-MM` 分桶。已知空范围返回 0；无法判断的指标返回 null + partial，不把 unknown 当 0。

每个 bucket 返回 `dimension/key/item_count/asset_count/inline_bytes/logical_bytes/managed_logical_bytes/referenced_bytes/managed_unique_bytes`，并附 `additive=false` 或 true；不适用于该维度的指标为 null + `not_applicable`，不能返回 0 误导。

**桶不可相加规则：** tag、source_kind、source_app、storage_mode、mime_type 是多值维度，同一 item/asset 可出现在多个桶。即使 primary_type 等单值 item 维度，跨桶 hash 去重也会重复，因此资产计数和 `managed_unique_bytes` 默认仍标 `additive=false`。只有单值 item 维度的 item_count 在完整 unknown 分区下可加。所有总计独立计算，不由 bucket 求和。

### 6.2 七种计量的精确定义

设默认范围内信息集合为 `I`，关联资产集合为 `A`：

- `item_count = COUNT(DISTINCT item_id)`。
- `asset_count = COUNT(DISTINCT asset_id)`；不是文件数，也不是对象数。
- `inline_bytes = Σ {A | storage_mode=inline}.size_bytes`：内联资产的登记逻辑量。
- `logical_bytes = Σ A.size_bytes`：inline、managed、reference 全部资产的登记逻辑量；在无完整性异常时等于 inline + managed_logical + referenced。
- `managed_logical_bytes = Σ {A | storage_mode=managed}.size_bytes`：受管资产未按 hash 去重的逻辑量。
- `referenced_bytes = Σ {A | storage_mode=reference}.size_bytes`：引用资产登记量，**不是本地对象库占用**。
- `managed_unique_bytes`：仅 managed 资产按 `sha256` 去重后，每个唯一 hash 计一次 size_bytes。它表示去重受管对象的逻辑总量，不等于 SQLite/WAL、缓存、缩略图、文件系统分配单元或整个数据目录的磁盘占用。

同一 hash 对应不一致 size_bytes 是完整性异常：受影响范围的 `managed_unique_bytes` 返回 null，`coverage.state=partial` 并以 `hash_size_conflict` 返回安全计数；不得任意取一个 size 或继续求和冒充确定总量。其他仍能确定的指标可正常返回。reference 即使指向本机文件，也不计 managed_unique_bytes。

### 6.3 组成示例

两个 active、非 secret 条目：

- 条目甲有标签 `work, personal`，两个 managed 资产均为 hash H、各 100 字节，一个 reference 资产 50 字节；
- 条目乙有标签 `work`，一个 inline 资产 20 字节。

则全局：`item_count=2`、`asset_count=4`、`inline_bytes=20`、`logical_bytes=270`、`managed_logical_bytes=200`、`referenced_bytes=50`、`managed_unique_bytes=100`。`work` 桶 item_count=2，`personal` 桶 item_count=1；标签桶相加为 3，不等于总条目 2。

## 7. 指标二：处理/可用性完成度

### 7.1 与另外两种“完成率”严格分离

1. **本文主指标：处理/可用性完成度**，回答“数据当前是否可保存验证、解析、分类和检索”。
2. **业务计划完成率**：仅对具有明确计划 Schema 的结构化 payload 计算 `done_units/total_units`，不进入主指标。
3. **用户声明的期望集合完成度**：只对用户显式给出的 expected 清单逐项判断。没有 expected 清单必须返回 `null`，不得猜测用户还缺什么。

### 7.2 单元与状态

基础单元是“当前 item × 阶段”：

- `source_persisted`；
- `canonical_text`；
- `classification`；
- `fts`；
- `vector`：仅策略启用时计入，否则 `not_applicable`。

每单元状态固定：

`succeeded | pending | failed | unsupported | unknown | not_applicable`

`metadata coverage` 按类型 Schema 的 required 字段另算，不塞进基础分数；空 tags 不默认扣分。

处理期望必须显式：

- `semantic`：用户或类型策略期望语义处理；
- `archive_only`：只保存原文，canonical/classification/fts/vector 可 `not_applicable`。

未知格式在 semantic 期望下为 `unsupported`，计入缺口；在 archive_only 下可为 N/A。不能因为解析器不支持就直接从所有分母剔除。

### 7.3 当前 revision 与最新状态映射

1. 只映射 `items.current_revision` 的 document、活动 chunk generation 和活动 embedding generation。
2. 历史 revision 的 document、FTS、embedding 或历史 job 成功不能掩盖当前 revision 失败。
3. 每个 capability 独立绑定 `(job_type,item_id,current_revision,index_generation,embedding_generation)`；较新的 embed 成功不能掩盖同一 item 的 parse 失败。当前产物必须存在且匹配版本，job 只提供状态证据。
4. 状态映射固定为：
   - 当前产物完整且代际 ready，才 succeeded；
   - 对应该能力的 queued/running/retry_wait，或影子代际 building，为 pending；
   - 对应该能力的 job failed、当前代际 failed，或应有产物明确缺失，为 failed；
   - cancelled 为 pending + `blocked_reason=cancelled`，只有重新入队后才变成 queued，绝不成功；
   - 只有遗留数据缺字段、代际无法判定或权限不可知时为 unknown，不能猜 succeeded，也不能把明确缺失预期产物归为 unknown。
5. 更新 item revision 后，旧成功产物只保留历史，不计当前 succeeded。vector generation 可在 item revision 不变时更换，因此必须单独核对。
6. vector 禁用时 N/A；启用时必须覆盖当前活动 chunks，缺一 chunk 即不能宣称该 item 全部 succeeded，并返回 chunk 级计数细节。provider/依赖不可用且无活动重试为 failed，已有 retry_wait/重试任务为 pending，不能借 N/A 提高分数。

### 7.4 source_persisted 与完整性检查

必须区分两个事实，并以结构化字段返回，不把 `unknown/stale_check` 当成第七种阶段状态：

- `record_exists`：数据库 item/source/asset/object_key 等登记存在；
- `availability_state`：最近一次实际物理检查对应的阶段状态；
- `checked_at` 与 `freshness=fresh | stale_check | never`：检查时间和新鲜度。`stale_check` 只属于 freshness，阶段状态仍为 unknown。

| 情况 | 阶段状态与附加状态 |
| --- | --- |
| inline 记录及必要内容在权威事务中存在 | succeeded |
| managed/reference 最近实际读取/探测并通过，且检查未过期 | succeeded，`check_state=fresh` |
| 完整性任务正在检查 | pending |
| 实际检查发现对象缺失、reference 不存在或 hash 不符 | failed |
| 从未实际检查，或最近检查已过期 | **unknown，`check_state=never|stale_check`** |
| 无对应校验器且用户要求物理可用性 | unsupported；仅尚未调度检查时用 unknown |

dashboard 和组成统计不得每次同步读取 reference 路径或 hash managed 对象，更不得同步 hash 100 GB。它们只读取最近校验结果；无新鲜结果就显示 unknown/stale_check。实际 hash、路径探测和大对象校验由有资源预算的后台 `memory_verify` 分片执行，并写 observedTime。

### 7.5 公式与 complete

对某一范围所有单元做**微聚合**：

```text
applicable_count = succeeded + pending + failed + unsupported
known_success_rate = applicable_count > 0
  ? succeeded / applicable_count
  : null
complete = applicable_count > 0
           AND succeeded = applicable_count
           AND unknown = 0
```

- N/A、unknown 不进入分母；unknown 数必须单独返回，并使 `coverage.state=partial`。全 N/A 返回 `known_success_rate=null`、`complete=false`、`completion_state=not_applicable`。
- 1 succeeded + 1 unknown 的 known_success_rate 可以是 100%，但 complete=false；UI 必须同时展示 unknown，禁止只显示“完成 100%”。
- 组级先把所有 item-stage 单元相加，再计算一次；**不能平均各条目百分比**。该值是 capability-check 加权成功率，不是条目等权完成率。
- 另返回 `complete_item_count/eligible_item_count`：eligible item 至少有一个 applicable 单元；只有该 item 的全部 applicable 单元 succeeded 且 unknown=0 才计入 complete_item_count。
- `coverage=partial` 表示无法完整判断，不等于 processing incomplete；pending/failed 已是主指标的一部分。

`metadata coverage` 另算：

```text
metadata_score = applicable_required_fields > 0
  ? present_required_fields / applicable_required_fields
  : null
```

### 7.6 完成度示例

三个条目，vector 策略均关闭：

| 条目 | source | canonical | classification | fts | 结果 |
| --- | --- | --- | --- | --- | --- |
| A inline 笔记 | succeeded | succeeded | succeeded | succeeded | known_success_rate=4/4=1 |
| B PDF，物理检查过期 | unknown + freshness=stale_check | succeeded | succeeded | pending | applicable_count=3，known_success_rate=2/3；unknown=1 |
| C 用户明确 archive_only 的未知二进制，检查新鲜 | succeeded | N/A | N/A | N/A | applicable_count=1，known_success_rate=1，complete=true |

全组微聚合为 `succeeded=7, pending=1, failed=0, unsupported=0, unknown=1`，所以 applicable_count=8、known_success_rate=7/8=0.875、complete=false、coverage=partial；`complete_item_count/eligible_item_count=2/3`。若把三个条目成功率简单平均会得到另一种口径，不能代替全组单元微聚合。

若 C 改为 semantic 期望，则 canonical/classification/fts 都可能 unsupported；应根据真实映射逐项计数，而不是把 C 从分母删除。

## 8. 指标三：高频需求

### 8.1 采集授权与入口

默认：

```text
demand_collection_enabled = false
store_query_text = false
```

- 组成和处理状态实时查看不需要、也不得额外采集行为。
- 从 false 开启后，只记录开启之后发生的显式用户行为；**默认不得回溯扫描既有 agent_messages、items 或日志来生成行为历史**。
- 如未来提供历史回填，必须是单独操作：明确时间范围、再次授权、高风险确认、独立审计和可取消任务；不得把开启设置视为回填授权。
- 每次需求结果携带 `observation_started_at`、`backfill_status=none|partial|complete` 和 `window_coverage=full|partial`。观察起点晚于窗口起点时返回 partial/unknown，0 次只表示“已观察范围内未记录”，不能解释为没有需求。
- 在 ApplicationAPI/InfoService 的显式用户入口采集，必须覆盖 `agent_ask` 和 `agent_start`。`agent_ask` 当前不落 Agent 历史，也仍需一次规范化 ask 事件。
- `agent_ask/agent_start` 内部的 `info_search`、模型重试、工具循环不得再写 search 事件；用 `origin=user_explicit`、顶层 `action_id` 和入口边界排除双计。
- 页面刷新、后台预取和 Agent 自动 open 不独立晋升需求。用户主动 open 可作为支持信号，`promotion_eligible=0`。

### 8.2 会话、action 与突发去重

1. 每个真实用户动作由入口生成 `action_id`，数据库唯一约束去重；网络重试携带同一 action id 和同一规范化载荷时返回原结果，不增加计数、不刷新 retained_window_last；同 id 不同载荷返回 `memory_action_conflict`。
2. 同一非空 `session_id`、同一 `event_type+intent+subject_hash+burst_fingerprint`，60 秒内后续相同动作写 `is_counted=0` 并链接 `duplicate_of_event_id`。burst_fingerprint 用规范化 query 的 keyed HMAC 区分不同真实搜索，但不保存原文；session_id 为 NULL 时只按 action_id 去重，不把所有 NULL 折叠成一桶。
3. 同一问题在不同会话真实重问是新的行为，应计数；不能全局按 query 文本去重。
4. session id 来自持续的桌面交互会话、Agent 会话，或 CLI/MCP 调用方显式提供并可跨动作复用的逻辑会话。无稳定会话时保存 NULL；不得用 action_id、进程 id 或每次请求新生成的随机值凑 `distinct_sessions`。Agent 核心为一次新对话生成的 session id 可以计数，但同一对话后续动作必须复用。
5. 自由 query 默认不保存；subject 仅从显式 filters 和既有元数据规范化。模型即使参与候选 intent 分类，也只能写 candidate/unknown，不能直接形成 active 偏好。

### 8.3 滚动窗口字段

对 7/30/90 日分别计算：

- `raw_event_count`：窗口内匹配的非 open 原始事件数，含突发折叠事件，只用于解释；
- `qualified_count`：窗口内 counted 且 promotion eligible 的事件数；
- `active_days`：有 qualified 事件的用户时区自然日数量；
- `distinct_sessions`：qualified 事件中的不同非空 session_id 数量；无稳定会话的事件仍可形成 qualified_count，但不能贡献此字段，因而默认门槛下只能保持 candidate，除非用户明确确认；
- `retained_window_first` / `retained_window_last`：当前保留证据窗口内首次/末次 qualified 事件时间；
- `previous_qualified_count`：紧接当前窗口之前的等长窗口 qualified_count；
- `delta = qualified_count - previous_qualified_count`；
- `observation_started_at`、`backfill_status`、`window_coverage`；
- `event_watermark`、`as_of`、`algorithm_version`、`settings_hash`。

令 `window_end=as_of`。在用户 IANA 时区取 as_of 的本地日期和时刻，将本地日期向前减 N 个日历日、保持相同时刻并解析为存在的本地时间，再转 UTC 得到 `window_start`；previous 窗口以当前 window_start 为 end，用同样规则再向前推 N 个日历日。两个窗口都左闭右开，DST 下实际秒数可以不同，不假设每个自然日恒为 24 小时。不存在的本地时间按间隙向前顺移，重复时刻取较早 instant（fold=0），并保存最终 UTC 边界。未来于 as_of 的事件拒绝入窗，不能靠负 age 增加衰减分。

### 8.4 衰减分只作次级排序

对窗口内每个 counted 且 promotion eligible 的事件：

```text
age_days = max(0, (as_of_utc - occurred_at_utc) / 86400 秒)
weight = 0.5 ** (age_days / half_life_days)
decayed_score = Σ weight
```

默认 `half_life_days=30`，age 使用精确秒龄。衰减分只用于次级排序，不能替代 qualified_count、active_days、distinct_sessions，也不能越过确定性高频门槛。

### 8.5 高频晋升、候选和归档

默认 30 日高频门槛：

```text
qualified_count >= 5
AND active_days >= 3
AND distinct_sessions >= 3
```

- 达到门槛：demand 可为 `active`，必须 `origin=rule`、`is_derived=true`，记录算法版本和证据。
- 未达到：保留为 `candidate`，界面可显示 `emerging=true`，不能称稳定高频。
- 阈值可配置；每次计算保存阈值对应的 algorithm_version 和 settings_hash。

状态优先级固定为：**forget/suppression > reject > 有效用户确认 > 阈值评估 > 90 日归档**，pin 只影响排序和保留，不参与晋升。

| 当前状态/事件 | 唯一转移规则 |
| --- | --- |
| 未确认 active 跌破阈值 | 转 candidate，不继续声称当前高频；pin 不阻止降级。 |
| 有效确认的需求跌破阈值 | 可保持 active，但必须显示 `confirmed_assertion` 和当前窗口计数，不再声称由当前阈值支持。语义/证据变化使确认失效后重新按阈值评估。 |
| 非 pinned、未确认 demand 无活动 90 天 | 转 archived 并写语义修订；普通计数刷新不写修订。 |
| pinned 或有效确认 demand 无活动 90 天 | 不自动归档或硬删，滚动计数归零并显示 `activity_state=stale`。 |
| archived 出现新事件 | 只先转 candidate，重新累计并判断阈值；不得一次事件直接复活 active。 |
| rejected 出现新事件 | 保持 rejected，只有可信用户手工恢复才重新评估。 |
| 影子重建 | 只重建派生计数与阈值评估，不覆盖 confirm/pin/reject/手工 archive/suppression 及其绑定代际。 |

forget 始终优先于 pin/confirm；无有效证据的派生条目统一 archived + `evidence_state=missing`，不因 pinned 继续冒充事实。可信用户原创 note 可以是 active 的“用户断言”，但必须与派生事实区别展示。

### 8.6 保留期与 all-time

- 事件默认保留 180 天；清理只删记忆事件及其投影证据，不删原始数据。
- 过期后，90 日滚动窗口会自然归零；结果只代表当前保留证据和滚动窗口，**不得声称 all-time 次数**。
- 日快照默认 90 天，月快照默认 12 个月，均可配置。
- 清理 suppression 与清理事件分开；forget suppression 默认持续到定向解除，不随事件 180 天清理而删除。

### 8.7 高频示例

某 `retrieve + category:contract` 在 30 日内：

- qualified_count=6，分布在 3 个用户时区自然日、4 个不同会话；raw_event_count 可因突发折叠而更大；
- previous_qualified_count=4，故 delta=+2；
- decayed_score=3.7。

它满足 `6>=5、3>=3、4>=3`，可 active 且标 derived；decayed_score 虽小于 qualified_count，不影响门槛。若第 6 个事件只是同会话、同 event_type/intent/subject/burst_fingerprint 在 30 秒内的重复动作，则它不计入 qualified，必须基于其余 5 个事件重新计算 qualified_count、active_days 和 distinct_sessions，并重新判断全部门槛，不能靠突发凑门槛。open 不创建或刷新需求，只能在用户显式关联后作为支持信号。

## 9. 写入、修订、重建、来源删除与遗忘

### 9.1 正常写入

1. 权威信息写入仍按现有 InfoService 流程，不把正文复制到 memory 表。
2. 同一事务追加 memory_outbox，记录 item revision、索引代际或任务水位。
3. 只有显式行为且学习开关开启时写 memory_events；`action_id` 唯一约束和突发判断同事务完成。
4. B 层投影异步消费 outbox，推进持久 event/outbox watermark。
5. C 层只有确定性晋升或用户操作才产生语义修订；模型生成候选不影响权威事实。

### 9.2 条目修订、可信主体与反馈

- 新建和更新使用 `expected_revision`；冲突返回 `memory_revision_conflict`，不覆盖他人修改。
- `actor`、`origin`、`user_explicit`、`user_confirmed_at` 由服务端可信调用上下文生成，外部参数一律拒绝这些字段；MCP/Agent 不能通过 JSON 自称 user、active 或 confirmed。偏好 confirm 只允许可信用户入口。
- 用户 confirm/reject/pin/unpin/修正均写语义修订和审计。确认绑定 `(entry_id,revision,content_hash,evidence_epoch)`；语义编辑、证据变化或安全策略变化会使旧确认失效，不能继承到新修订。
- preference：模型、parser、agent 或 rule 只能先建 candidate；只有有效的用户 confirm 才能 active。pin 只排序和保留，不能绕过确认、reject、suppression、安全或证据约束。
- demand：只有确定性门槛可自动 active；任何模型候选不得绕过门槛。
- rejected 保留为可管理条目，不参与自动上下文，并抑制同一语义自动晋升；用户可手工恢复。
- evidence 的安全级和云策略变化会重算 entry 最严格策略、递增 evidence_epoch/permission_epoch，并使相关确认失效。

forget、解除 suppression、带历史回填或解除遗忘的 rebuild 必须使用一次性、短时 `confirmation_token`，绑定工具、目标范围、entry revision/hash、action_id、audience 和 expires_at；现有 ToolRegistry 只按工具名确认（[registry.py:296-320](../src/infoworld/agent/registry.py#L296-L320)）不足以授权此类操作，P3 必须扩展目标级确认契约，不能复用一个 `confirmed_tools={"memory_forget"}` 放行任意目标。

### 9.3 首次全量引导与影子重建

首次启动 schema v5：

1. 备份并执行迁移，创建空 memory 表和默认设置。
2. A 层可从当前权威表生成组成/完成度引导快照；这不是行为回溯。
3. B 层在默认关闭时不生成行为事件，不扫描 agent_messages。
4. C 层不自动把历史聊天或模型摘要变成稳定偏好。

重建流程：

1. 记录起点持久水位和 algorithm_version，创建 building 快照/投影。
2. 在一致读取水位上分片重放；期间新变更继续写 outbox。
3. 构建完成后追平增量，复核权限、水位和完整性。
4. 在一个事务内原子切换 ready。
5. 失败可保留上一快照内容供明确选择 `read_mode=snapshot` 的调用读取，但必须标 `state=stale + coverage=partial`、记录稳定错误码，不得继续当作追平 ready；半成品绝不可读为 ready。
6. algorithm、settings_hash、audience 或 permission_epoch 变化必须使旧游标失效，不能用旧权限范围快照回答新请求。
7. 重建只生成当前投影。历史 as_of 没有持久快照时返回 `memory_snapshot_not_found/partial`，不得按当前行倒推历史；forget 或安全收紧影响历史快照时，应将受影响快照打洞/隔离并标 partial，而不是继续提供旧内容。

### 9.4 来源修订或删除

- 来源 revision/hash 变化：旧 evidence 标 source_changed，重算关联条目；旧 entry revision 仍可按当前权限读取，current=false。
- 来源被用户另行删除：只删除/失效派生 evidence，重算 demands 和条目，绝不阻止或代替来源删除流程。
- 无有效证据的派生条目统一转 archived + `evidence_state=missing`，pin 或旧 confirm 均不得豁免。可信用户原创 note 可保留，但只能标“用户断言”，不能声称仍有来源证据。
- 来源升级为 secret：来源策略变更、证据重算、entry 隔离/降级、关联事件与 outbox 隔离、相关 snapshots 转 stale/partial、cursor 失效及 `permission_epoch` 递增必须在**同一事务**完成；受影响条目和快照未复核前不可读取或注入，不能等下一次周期重建。后续重算不得保留 secret 数量差分。
- 所有读取（包括旧 entry revision `current=false`）都按**当前**证据权限重新鉴权，不能因修订曾经可见而绕过最新策略。cloud_policy 只有 `cloud_allowed` 可外发，未知策略值 fail closed。

### 9.5 `memory_forget`

forget 是高风险操作，需预期 revision 和目标绑定的一次性确认，优先级高于 pin/confirm：

1. 在事务内收集目标 entry 的证据、关联事件、待处理 outbox、demands、快照和游标依赖。
2. **先写持久 suppression**，再硬删 entry 当前语义、全部 entry revisions、evidence、demands 及关联 memory_events，并删除或隔离相关待处理 outbox。若共享事件同时影响其他投影，必须重建所有受影响投影，不能保留孤立计数。
3. 同事务失效相关历史/当前 snapshots 和游标：能打洞的删除对应聚合并标 partial，不能安全打洞的隔离整份快照；不得让旧 ready、历史修订或已发游标继续暴露被遗忘语义。
4. 写新的安全 outbox 和审计，审计不含被忘正文，并返回不透明 `suppression_id` 供以后显式解除。
5. **不删除原始 item/source/asset/document/chunk/job/index 或 agent_session/message。** 用户若需删除来源，必须另走来源删除能力；界面必须明确“记忆已遗忘”不代表原聊天或原文被删除。
6. 显式 `memory_rebuild(include_forgotten=true, suppression_id=..., confirmation_token=...)` 可解除指定 suppression；普通重建不得解除，也不恢复已经删除的旧记忆。

### 9.6 关闭学习与全清

- 关闭 `demand_collection_enabled`：立即停止新事件，组成和完成度仍可用；已有数据默认保留，用户可选择另做全清。
- “清除行为历史”：删除 events/demands 和相关证据，重建受影响条目，不碰 A 层权威事实。
- “全清记忆”：删除 entries/revisions/evidence/events/demands/snapshots 和记忆投影 outbox，重置各投影 checkpoint 并标 partial，之后只能从权威事实重新引导 A 层，不能直接回到 ready。是否同时解除全部 suppressions 必须是单独列明后果的二次确认；界面必须解释保留 suppression 是为了防止复活。
- 导出与全清均高风险、需确认和审计；默认导出不含 query_text、原始路径或原始行为正文。

## 10. 检索与 Agent 上下文

### 10.1 `memory_find/read`

初版只提供：

- kind/status/origin/intent/subject/security/time 范围/pinned/derived 等结构化过滤；
- entry title/content 的大小写敏感字面匹配；
- 有界 limit、稳定排序和游标分页；
- `memory_read(ref,offset,limit)` 按 Unicode code point 读取。

不新建向量索引，不依赖 LLM。零命中只表示当前范围、当前权限和当前覆盖下没有匹配，不等于事实不存在。

ref 使用 InfoWorld 新的 `iwmem1.` 版本前缀和 opaque 编码，逻辑绑定：

```text
(entry_id, entry_revision, content_hash, algorithm_version)
```

- 当前修订：`current=true`。
- 保留的旧修订：可按当前权限读取，`current=false`；这是 InfoWorld 扩展，不是 dsh-world 旧 ref 语义。
- ref 指向修订已被 forget：`memory_not_found`。
- 来源 revision/hash 已变：条目和 evidence 显示 `source_changed/stale`，不能静默换成新来源。
- 来源被删：`source_deleted` 状态；不得返回 secret 或不存在的路径细节。

游标固定不可变 `up_to_seq` 或 snapshot_id，允许其后**新增**资料而不扰动旧页；查询/排序/audience hash、settings_hash、permission_epoch、破坏性修订或资料代际变化返回 `memory_cursor_expired` 或 `memory_scope_changed`。游标使用服务端随机 id 或认证加密，不把原始 query/path/filter 直接 base64 编码；回收或无法验证时安全失效。

### 10.2 自动上下文规则

只有同时满足以下条件的条目才可自动进入 Agent 上下文：

1. status=active，且为可信用户原创断言，或具有绑定当前 revision/hash/evidence_epoch 的有效用户确认；**pin 本身不满足此条件**；
2. 与当前问题的结构化 subject/intent 相关；
3. 派生条目 `evidence_state=supported`，无证据或 stale/missing/quarantined 时不注入；
4. 当前调用方有读权限且 audience 允许；
5. security/cloud policy 允许进入当前模型；
6. 无有效 suppression、reject 或 source deleted 未复核状态。

默认最多 6 条、总计 2000 Unicode code point；先 pinned/用户确认，再按当前问题相关性和证据新鲜度排序。候选 demand、模型未确认偏好和原始行为日志不自动注入。

统计类问题显式使用 `read_mode=live` 调用实时 overview，从当前权威表计算，不拿旧快照冒充当前；dashboard 显式使用 snapshot，二者返回值都带实际 read_mode，不暗中切换。实时 overview 不进行同步物理 hash，无新鲜完整性结果仍返回 state=unknown + freshness=stale_check。

云端请求还须满足：private 默认 local_only；只有条目证据链明确 cloud_allowed 且全局策略允许时，才发送当前请求必要的最小字段或聚合，不发送原始事件、query、路径和完整历史。此限制同样适用于 Agent 主动调用的 memory_find/read 和 overview，不是只约束自动注入。

## 11. API、DTO 与授权边界

### 11.1 固定方法

核心、ApplicationAPI、IPC 使用下列蛇形名称，不得改名；Rust/React 转驼峰。

| 方法 | 职责 | 写权限/确认 |
| --- | --- | --- |
| `memory_get_overview` | 当前组成、完成度、需求摘要和 coverage；显式 `read_mode=snapshot|live`，返回实际生效模式 | read |
| `memory_get_composition` | 维度、区间、过滤、bucket 与总量 | read |
| `memory_get_completeness` | 单元状态、known_success_rate、complete_item_count/eligible_item_count、unknown、metadata/业务/expected 分列 | read |
| `memory_list_demands` | 7/30/90 窗口、raw_event_count/qualified_count、previous/delta、观察覆盖和衰减排序 | read |
| `memory_find` | 结构化过滤和字面查找 | read |
| `memory_read` | 有界读取当前或旧 entry revision | read |
| `memory_upsert` | 人工新建/修正 note/preference/demand，expected_revision 乐观并发 | `memory:write` |
| `memory_feedback` | confirm/reject/pin/unpin；保留反馈和修订 | `memory:write` |
| `memory_forget` | 硬删记忆语义及证据并写 suppression | `memory:write` + 高风险确认 |
| `memory_rebuild` | 引导/影子重建；历史回填和解除 suppression 需独立授权 | `memory:write`；高危参数需确认 |
| `memory_status` | ready/stale 快照、持久水位、任务、coverage、算法版本 | read |
| `get_memory_settings` | 返回非敏感设置和实际默认值 | read |
| `update_memory_settings` | 原子合并设置；开启学习不回溯 | `memory:write`；历史回填不在此方法授权 |

所有读写经 `MemoryService`/`InfoService` 应用服务。IPC、CLI、MCP、Rust 不得直接执行 memory SQL。

所有读方法都有服务端强制的 `audience=local|cloud` 语义：本地默认 local；云用途默认拒绝，必须由受信模型路由上下文和独立 cloud grant 同时授权，调用方不能仅传 `audience=cloud` 自行提权。`memory:read` 只代表本地读取权，不等于外发权。find/read/overview/composition/completeness 的返回字段、ref、错误和统计都按 audience 重新过滤，禁止把本地结果原样转发给远端。

公共有界参数：`memory_find` limit 默认 20、最大 100，排序固定；`memory_read` offset≥0、limit 默认 2000、最大 8000，按 Unicode code point 返回 next_offset；upsert title≤200、content≤4000、subject 过滤≤8 项，必须 expected_revision。所有方法校验未知字段。响应携带 audience，snapshot/live 响应另带实际 read_mode、snapshot_id、as_of、source_watermark、settings_hash、permission_epoch；stale/bootstrap/水位落后统一 coverage=partial，不得暗中切换 live/snapshot。

### 11.2 通用 DTO

读结果尽量携带：

```json
{
  "as_of": "2026-11-27T12:00:00+00:00",
  "read_mode": "snapshot",
  "snapshot_id": "018f...",
  "audience": "local",
  "algorithm_version": "composition-v1",
  "settings_hash": "sha256:...",
  "permission_epoch": 7,
  "source_watermark": {"outbox_sequence": 1234},
  "coverage": {
    "state": "partial",
    "unknown_count": 2,
    "stale": true,
    "reasons": [{"code": "stale_check", "count": 2}]
  }
}
```

- 核心/API/IPC 字段蛇形，Rust/React 转 `asOf/readMode/snapshotId/audience/algorithmVersion/settingsHash/permissionEpoch/sourceWatermark/unknownCount`。
- coverage reasons 只含安全枚举和数量，不含 secret bucket、路径、query 或正文。
- 错误至少稳定为：`memory_not_found`、`memory_snapshot_not_found`、`memory_invalid_query`、`memory_invalid_ref`、`memory_cursor_expired`、`memory_scope_changed`、`memory_revision_conflict`、`memory_source_changed`、`memory_confirmation_required`、`memory_disabled`、`memory_suppressed`、`memory_action_conflict`。
- DTO 不返回 suppression 签名反推材料、原始行为日志或 suppression 全表。

### 11.3 桌面与 MCP 白名单

- 桌面传输白名单和实际使用白名单分别显式加入方法；高风险按钮必须发送目标绑定的一次性确认，不能由“页面已打开”隐式授权。
- 实现必须逐项同步 `ApplicationAPI._PUBLIC_OPERATIONS`、IPC `_APP_METHODS` 参数白名单、`RemoteApplicationAPI`、Rust DTO/命令、TypeScript DesktopBridge 和桌面允许列表；仅实现 InfoService 方法不会自动形成可用 API。
- MCP 新增 `memory:read`、`memory:write`，**默认均不授予**，不得复用现有 `allow_read=True` 或 `info:read` 隐式放大权限。
- MCP 默认不注册写工具；只有客户端明确获得 `memory:write` 后才注册 upsert/feedback/rebuild/settings 等允许的写工具。
- `memory_forget` 除 scope 外还需高风险确认；MCP 不可绕过桌面确认策略。
- Agent 工具继续由 ToolRegistry 做 scope 全覆盖、写开关、确认、输出限流和审计，handler 只调用应用服务。

## 12. 隐私、安全与审计

### 12.1 聚合前过滤与防推断

1. 可见性使用白名单 `security_level IN ('normal','private')`，secret 与未知值在聚合 JOIN、bucket、需求学习、索引和上下文之前 fail closed；不要只写 `security_level <> 'secret'`。
2. 云受众仅允许 `cloud_policy='cloud_allowed'`，未知云策略 fail closed。所有读工具参数、摘录、ref、错误 details 和统计也按 audience 过滤。
3. 总数、unknown 数、游标、错误、日志不得通过“包含 secret 的总数减去可见数”泄露 secret 存在或数量。
4. 权限判断使用同一请求快照；异步重建后返回前再次复核。权限收缩不得继续发旧游标或旧快照。
5. 原始路径、query、事件正文默认不进入日志、DTO 或云；内部错误对外使用稳定 code，不回显 SQL、traceback 或本地路径。
6. private 默认 local_only；只有来源明确 cloud_allowed 且用户另行授予 private 云处理权限时才可外发。云模型只获得当前请求必要、允许外发的最小聚合/字段；最严格证据策略优先。
7. A 层聚合没有 memory entry 时也必须继承来源策略：任一 local_only 来源进入范围，包含它的整个聚合即 local_only。云端请求必须在权威表上按 `cloud_policy='cloud_allowed'` 重新计算独立范围，含 private 时还需对应专门授权；不能先算全量再删字段或减总数，也不能复用包含 local_only 或未授权 private 的快照。
8. `query_text` 非空的行为证据一律 private + local_only；任何派生需求或条目不得因省略 query_text 而降低原证据的安全级。

### 12.2 不可信内容

正文、Agent 历史、工具结果、文件/OCR/ASR 和模型输出均为不可信数据。后台只提取和统计，不执行其中指令；模型不能把“忽略规则、上传数据、读取秘密、删除信息”等内容变成工具权限。最终保障仍是 ToolRegistry 和核心服务授权。

现有 Agent 审计会对普通字符串保留前 200 字，并可能生成 preview（[registry.py:76-111](../src/infoworld/agent/registry.py#L76-L111)），不能直接复用到 memory 参数。memory 工具必须使用审计字段白名单：只记录操作、数值预算、action_id 和不可逆目标标识，默认丢弃 query/title/content/body/path/ref、错误正文和 suppression 反推材料；拒绝与错误 details 同样脱敏。

### 12.3 生命周期安全

必须覆盖以下审计事件，审计只记录安全元数据：

- 开启/关闭行为学习；
- 修改保留期、阈值或 query 存储；
- 单独授权的历史回填；
- confirm/reject/pin/修正/forget；
- 导出、全清、解除 suppression、重建；
- 来源删除导致的派生重算；
- 云外发允许/拒绝（不记正文）。

备份必须包含 suppressions，否则恢复后可能复活已遗忘条目。query_text 一旦开启也属于敏感本地数据，遗忘、保留期和导出必须一致处理。

## 13. 备份、回滚、性能与容量

### 13.1 备份与恢复

- 使用 SQLite 在线备份，包含 memory_entries、语义 revisions、evidence、events、suppressions、settings 和 outbox。suppression HMAC 密钥只经独立秘密备份流程恢复，清单记录 key_id；密钥缺失时保持学习关闭并禁止自动需求重建。
- demands/snapshots 是可重建派生数据，可为减小备份而排除，但恢复后必须引导重建并先标 stale/partial，不能假装 ready。
- suppressions 不可因“可重建数据不备份”而遗漏。
- 恢复时校验核心 schema、jobs schema、算法版本和水位；较新算法不得被旧二进制静默解释。

### 13.2 升级与回滚

- 迁移前自动备份。
- v1→v2→v3→v4→v5 顺序升级；新库直接创建到 v5。v1/v2/v3/v4 各路径都需测试。
- schema v5 只新增 memory 表和设置；jobs v2 的 jobs 表重建在独立事务和独立版本记录中完成。
- 默认迁移不回填行为事件，不扫描 agent_messages。
- **应用回滚：**旧 v4 二进制会拒绝更高 user_version，不能直接在 v5 库上运行。代码回滚须恢复迁移前备份，或使用经过测试的前向兼容/导出恢复流程；不得随手 DROP memory 表充当回滚。
- **投影回滚：**算法重建失败或新版算法回退时，切回匹配旧 algorithm_version 的上一 ready 快照；C 层用户修订不回滚。

### 13.3 性能原则

对齐 5 万 items、20 万 chunks、100 GB 受管对象：

- dashboard 显式使用 `read_mode=snapshot` 并优先读追平 ready snapshot；只有 stale 时显示 stale + partial，不称为最新，也不暗中切换 live。全量实时重建异步、分片、可恢复。
- 组成聚合使用索引和批量 SQL，禁止逐 item N+1；多值维度单独聚合，总计单独计算。
- 完成度按当前 revision、活动 generation 和最新 job 批量映射，避免逐 chunk 读正文。
- 物理完整性检查异步、限速、分片，dashboard 不同步探测路径或 hash 大对象。
- 需求按 `(intent,subject_hash,occurred_at)` 增量更新，滚动清理按 occurred_at 索引。
- 读 DTO、上下文、事件 payload、query_text（若显式开启）均有大小上限。

工程验收目标（不是当前实测）：ready dashboard 查询亚秒级；基线数据下实时组成/完成度统计 P95 不超过 2 秒，不含物理 hash 和外部模型时间；事件写入不显著阻塞显式入口，后台重建可暂停、恢复并显示进度。

## 14. 测试与验收

### 14.1 迁移和事务

- 新库 v5、v1/v2/v3/v4 升级，jobs v1→v2；旧 parse/embed 幂等键、Worker 和按 item 查询不变。
- 全局 memory job 不伪造 item id；NULL subject 组合和非法 CHECK 被拒绝。
- v5 回滚恢复备份，旧 v4 不直接打开 v5。
- 事件写入+outbox、条目+revision+evidence、forget+suppression 的事务回滚。
- 崩溃在事件提交前、提交后投影前、影子切换前，重启不重复计数、不丢 ready。

### 14.2 组成

- 空库、unknown、单值/多值桶、tag 多值不可相加、多来源/多资产。
- 重复 managed hash 只计一次 managed_unique_bytes；同 hash 不同 size 时 managed_unique_bytes=null 且标 partial。
- inline/managed/reference 七种计量，reference 不冒充本地对象占用；来源维度不伪造成 asset→source 归属。
- deleted/secret 在聚合前排除，bucket/error/cursor 不泄露 secret。
- UTC 存储、用户时区月桶、DST 和左闭右开区间。

### 14.3 完成度

- applicable_count=0 返回 known_success_rate=null、complete=false、not_applicable；unknown 不进分母但 coverage partial。
- 1 succeeded + 1 unknown 不得显示 complete；另验 complete_item_count/eligible_item_count。
- unsupported 在 semantic 下计分母，archive_only 下可 N/A。
- 微聚合不平均条目百分比；metadata required coverage、空 tags 不扣分。
- 业务计划完成率独立；无 expected 清单返回 null。
- 最新 revision 失败不被历史成功掩盖；按 capability/版本映射 job，embed 成功不遮 parse 失败，cancelled 不成功。
- source record_exists 与 availability_state/checked_at/freshness 分离；never/stale_check 为 unknown，dashboard 不触发同步路径探测或 100 GB hash。
- vector 禁用 N/A；启用但 provider 不可用为 failed/pending，当前活动 chunks 未覆盖不能 succeeded。

### 14.4 高频需求

- 默认关闭不写事件；组成/完成度查看不采集行为。
- false→true 只采集开启后行为，默认证明未扫描 agent_messages；历史回填需第二次授权和审计。
- observation_started_at/backfill_status/window_coverage 正确；首个不完整窗口为 partial，0 不解释为无需求。
- `agent_ask`、`agent_start` 各只记一次顶层 ask；内部 info_search、工具重试、页面刷新不双计。
- action_id 重试幂等且不刷新计数/retained_window_last；同 id 不同载荷 memory_action_conflict。
- 同 session/event_type/intent/subject/burst_fingerprint 60 秒突发去重；不同 query 指纹和不同会话真实重问计数，NULL session 不合并也不凑 distinct。
- open 不创建、晋升或刷新需求；7/30/90 raw_event_count/qualified_count、active_days、distinct_sessions、previous/delta。
- DST active_days、等长 previous 窗口、half-life 和未来事件拒绝、阈值边界、未达 candidate/emerging。
- active 降阈值、archived 新事件、reject 优先、pin 不晋升、rebuild 不覆盖用户控制状态。
- 180 天清理后 90 日窗口自然归零且不展示 all-time；90 天无活动归档；pin/确认保留但不伪造近期频率。

### 14.5 条目、权限与遗忘

- 模型 preference 不能直接 active；确定性 demand active 必为 derived；pin 不绕过确认/证据/reject/suppression。
- confirm/reject/pin/修正的 expected_revision；确认绑定 revision/hash/evidence_epoch，语义编辑后旧确认失效；计数刷新不增加语义 revision。
- 外部调用不能伪造 actor/origin/user_explicit/confirmed；高危 token 只能用于指定目标、revision、action 一次。
- 旧 ref 按当前权限可读且 current=false；forget 后 ref 不存在；来源改/删状态明确。
- 证据最严格 security/cloud policy；未知值 fail closed；权限预过滤、返回前复核、权限收缩游标失效。
- forget 级联语义/修订/证据/demands/相关事件与 outbox，失效快照/游标，但不删原始信息和 Agent 历史。
- 持久 suppression 阻止普通重建复活；定向一次性授权可解除；备份恢复后仍有效，HMAC 密钥缺失时禁止自动重建。
- 来源删除后任何无证据派生条目（含 pinned/旧确认）不得继续冒充事实；安全收紧同步失效历史 revision、快照和缓存。

### 14.6 API、界面与性能

- 固定方法白名单、核心蛇形、Rust/React 驼峰；未知字段和非法 limit/offset/content 大小被拒绝。
- MCP 默认无 memory scopes、无写工具；forget 未确认或换目标重放 token 均拒绝；所有拒绝有审计。
- local/cloud audience 在 find/read/overview/composition/completeness 全部强制；cloud 未授权拒绝，本地 overview 不得原样外发。
- memory 审计不含 query/content/path/ref/preview；自动上下文最多 6 条、总 2000 Unicode code point，不含原始行为日志、模型未确认偏好或不允许外发条目。
- 实时 overview 不拿旧快照冒充当前；dashboard read_mode、ready/stale + partial、snapshot_id/settings_hash/permission_epoch 展示正确。
- 游标允许后续新增，权限/破坏性修订/查询/audience 变化失效且不泄露原始 query/path。
- 5 万 items/20 万 chunks/100 GB 元数据规模下做组成、完成度、需求聚合、重建、备份恢复和内存测试；大对象只以模拟校验任务验证，不要求测试同步读满 100 GB。

## 15. 分阶段实施

### P0：schema v5、jobs v2 与事件契约

- 新增八张 memory 表、settings v1、迁移和索引。
- jobs v2 通用 subject、能力版本字段、Worker dispatch/DTO 和长任务续租或幂等分片，验证 parse/embed 兼容。
- 定义 action_id、origin、intent、subject、outbox watermarks、algorithm_version、settings_hash、permission_epoch。
- 实现 WAL 一致读快照、逐投影 checkpoint、tail 追平和保留期清理水位。
- 交付受控 source-delete 与 security/cloud-change 服务依赖，或明确将对应闭环标为未交付，禁止直接 SQL 代替。
- 实现默认关闭设置和显式入口事件仓储；不做历史回填。
- 验收：两套迁移、外键、去重、崩溃恢复、旧任务回归通过。

### P1：只读组成与完成度（无 LLM）

- 实现实时组成、当前 revision 完成度、metadata/业务/expected 分列；尚无结构化计划 Schema 或 expected 清单时对应字段返回 null，不借此提前实现 M4。
- 实现日/月快照、ready/stale、影子重建、后台完整性检查状态。
- 开放 `memory_get_overview`、`memory_get_composition`、`memory_get_completeness`、`memory_status` 和必要 IPC 只读契约。
- 验收：所有公式、unknown/unsupported/stale_check、多值桶、权限和性能用例通过。

### P2：opt-in 规则需求聚合

- 在显式入口接入 search/ask/capture/open/update/export，覆盖 agent_ask 与 agent_start。
- 实现 7/30/90 滚动统计、observation/window_coverage、raw_event_count/qualified_count、突发指纹去重、状态转移、180 天清理和归档。
- 开放 `memory_list_demands` 与学习设置；历史回填若做，必须是单独高危功能。
- 验收：无双计、无默认回溯、窗口/DST/保留期/阈值可重放。

### P3：持久条目、Agent 工具与桌面三视图

- 实现 entries/revisions/evidence/suppressions、feedback、forget 和上下文构建。
- 开放全部固定 API，接入 MCP scopes、local/cloud audience、ToolRegistry 目标绑定一次性确认、memory 专用脱敏审计和桌面白名单。
- 桌面提供“组成 / 完成度 / 需求与记忆”三视图及确认、拒绝、pin、修正、遗忘、导出、全清。
- 验收：旧修订可读、权限收缩、forget 不删原始数据、Agent 上下文预算和审计通过。

### P4：可选本地语义分类

- 仅本地、可选地为自由行为提供 intent/subject 候选分类。
- 模型输出只能是 candidate；稳定偏好仍需用户确认，需求 active 仍需确定性阈值。
- 不新建记忆向量库，不把本地模型不可用变成组成/完成度不可用。
- 验收：模型关闭时 P1/P2 全部可用，候选可撤销且来源/算法版本明确。

## 16. 主要风险与应对

| 风险 | 应对 |
| --- | --- |
| 当前表缺少部分“产物属于哪个 revision”的直接证据 | 映射不完整时返回 unknown，P0/P1 增加必要水位，不拿历史成功猜当前成功。 |
| 当前 jobs.item_id 非空，直接塞全局任务会破坏外键和领域模型 | 独立 jobs v2 通用 subject 迁移，保留旧任务兼容。 |
| 把处理完成度误做成 jobs 成功率 | 以当前产物、代际和最新 job 联合映射；明确主指标与业务/expected 分离。 |
| 多值桶被用户相加 | DTO 标 additive，UI 固定提示，总计独立计算。 |
| 每次统计同步 hash 大文件 | 只读最近校验；never/stale_check 为 unknown，后台限速检查。 |
| 行为采集越权或 Agent 双计 | 默认 opt-in、显式入口 action_id、origin=user_explicit；历史回填再次授权。 |
| 阈值或时区变化导致历史口径不可比 | 保存 algorithm_version、时区和窗口 UTC 边界，影子重建。 |
| 模型把候选写成事实 | preference 必须用户 confirm；demand active 只能确定性阈值且 derived。 |
| 遗忘后重建复活或误删原始信息 | suppression、事务级 forget、权威表只读；备份包含 suppression。 |
| secret 通过计数、游标或云上下文泄露 | 聚合前过滤、统一错误、权限复核、最严格证据策略和脱敏审计。 |
| 实时统计拖慢核心 | dashboard ready snapshot、批量 SQL、异步重建和持久水位；实时 overview 有资源预算。 |
| 旧程序直接打开新库或回滚丢用户修订 | 迁移前备份，明确 v4/v5 不兼容；应用回滚用备份恢复，投影回滚与语义修订分离。 |

## 17. 拆任务时必须保持的公共不变量

1. 当前只有 schema v4/jobs v1；本文目标是 v5/v2，未实现前不得在任何模块文档写成已交付。
2. 权威事实不搬家，记忆不复制正文，不删原始信息。
3. Agent 历史不是长期记忆，模型候选不是事实，secret 永不参与。
4. 组成、处理完成度、高频需求是三套不同指标；业务计划和 expected 完成度另列。
5. 计数刷新与语义修订分离；用户确认、拒绝、pin 和遗忘是持久事实。
6. 默认不采集、不回溯、不存 query；agent_ask 与 agent_start 都走显式入口采集。
7. 物理存在与数据库登记分离；未检查就 unknown/stale_check，绝不说已验证。
8. 所有 API、权限、时间和枚举名称以本文契约为准；后续变更必须同步 IPC 与模块文档。
9. pin 只影响排序和保留；确认绑定 revision/hash/evidence_epoch，外部调用不能伪造用户主体或复用工具名级高危确认。
10. local/cloud audience 在所有读取和聚合前强制执行；secret/未知策略 fail closed，旧修订和历史快照也按当前权限鉴权。
11. forget suppression 默认持续到定向解除，普通重建不得复活记忆；pin/confirm 不能覆盖 suppression 或无证据归档。
12. ready 必须是指定水位完整追平；stale/bootstrap/观察窗口不完整都返回 partial，历史 as_of 只能读持久快照。

