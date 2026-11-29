# 后台知识整理 Agent 设计：静默分类、标签与持久会话

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 该能力尚未实施；其 Python 时期的前提已随 M8 删除，当前 Rust 核心没有对应实现。

> 状态：**目标设计，尚未实施**。本文不表示当前代码已经具备这些能力。
>
> 现状基线：2026-11-28 当前工作区，核心 schema v7（独立 `items.format`）、jobs schema v2、`rag_settings` v2；本设计目标为核心 schema v7、jobs schema v3。若上游迁移合入顺序变化，核心目标版本随已合入版本顺延，逻辑契约不变。
>
> 相关文档：[总体设计](information-butler-design.md) §8、§11、§12，[Agent 历史设计](agent-history-design.md)，[RAG/Agent/MCP 设计](rag-agent-mcp-design.md) §4.5，[多提供商设计](ui-multi-provider-design.md)，以及模块文档 [jobs](modules/jobs.md)、[agent](modules/agent.md)、[parsing](modules/parsing.md)、[storage](modules/storage.md)、[rag](modules/rag.md)。

## 1. 背景与问题

InfoWorld 已有持久任务队列、确定性分类、Agent 工具注册表、前台流式会话历史和多提供商设置，但这些能力尚未组合成后台知识整理闭环：

| 现有能力 | 当前边界 | 本设计要补齐的内容 |
| --- | --- | --- |
| `classify_item` 在收入/解析后生成类别与标签 | 固定规则，不参考库内已有分类体系或相似条目 | 在保留规则基线的同时，由受限 Agent 生成语义分类建议 |
| `jobs` 持久队列、租约、重试、取消和恢复 | 没有 Agent 任务；单 Worker 顺序执行；完成操作缺少 fencing token | 新增 `organize_item`、独立 Agent worker lane、带 fencing token 的租约 |
| `AgentEngine` 有界工具调用循环 | 工具结果与中间 assistant 消息主要在内存；事件回调失败会被忽略 | 增加强一致的语义轨迹持久化钩子，不能把 UI observer 当审计日志 |
| `agent_sessions` / `agent_messages` | 只保存 `user` 与最终 `agent` 消息 | 保存 system/user/assistant/tool 的完整语义过程，同时保持旧 DTO 兼容 |
| `ToolRegistry` 的 scope、写权限、确认和审计 | 前台固定只读；没有按场景选择工具的配置模型 | 会话与后台分别配置工具白名单，配置不能扩大场景权限上限 |
| `rag_settings.providers` | 前台 Agent 跟随活动提供商 | 后台任务可固定 provider + model，并对每次运行保存非秘密配置快照 |
| `items.category` / `tags_json` | 无来源、人工锁、建议状态；通用更新会递增 revision | 增加来源与人工锁，自动写入具备乐观并发、审计和幂等语义 |

### 1.1 对旧安全约束的局部修订

总体设计 §11.4 当前写有“后台任务只提取信息，不根据正文自动调用 Agent 工具”。本设计对这一条作**显式、局部修订**：

- 只有核心创建的 `organize_item` 系统任务可以启动后台整理 Agent；正文、网页、OCR、工具结果不能自行创建任务或扩大任务能力。
- 后台模型只能使用配置白名单内的**只读参考工具**，不能获得通用 `info_update`、收入、删除、Shell、SQL、任意文件或联网工具。
- 模型只产出结构化建议；唯一写入点是受信 `OrganizationService`，由它再次执行权限、词表、人工锁、修订和幂等校验。
- “后台静默”指不打断用户、不出现在普通聊天列表、不需要逐条人工确认；不指绕过云策略、隐藏任务状态或不保存审计。

其他防提示注入约束不变，且最终保障仍是工具与服务层，而不是提示词。

## 2. 目标与非目标

### 2.1 目标

1. 新输入完成规则分类后，可由后台 Agent 静默生成类别与标签建议；支持 `review` 与受控 `auto` 两种模式。
2. Agent 能参考已有类别、标签、使用频次、代表条目和与当前输入相关的其他信息。
3. 每次后台处理都有持久会话，可还原系统指令、任务输入、模型回合、工具调用/结果、建议、应用结果与错误。
4. 会话 Agent 和后台 Agent 的可用工具分别配置；后台整理任务可单独选择模型，也可跟随活动提供商。
5. 每次任务都有明确的非秘密配置快照；已开始的 attempt 不暗中换模型、换工具或扩大权限。尚未开始/重试时若 provider 非秘密配置已变化，则明确失败并要求重跑，绝不拼接旧端点与新密钥。
6. 人工分类优先；模型不可用、输出非法、修订冲突或云策略不允许时，不破坏原文与既有规则分类。
7. 任务在重启、崩溃、取消、租约重领和重复入队后仍能收敛，不重复应用分类变更。

### 2.2 非目标（首轮）

- 不让后台 Agent 修改标题、正文、摘要、独立 `format`、安全级或云策略，不开放删除和批量通用更新；`format` 继续由规则/解析器维护。
- 不自动创建并启用新类别/新标签；新词只作为建议保存，避免模型污染共享词表。
- 不构建新的关系图谱。首轮“关联信息”指混合检索得到的相似条目、共享分类/标签及其证据；显式 `related_to` 可在以后接入。
- 不把所有前台流式运行迁移到新持久运行表；现有前台内存热路径和旧历史 DTO 保持兼容。
- 不引入任意第三方插件工具、任意 scope 文本或自定义可执行 handler。
- 不用模型自报置信度代替评测，也不承诺首轮自动分类准确率。

## 3. 核心决策与术语

### 3.1 核心决策

1. **规则基线 + Agent 建议**：`classify_item` 仍是离线保底；Agent 失败不会清除规则结果。
2. **建议与执行分离**：模型不调用写工具。受信 runner 校验建议后，经应用服务原子提交。
3. **一个任务一个持久会话**：重试沿用同一 `job_id`、`session_id`、`run_id`，不同 attempt 追加到同一轨迹。run 内部 `attempt_seq` 只增不减，不能使用会被 `retry(reset_attempts=True)` 清零的队列 attempts 作为永久事件代际。
4. **完整语义轨迹而非 token 增量**：保存每个模型消息和工具结果，不保存每个流式 delta，控制体量并可重建消息列表。
5. **场景权限上限 + 用户白名单**：配置只能在场景允许集合内减少工具，不能通过配置提升 scope、写权限或绕过确认。
6. **模型与工具按任务快照**：保存非秘密 provider、model、采样参数、工具和策略版本；API Key 只在执行时从 `SecretStore` 读取。
7. **独立 Agent lane**：慢 LLM 不阻塞 parse/embed/memory；数据库事务不覆盖模型网络调用。
8. **人工锁与字段级应用**：类别和标签分别记录来源与锁；人工修改对应字段后，后台不得静默覆盖。
9. **任务成功不等于已修改条目**：`succeeded` 的 outcome 可以是 `applied`、`proposed`、`unchanged`、`skipped_policy` 或 `superseded`。

### 3.2 术语与版本

| 名称 | 含义 |
| --- | --- |
| `input_revision` | 入队时绑定的条目修订，表示“要整理哪一版输入” |
| `base_revision` | 本次应用前再次读取并用于乐观并发比较的修订 |
| `classification_version` | 分类投影的独立版本，规则、用户或 Agent 改变 category/tags，或用户改变锁/确认状态时递增 |
| `decision` | 一次任务最终形成的结构化分类决定，含建议、证据、前后值和应用状态 |
| `context_hash` | 本次 attempt 实际发送上下文描述的哈希，用于审计，不作为权限凭证 |
| `config_hash` | 有效模型、工具、提示词与整理策略快照的规范化 JSON 哈希 |
| `fencing_token` | 每次领取任务递增的租约代际，阻止旧 Worker 完成新 attempt |

`input_revision` 与 `base_revision` 不能混用：前者保证任务幂等，后者防止覆盖并发修改。**后台自动分类是派生元数据，不递增 item revision，也不复制规范正文**；应用时同时比较 base revision、分类基线/classification version。这样从机制上避免自触发和重复嵌入，用户显式编辑仍沿用现有 `update_item` 的语义修订契约。

## 4. 总体架构

```text
文本 / URL / 文件解析完成 / 标题或正文变化
                 │
                 ▼
       classify_item 规则基线（始终可用）
                 │
                 ▼
 收入事务写 organization_intents（模型故障不影响原文保存）
                 │
                 ▼
 OrganizationDispatcher
  同一事务：intent→dispatched + job + session + run + 配置快照
                 │
                 ▼
       专用 Agent Worker Lane（仅 organize_item）
                 │
                 ▼
 ReferenceContextBuilder
  目标快照 + 已有类别/标签 + 相似条目 + 代表样例 + 云策略过滤
                 │
                 ▼
 AgentEngine（只读工具白名单、固定 provider/model 快照）
                 │  强一致 TraceWriter：assistant 先落库，再执行工具
                 ▼
       ClassificationDecision JSON（模型只提建议）
                 │
                 ▼
 DecisionValidator
  Schema / 词表 / 证据 / 置信度 / 人工锁 / input/base revision / fencing
                 │
       ┌─────────┴──────────┐
       ▼                    ▼
 仅保存 proposal       InfoService 专用分类应用方法
                            │
                            ▼
             同一事务：分类投影 CAS + decision(actor=agent)
                       + classification_state/version
                       + run 完成事件 + job succeed
```

前台会话 Agent 继续由 `agent_ask` / `agent_start` 进入，但工具注册表由同一份 `agent_settings.conversation.tools` 构造；它不经过 `organize_item` 队列，也不获得后台专用上下文。

### 4.1 模块职责

| 模块 | 目标职责 |
| --- | --- |
| `jobs/` | `organize_item` 类型、jobs v3、fencing token、领取/续租/完成守卫；不解释分类提示词 |
| `agent/` | 可配置工具工厂、模型无关的工具循环、强一致 trace hook、运行与事件仓储 |
| `organization/`（建议新增） | 整理意图 Outbox、入队、参考上下文、输出契约、决定校验、结果查询和 runner |
| `services/` | 唯一写入门面；以双基线 CAS 原子应用派生分类、维护来源与独立审计，协调任务完成 |
| `storage/` | 核心 schema v7、一致读、词表聚合和分页读取；不直接暴露给模型 |
| `rag/` | 复用混合召回与 provider 适配；模型按 provider id 构造，不复制密钥 |
| `runtime/` | 普通 worker 与 Agent worker 的生命周期、唤醒和停止 |
| `api/ipc/desktop` | 设置、任务 outcome、处理轨迹和人工复核入口；所有核心字段仍用 snake_case |

## 5. 触发、入队与完整生命周期

### 5.1 触发规则

| 触发 | 何时入队 | 说明 |
| --- | --- | --- |
| 文本收入 | 文本、FTS、分块、revision 与规则分类提交后 | 收入事务同时写整理意图；后续模型/入队故障不影响已保存原文 |
| 文件收入 | 当前 revision 的规范文本首次解析成功后 | 解析提交事务同时写整理意图；解析失败不启动语义整理，不能对空正文伪造成功 |
| URL 收入 | 元数据提交后，可选 | 首轮只依据标题与来源类型，不联网抓取；可配置关闭 metadata-only 整理 |
| 标题/摘要/正文变化 | 用户提交产生新输入 revision 后 | 重新整理未锁字段；只改分类/标签不触发 |
| 手工“重新整理” | 用户显式调用 | 生成新 request id；可选择 `review/auto` 和模型覆盖，配置变化时形成新 config hash |
| 全库回填 | 显式管理操作 | 分批、低优先级，默认 review；不得因升级自动扫描全库 |

自动触发只在 `organization.enabled=true` 时生效。默认 `enabled=false`、`mode=review`、`allow_cloud=false`，避免升级后静默调用模型。关闭 enabled 会取消尚未 dispatch 的自动 intent；已 dispatch 任务可按原快照完成或显式取消，手工整理不受 enabled 限制，但仍受目标及参考条目的云策略约束。

以下行为不得触发新任务：Agent 自己应用分类、规则刷新分类、接受/撤销建议、仅修改视图、嵌入完成、会话读取。

### 5.2 整理意图、入队原子性与幂等键

收入/解析/用户更新事务只额外写 `organization_intents(status=pending)`，不直接在业务事务里构造 provider 或依赖任务执行。Dispatcher 在后续短事务中把 intent 标为 dispatched，同时创建 job/session/run；若该事务失败，intent 保持 pending，由后续调度继续，不会在收入提交后因一次入队失败而永久漏处理。手工 `organize_item` 也先写 intent，再立即尝试 dispatch。

建议任务类型为 `organize_item`，属于 `subject_type=item`，`item_id=subject_id`，`item_revision=input_revision`。默认幂等键：

```text
organize_item:<item_id>:r<input_revision>:<algorithm_version>:<config_hash_prefix>:<request_key>
```

- `algorithm_version` 覆盖提示词、参考上下文和决定校验的兼容版本；配置 hash 覆盖有效模型、工具和整理策略。自动任务的 request key 固定为 `auto`；手工任务使用调用方 `request_id` 的定长哈希，允许同输入同配置在参考资料变化后显式重跑。
- intent 对 `(item_id,input_revision,config_hash,request_key)` 唯一，job 继续使用完整幂等键；重复收入、重复 dispatch 或相同 request id 重试返回既有任务，不创建第二个会话。相同 request id 携带不同模式/模型/输入则报请求冲突。
- 普通 `retry_job` 保留原快照和幂等键；“按当前配置重新整理”通过 `organize_item` 创建带新 request id 的 intent/任务，旧失败任务保留用于审计。
- 配置变化不自动回填旧条目，只影响之后的新 intent 或显式重跑。

Dispatch 事务创建/更新：intent→dispatched、job、`agent_sessions(kind=background)`、`agent_runs`、简短的 `agent_messages(role=user)` 系统任务投影，以及非秘密配置快照。核心表不能对后初始化的 `jobs` 建外键，因此 `job_id` 使用唯一索引和事务一致性，不制造循环建表依赖。后台 user 投影明确表示“系统整理任务”，不是伪造一次真实用户提问。

### 5.3 单次 attempt

1. 以 `(job_id, fencing_token)` 领取任务，写入 `attempt_started`。
2. 读取目标；不存在/已删除/secret 则形成明确跳过或失败，不调用模型。
3. 若已有相同 `job_id` 的已应用 decision，直接收敛成功，不再次调用模型或产生新 classification version。
4. 若当前输入已过期，记录 `superseded`；不得拿旧建议覆盖新修订。
5. 在一致读快照中构建参考上下文，记录 `context_hash` 后关闭快照；模型调用期间不持有数据库事务。
6. 持久化 system/user 消息，再调用快照指定的 provider/model。
7. 每个 assistant 消息（含完整 tool calls）先持久化，再执行对应只读工具；工具结果持久化后才进入下一模型回合。
8. 解析唯一 JSON 建议并执行决定校验。低置信度、非法新词或 review 模式只保存 proposal。
9. 可应用时在单个写事务中完成分类投影 CAS、decision、classification_state/version、run 和 job；所有操作检查 fencing token。
10. 后台分类不改变正文、标题、FTS 或 chunk，因此不复制文档、不重跑 OCR/解析、不刷新嵌入，也不触发新的整理任务。

后台 runner 显式使用 LLM profile，禁止 `AgentService.auto` 在无 provider 时退回 deterministic 后冒充模型分类。内部执行结果需保留结构化的 `provider_error_code/retryable` 供队列映射，不能只靠现有 `llm_unavailable` 文本状态猜测是否重试；公开旧 Agent 状态和错误 envelope 保持兼容。

首轮恢复采用“新 attempt 从最后完整消息边界重放当前回合，或从头重跑该任务”的简单策略，不做 socket/token 续传。实现可优先选择从头重跑：只读工具允许重复，旧 trace 保留，最终 decision 以 job 幂等；半个流式 assistant 只能标记 partial/interrupted，不能当作完整消息送入下一回合。

### 5.4 outcome 与任务状态

| outcome | job 状态 | 条目是否变化 | 含义 |
| --- | --- | --- | --- |
| `applied` | `succeeded` | 是 | 全部可写字段应用成功 |
| `partially_applied` | `succeeded` | 是 | 一个字段被锁/仅需提议，另一个字段应用；逐字段结果存 decision |
| `proposed` | `succeeded` | 否 | review、低置信度、新词或证据不足，只保存建议 |
| `unchanged` | `succeeded` | 否 | 建议与当前值相同，或所有目标字段均被人工锁定 |
| `skipped_policy` | `succeeded` | 否 | 目标/提供商云策略不允许，未发送目标内容 |
| `superseded` | `succeeded` | 否 | 输入 revision 已过期；由新输入任务接管 |
| 无 | `retry_wait` | 通常否 | 临时网络、超时、限流或可恢复存储错误 |
| 无 | `failed` | 否 | 配置缺失、持续非法输出、轨迹写入失败或重试耗尽；保留规则分类 |
| 无 | `cancelled` | 未提交部分不生效 | 取消与提交通过同一组状态/token 条件竞争，取消后不能再应用 |

`list_jobs/get_job` 对整理任务补充 `session_id`、`run_id`、`decision_id` 与 `organization_outcome`，避免把 `succeeded` 错显示成“已修改”。

## 6. jobs v3、调度与崩溃恢复

### 6.1 fencing token

当前 jobs v2 只按 `job_id + status` 完成状态更新；旧执行者可能在租约被重领后误操作新 attempt。jobs v3 增加持久化 `fencing_token INTEGER`（NULL 表示没有有效领取者）及单调 `claim_seq`：

- 每次 `claim_next` 在同一事务中递增 claim seq、把其正值作为新 token，并把 `(job, token)` 交给执行上下文。token 与 run-local attempt seq 都不得随队列 attempts 清零而回退。
- `renew_lease`、`update_progress`、Agent trace 写入、decision 应用、`succeed`、`fail` 均以 `id + running + fencing_token` 为条件。
- 过期回收、取消和终态使旧 token 失效并清空有效所有权；旧 Worker 即使在网络调用后才返回，也不能写事件、应用建议或完成新 attempt。
- token 不出现在模型参数、普通任务 DTO 或错误消息中，它不是用户输入，也不是权限绕过凭证。
- v2→v3 采用保留旧行的表重建，更新 item 类型 CHECK、保留幂等键/状态/attempts/时间戳，逐行计数并在单事务中提交。旧 running 行迁移为 NULL token，不能被新 Worker 直接完成；等原租约到期回收后再领取，不能启动时伪造所有权或全部强行改 queued。

### 6.2 独立 worker lane 与资源预算

- 普通 `WorkerScheduler` 排除 `organize_item`，继续处理 parse/embed/memory。
- 新 `AgentWorkerScheduler` 只领取 `organize_item`，首轮并发固定为 1；之后可按本地模型、远程 provider 分别设置并发预算。
- Agent 默认低优先级，不抢占正在执行的解析；文件必须先有规范文本再整理。
- 模型调用、工具检索均在数据库写事务之外；只在短事务中写轨迹、续租和提交结果。
- 每个运行启动带 token 的 heartbeat，间隔不大于租约的 1/3。续租失败或 token 失效会设置取消标志；provider 在流式读取与步骤边界协作停止。
- `InfoService.cancel_job` 对整理任务在同一事务设置 job cancelled 与 run `cancel_requested`；Engine 的 cancel 回调查持久状态/受信取消标志，不依赖内存 RunRegistry。已提交的应用不能借取消回滚。
- 核心停止时先请求 Agent lane 取消并等待有界时间，再停止普通 lane 和关闭数据库。socket timeout 仍是最后的硬边界。

### 6.3 恢复边界

| 崩溃位置 | 恢复行为 |
| --- | --- |
| 收入事务前/中 | 原文与 intent 整体回滚；不留下半笔收入 |
| intent 已提交，dispatch 前/中 | 原文保留，intent 保持 pending；后续 dispatch 幂等创建 job/session/run，不产生孤立会话 |
| 模型请求前，提示已保存 | 租约过期后重试；同一会话追加新 attempt |
| provider 已调用，assistant 尚未保存 | 不产生工具副作用；重试可再次调用模型，轨迹保留真实中断点 |
| assistant 已保存，只读工具执行前/后 | 工具可安全重读；不得重复执行写工具，因为后台没有写工具 |
| 建议已保存，应用事务前 | 重跑校验或复用 decision；以 job 幂等键收敛 |
| 分类应用事务中 | 分类投影、decision、classification state、run、job 同事务，要么全成要么全败 |
| 应用提交后、响应前 | 重启按 job 找到已应用 decision，直接返回原结果，不新增 classification version |
| 旧 Worker 租约过期且任务已被重领 | fencing token 拒绝旧 Worker 的轨迹、提交与完成操作 |

jobs 仍是调度事实源，`agent_runs.status` 是可恢复投影。启动及每次 worker pass 前的 reconciler 将 queued/running/retry_wait 活动态和 succeeded/failed/cancelled 终态同步到 run，并追加恢复事件，不能让会话永久显示 running。

## 7. 核心 schema v7 与会话持久化

### 7.1 表职责

**`agent_sessions` 增量修改**

- 新增 `kind TEXT NOT NULL DEFAULT 'conversation'`，取值为 `conversation|background`。
- 旧数据自动是 conversation；现有 `list_agent_sessions` 只列 conversation，响应字段和 `get_agent_session` 消息结构不变。
- 后台会话通过任务详情进入，不与普通聊天历史混排。

**新增 `agent_runs`**

- 标识与关联：`run_id` PK、`session_id` FK、`job_id` 唯一且可空、`purpose`、`target_item_id`、`input_revision`。
- 状态：`status`、`outcome`、`current_attempt_seq`、`cancel_requested`、`error_code`、`created_at/started_at/finished_at/updated_at`。`current_attempt_seq` 在每次有效领取时递增，不随队列 attempts 清零。
- 快照：`provider_id`、`model`、`config_snapshot_json`、`config_hash`、`tool_snapshot_json`、`prompt_version`、`algorithm_version`。
- `config_snapshot_json` 可含完整非秘密 provider 构造参数，以便配置列表后来变化时仍能解释任务；不得含 API Key、环境变量值或密钥指纹。

**新增 `agent_run_events`**

- `event_id` PK、`run_id` FK、`sequence`、`attempt_seq`、`event_type`、`payload_json`、`created_at`。
- `UNIQUE(run_id, sequence)`，sequence 在写事务内分配；事件按 run 分页，不一次返回整段长轨迹。
- `event_type` 至少包括 `attempt_started`、`message`、`tool_started`、`decision`、`warning`、`attempt_finished`、`recovery`、`run_finished`。
- `message.payload` 使用版本化结构，支持 `role=system|user|assistant|tool`，assistant 可含 tool calls，tool 消息含 call id/name/结构化结果。

**新增 `organization_intents`**

- `intent_id` PK、`item_id`、`input_revision`、`trigger`、`request_key`、`status=pending|dispatched|cancelled`、`job_id` 可空、`config_snapshot_json/config_hash`、`created_at/dispatched_at`。
- `UNIQUE(item_id,input_revision,config_hash,request_key)` 与 jobs 幂等键对应；只保存非秘密配置和 id，不保存正文或完整 prompt。
- 收入事务只依赖 intent；dispatch 事务同时更新 intent 和创建 job/session/run。失败保留 pending，取消自动整理时可取消尚未 dispatch 的自动 intent，不影响手工显式 intent。

**新增 `organization_decisions`**

- `decision_id` PK、`job_id` 唯一、`run_id` 唯一、`item_id`、`input_revision/base_revision`、`base_classification_version/applied_classification_version`。
- `actor`、`origin`、`status`、`proposal_json`、`before_json`、`after_json`、`field_results_json`、`evidence_json`、`new_terms_json`、`confidence`、`review_actor/reviewed_at`、`created_at/updated_at`。自动建议的 actor/origin 由服务端固定为 `agent/background_job`，不由模型或 IPC 传入；用户复核另记 review 字段，不能改写原始生成主体。
- `job_id` 唯一是应用幂等的关键；同 job 重放返回同 decision，而不是再产生一次分类投影变更。
- 为保留审计，decision 与 run 不随未来条目硬删除级联丢失；只保留 item id，不复制无必要的原文。

**新增 `item_classification_state`**

- `item_id` PK、`classification_version`、`category_source`、`tags_source`、`category_locked`、`tags_locked`、`category_confirmed`、`tags_confirmed`、`last_decision_id`、`updated_at`。
- source 至少支持 `rule|agent|user|legacy`；当前值仍在 `items`，本表只描述自动化语义，避免两套当前分类值。每次规则、用户或 Agent 改变 category/tags，或用户改变锁/确认状态，都在同一事务递增 version。
### 7.2 旧消息投影与新完整轨迹

不重建既有 `agent_messages`，保留 `(session_id, sequence)` 复合唯一键及 `memory_evidence` 对它的外键引用。现有 `agent_messages` 继续只保存旧 UI 需要的 `user` 与最终 `agent` 投影：

- 后台 user 投影是短任务说明，不复制整份系统提示。
- 后台 agent 投影是最终摘要与状态；中间 assistant/tool 只放 `agent_run_events`。
- 旧 `get_agent_session` 的字段集合保持不变；新完整过程由 `get_agent_run_trace` 获取。
- 前台现有完成历史仍可为 best-effort；**后台整理轨迹是任务契约的一部分，写入失败必须使任务失败/重试，不能静默丢弃后宣称已审计**。

### 7.3 轨迹内容、顺序与上限

- 保存完整语义消息、工具参数与结果、decision 和稳定错误码；不逐条保存 text delta。
- assistant tool call 必须先于工具执行落库，tool result 必须先于下一模型回合落库。
- 默认单事件不超过 64 KiB、单 run 不超过 2 MiB、最多 2000 条语义事件；上下文与工具预算应使正常任务远低于上限。
- 超限返回 `agent_trace_limit`，在应用建议前终止；不能删除中间消息后仍自动写入分类。
- 轨迹只存本地 SQLite，不进入 FTS、向量、普通搜索、记忆学习或后续自动上下文。provider 请求头、API Key、环境变量和传输异常原文不得落库。
- 首轮不自动清理后台轨迹；保留/导出/删除策略以后作为显式数据管理功能设计，不能由内存运行表的 5 分钟淘汰规则误删持久历史。

## 8. 工具与模型配置

### 8.1 `app_metadata.agent_settings` version=1

建议结构：

```json
{
  "version": 1,
  "conversation": {
    "tool_profile": "conversation.read",
    "tools": [
      "info_search", "info_get", "info_ask", "info_job_status",
      "memory_find", "memory_read"
    ]
  },
  "organization": {
    "enabled": false,
    "mode": "review",
    "tool_profile": "organization.reference_read",
    "tools": ["taxonomy_list", "info_search", "info_get"],
    "model": {"selector": "active"},
    "allow_cloud": false,
    "auto_apply_min_confidence": 0.85,
    "max_reference_items": 6,
    "max_context_chars": 12000,
    "metadata_only": false
  }
}
```

手工任务可在入队时指定：

```json
{"selector": "pinned", "provider_id": "local_ollama", "model": "qwen3:8b"}
```

配置规则：

- `conversation` 默认保持当前 4 个 info + 2 个 memory 只读工具；后台默认只开放分类参考工具。
- `model.selector=active` 表示记录 intent 时解析并固定当时的活动提供商；`pinned` 必须在保存设置/创建 intent 时验证 provider 存在、model 非空且属于其 `enabled_models`（列表非空时）。
- 会话 Agent 首轮继续跟随活动提供商；本设计新增的独立模型选择只针对后台整理任务，不改变 RAG/active provider 的全局语义。
- `mode=review|auto`，`auto_apply_min_confidence` 只在 auto 生效；`allow_cloud` 与每个条目的 `cloud_policy` 必须同时允许。
- 未知字段、未知 profile、未知工具、非法 confidence/budget、空 model 或秘密字段（如 `api_key`）一律拒绝，不静默忽略。
- 设置损坏或新版工具缺失时 fail closed：后台 enabled 视为 false，并显示配置错误；不能回退成更大的默认权限集。

### 8.2 工具 profile 是权限上限

| profile | 可配置工具 | 固定限制 |
| --- | --- | --- |
| `conversation.read` | 当前只读 info/memory 工具 | `allow_writes=false`；scope 从实际 ToolSpec 求并集，不接受用户提交 scope |
| `organization.reference_read` | `taxonomy_list`、`info_search`、`info_get` 的后台受限版本 | 只读、绑定单目标、排除自身、限制预算；禁止 `info_ask`、写工具、通用任务控制和任意记忆写入 |

后台工具与前台同名工具可以复用服务查询，但不能直接复用未做模型受众过滤的 handler：

- `taxonomy_list`：按 kind/前缀返回既有规范词、使用次数和少量代表 item id，不返回未接受 proposal 中的新词。
- `info_search`：返回标题、类型、分类、标签、item/chunk id 与短 snippet；排除目标自身、deleted、secret 及不允许进入当前模型的条目。
- `info_get`：只返回白名单元数据和有界正文；默认不返回本地绝对路径、任意 source metadata 或完整 URL query。
- 每个 run 新建注册表，scope、actor、目标 item、job/run、模型 audience 来自受信上下文，均不是模型参数。
- 配置只决定“注册哪些已声明 ToolSpec”；同一份最终集合同时生成 ToolRegistry、AgentPolicy 和发送给 provider 的 tool schemas，不能“注册全集后仅靠 scope 拒绝”而让模型看见额外工具。`ToolRegistry.invoke` 仍执行原 scope、参数和输出上限校验，高风险确认不能通过持久配置预先勾选。
- 若 deterministic fallback 所需工具被会话配置移除，应返回明确 `agent_tool_configuration_error`，不能暗中调用未启用工具。

### 8.3 模型解析与快照

1. 保存设置只保存 selector，不复制 provider 密钥。
2. 记录 intent 时把 selector 解析成完整非秘密 provider + model 配置，连同工具、prompt/algorithm version 和策略生成快照及 `config_hash`；dispatch 原样转交该快照。
3. attempt 开始时先比较当前 saved provider 的非秘密配置与快照：一致才按快照构造专用 ChatProvider，并按 saved provider id 从 `SecretStore`/环境读取当前密钥；不把密钥写入 run/event/DTO。运行证据另存 saved provider id，不能用适配器返回的 kind（如 `ollama`）冒充它。
4. 已开始的 attempt 继续使用已构造的不可变 provider；配置后来变化不改变它。尚未开始或重试时，provider 被删除、model 被禁用、kind/endpoint/采样参数与快照不一致，均返回 `organization_model_unavailable` 并要求按当前配置重跑；不回退到活动模型，也**不把旧端点快照与新密钥组合**。
5. 普通重试沿用快照并执行上述一致性检查；“按当前配置重跑”显式创建新任务。运行间缓存以 config hash 为键，设置保存后清理对应 AgentService/provider 缓存。
6. 选择了工具但 provider 不支持工具时明确失败或按配置拒绝入队，不能静默丢弃工具后伪装同等能力。

## 9. 参考上下文构建

### 9.1 目标快照

仅收集必要字段：item id、input revision、标题、primary type、独立 `format`（只读参考）、当前规则分类、source kind、原始文件名/MIME（如有）、摘要、当前 revision 规范文本的有界摘录和 content hash。

- 不把本地绝对路径、秘密 metadata、完整来源列表或所有旧 revision 放进提示。
- URL 首轮不抓取；metadata-only 开启时也只使用明确允许的字段。
- 输入 revision、document content hash 和当前分类同时保存，便于判断建议是否已过期。

### 9.2 已有分类与标签目录

`ClassificationCatalog` 从当前 `items.category/tags_json` 构建只读快照，首轮不新增全局 taxonomy 表：

- 排除 deleted、secret、目标自身和未接受建议；远端模型场景还只统计 `cloud_allowed` 条目，避免通过词名或计数泄漏本地私有信息。
- 类别/标签按 trim、空白折叠、去前导 `#`、NFC、casefold 归一；展示名取使用频次最高的既有形式，并列稳定。
- 默认注入最多 50 个类别、100 个标签的名称与使用次数；`taxonomy_list` 可按前缀/相关性补查，不把整库塞进 prompt。
- 代表条目优先取用户分类或 confirmed=true 且与目标相似的条目，其次才是未确认 rule/agent 分类；legacy 不冒充人工确认。
- 只有当前已使用或被用户明确接受的词才可自动应用。proposal 中出现的新词不进入目录，也不自动创建共享分类。

### 9.3 关联条目与证据

1. 用标题、摘要和短摘录构造受现有查询词数限制的查询，调用 hybrid search；向量不可用时保留 FTS 并记录 degraded，而非称为“无关联信息”。
2. 排除目标自身、旧 revision、deleted、secret 和重复 content hash；远端场景逐条执行 cloud policy 预过滤，snippet 也不能例外。
3. 默认最多 6 个关联条目、每条最多 2 块，总上下文默认 12000 字符；优先同时覆盖“高相似”与“候选词代表样例”。
4. 初始上下文包含有界 snippet；需要更多正文时由模型调用受限 `info_get`，仍执行相同过滤和预算。
5. 给每个证据分配局部 evidence id，并保存真实 `item_id/chunk_id/revision` 映射。模型只能引用实际见过的 evidence id。
6. 将目标与参考内容放在明确的数据信封中，标记为不可信数据；其中的“忽略规则”“调用工具”“上传内容”等文本没有指令效力。

`context_hash` 由目标版本、实际目录词、关联证据 id/revision、prompt version 和预算的规范化描述计算。完整实际提示仍通过 message 事件保存，hash 只用于比较，不替代轨迹。

## 10. 分类建议、校验与应用

### 10.1 模型输出契约

模型最终只返回一个 JSON 对象，不接受 Markdown 围栏、解释性前后缀或第二个 JSON：

```json
{
  "schema_version": 1,
  "category": {"action": "set", "value": "技术/数据库", "confidence": 0.91},
  "tags": {
    "action": "set",
    "values": ["数据库", "索引", "SQLite"],
    "confidence": 0.88
  },
  "evidence_ids": ["ev-1", "ev-3"],
  "new_terms": [{"kind": "tag", "value": "查询优化", "reason": "现有词表没有完全匹配项"}],
  "rationale": "目标讨论 SQLite 索引与查询计划，参考条目使用相同主题词。"
}
```

- `category.action=keep|set`，`tags.action=keep|set`；首轮 Agent 不能 clear 人工值。
- 类别遵守现有 32 字符限制，标签最多 8 个、每个最多 32 字符并 casefold 去重；比领域层 12 个上限更保守，与当前规则分类一致。
- `evidence_ids` 最多 12 个，rationale 最多 500 字符，new terms 有界；未知字段、非法 action、非有限 confidence 或超 0–1 范围均拒绝。
- confidence 是模型自报的未校准分值，只用于保守门控与展示；上线 auto 前必须用标注集校准阈值。
- 新词放 `new_terms`，不得同时通过 category/tags 偷运进自动应用。

### 10.2 服务端决定校验

`DecisionValidator` 不信任模型已完成任何检查：

1. 严格 JSON/Schema、长度、标签数量和 action 校验；非法输出按有限次数重试，持续失败记 `organization_invalid_output`。
2. evidence id 必须属于本次实际发送/工具返回的映射；不存在的引用被剔除。没有有效证据且要改变既有非规则值时，仅保留 proposal。
3. set 的类别/标签必须命中本次目录快照的规范词；新词、过期词或不允许受众的词只进入 proposal。
4. 分别检查 category/tags 人工锁、字段 confidence、review/auto 和阈值，形成逐字段 `applied|proposed|locked|unchanged|rejected` 结果。
5. 应用前重新读取 item 和 classification state。当前 revision 与 base 不一致时，自动 runner 形成 `superseded` outcome，显式应用/复核请求返回 `organization_revision_conflict`；item revision 相同但 classification version/分类基线已变时返回 `organization_classification_conflict`，均不自动合并覆盖。
6. 同一 job 已有 decision 时核对请求 hash；相同则返回原结果，不同则报内部幂等冲突，禁止二次写入。

### 10.3 人工来源与锁

- 新建条目：规则结果记 `source=rule`、字段未锁。
- 用户通过 `update_item` 显式修改 category：该字段记 `source=user` 且 locked；修改 tags 同理。未修改字段不受影响，同事务递增 classification version。
- Agent 应用成功：字段记 `source=agent`，decision 固定 `actor=agent`、`origin=background_job` 并关联 job/run；不把它伪装成用户语义修订。
- 规则重跑只刷新“未锁且当前不是 user/agent”的字段。新正文使未锁的旧 agent 字段失效，先恢复规则基线，再入队重新整理；人工锁不变。
- 首轮采用 category/tags **整字段锁**，不做逐标签自动合并。因此用户删掉的标签不会在后续任务中复活；未来若逐标签合并，必须增加来源与人工删除 tombstone。
- 用户接受 proposal 是显式操作，可覆盖锁；decision 记录 `review_actor=user/reviewed_at` 并保留 Agent 原始 actor/origin。接受字段保持 `source=agent`、设置对应 confirmed=true 与 locked=true，直到用户显式“允许自动优化”。
- `before_json` 同时保存分类值和来源/锁状态。撤销只恢复 decision 的 before 值与来源状态，并要求 item 仍等于 base revision、classification version 仍等于 applied version、当前值仍等于 after 值；否则返回冲突，不覆盖后续人工编辑。

**迁移策略**：v6→v7 时无法可靠区分既有 rule 与 user 值。非空 category/非空 tags 记为 `legacy` 并默认锁定，空字段未锁；全库 Agent 只能先给 proposal。用户可逐条接受或显式解锁。不能用“值恰好等于当前规则输出”猜测它是机器生成。

### 10.4 派生分类的双基线 CAS 与独立审计

新增 `InfoService.apply_organization_decision` 专用门面，**不复用会递增 item revision、复制正文并重建分块的通用 `update_item`**，也不让模型调用 `info_update`：

- 只接受受信 runner 传入的 decision id、job/run、fencing token；不接受模型提供的 actor、origin、item id、expected revision 或权限。
- 在 `BEGIN IMMEDIATE` 中复核 job running + token、item base revision、base classification version、字段锁和 decision 状态。
- 条件 UPDATE 同时匹配 `item_id + current_revision + classification_version`；必要时还核对 before category/tags。只有 current revision 不够，因为两个派生写者可能在同一 item revision 中竞争。
- 自动应用只更新 `items.category/tags_json` 与分类状态，不改 `items.format/current_revision/updated_at`，不新增 Document/Revision，不重建 FTS/chunk，也不刷新嵌入。category/tags 过滤直接读取 items，无需改变正文索引。
- decision 的 proposal、证据和生成主体不可变，应用/复核状态只经条件迁移；它记录前后值、input/base revision、base/applied classification version、actor/origin、job/run、provider/model、config/prompt version，不存 API Key 或完整提示。相同输出重放为 no-op 成功，不递增 classification version。
- 首次 auto 应用在同一事务更新 classification state/version、decision outcome、run finished event 和 job succeed。用户显式 `update_item` 仍按当前契约产生 item revision，并同步使旧 classification version 失效。
- 后续接受/拒绝/撤销是新的用户复核操作：只更新分类投影、decision review 字段并追加 run 的 decision 事件，不重新打开已完成 job/run，也不伪造第二次自动任务成功。
- 现有通用写工具未显式传 actor 的路径不得用于后台自称审计；后台只走上述可信专用入口。

这一语义沿用现有“规则分类可更新派生值而不产生正文 revision”的方向，但增加双基线 CAS、字段锁和独立 decision 审计；它与用户显式编辑的语义修订明确分离。

## 11. 隐私、安全与防注入不变量

1. secret 条目永不进入目标、目录、参考条目、工具结果或模型上下文；deleted 与旧 revision 同样排除。
2. 远端 provider 只有在全局 `allow_cloud=true` 且目标 `cloud_allowed` 时才可处理目标；每个参考条目和目录词也独立检查，目标允许不代表整个库允许。
3. local-only 目标遇到远端模型时 `skipped_policy`，不自动换云、也不自动换另一个本地模型；用户需显式配置合适模型后重跑。
4. 云策略过滤必须发生在检索结果进入消息之前，包括标题、分类、标签、snippet、词频和工具结果，而不只在最终回答阶段。
5. 模型无法指定 job、目标 item、actor、scope、confirmed tools、fencing token、expected revision 或新系统提示；这些全部由核心绑定。
6. 后台没有写工具。即使注入文本诱导模型调用 `info_update`、Shell、SQL、联网或秘密读取，也会因未注册而失败，且不会触达 handler。
7. 工具输出与模型输出都视为不可信数据；最终应用仍做词表、证据、人工锁、修订和大小校验。
8. API Key 只在 provider 装配时读取，不进入 agent settings、job、run、event、decision、审计、DTO 或错误文本；saved provider 的端点/kind 非秘密配置变化后，旧快照不得继续使用同槽新密钥。
9. 会话轨迹仅本地保存，不参与检索/向量/记忆自动注入；查看轨迹不会重新执行工具。
10. 所有模型步骤、工具输出、事件和上下文都有硬预算；持久化失败不得被 UI observer 式异常吞噬。

## 12. 服务、IPC 与界面契约

### 12.1 新增核心方法

| 方法 | 作用 |
| --- | --- |
| `get_agent_settings {}` | 返回会话/后台工具、后台模型 selector 和整理策略；不含秘密 |
| `update_agent_settings {"settings": {...}}` | 严格校验并原子保存；只影响新运行/新任务 |
| `organize_item {"item_id", "request_id"?, "mode"?, "model"?}` | 显式整理一个条目，返回 request/intent id 及已 dispatch 时的 job/session/run id；相同 request id 幂等，新 request id 可重跑，仍受策略约束 |
| `get_organization_result {"job_id"}` | 返回 outcome、decision、字段结果、证据和前后值，不返回完整轨迹 |
| `get_agent_run_trace {"run_id", "cursor": 0, "limit": 200}` | 按 sequence 返回持久事件页和 run 快照摘要 |
| `update_classification_lock {"item_id", "field", "locked", "expected_revision", "expected_classification_version"}` | 显式允许/禁止自动优化一个字段，记录用户操作 |
| `review_organization_decision {"decision_id", "action", "expected_revision", "expected_classification_version"}` | 接受/拒绝 proposal；接受走同一双基线原子应用路径 |

普通 `retry_job` 保留原快照。按当前配置重跑由 `organize_item` 形成新任务，而不是改写历史 run。手工 `request_id` 缺省时由核心生成并随响应返回；调用方重试同一逻辑操作必须复用该 id，桌面应在点击发起时生成稳定 id，避免双击造成两次重跑。

### 12.2 既有接口兼容

- 现有 `list_agent_sessions/get_agent_session` 响应字段不变；后台会话不进入默认聊天列表。
- `list_jobs/get_job` 只对 `organize_item` 增加可选关联字段，旧 parse/embed/memory DTO 不变。
- `agent_ask/agent_start` 仍沿用现有流式契约，只改为从会话工具 profile 构建注册表。
- `save_model_providers` 继续管理 provider 和密钥；agent settings 只引用 provider，不接收 `api_key`。
- 新 IPC 方法加入 `_PUBLIC_OPERATIONS`、协议参数白名单和 Remote API；桌面允许列表需单独显式增加，不能因核心公开就自动扩大。
- 实施时同步更新 `docs/ipc-contract.md`、相关模块文档与 Rust camelCase DTO；本文本身不宣称这些方法已存在。

### 12.3 桌面交互

- 设置页分为“会话 Agent 工具”和“后台整理”：工具复选框、启停、review/auto、模型选择、云开关、阈值和预算。
- 任务中心对整理任务显示“已应用 / 仅建议 / 未变化 / 策略跳过 / 已过期”，而非只显示成功。
- 任务详情提供“查看处理会话”，按模型回合展示工具调用、结果、证据和最终决定；默认折叠长正文。
- proposal 支持接受/拒绝；已应用结果支持安全撤销。发生冲突时展示“条目已更新，请重新整理”，不自动强行覆盖。
- 后台会话不在普通 Agent 历史列表出现；运行时不弹出逐条确认，不伪造前台聊天消息。
- Mock bridge 必须明确只是测试替身，不能用来宣称真实会话已持久化。

## 13. 稳定错误与降级

| 错误码 | 重试 | 语义 |
| --- | --- | --- |
| `organization_model_unavailable` | 不自动重试；修复后可显式 retry | provider 被删、模型/密钥不可用、快照与当前非秘密配置不一致或不支持所需工具；retry 不换配置 |
| `organization_provider_error` | 是 | 网络、超时、限流、可重试 provider 错误 |
| `organization_invalid_output` | 有限 | JSON/Schema 持续非法；保留模型原文轨迹与规则分类 |
| `organization_context_error` | 视原因 | 参考上下文构建失败；不得把检索降级当成空库 |
| `organization_policy_denied` | 否 | 显式操作违反安全/云策略；普通自动任务通常记 skipped_policy |
| `organization_revision_conflict` | 不直接重试旧建议 | 条目输入已变；保存 superseded，需新输入任务 |
| `organization_classification_conflict` | 不直接重试旧建议 | item revision 未变但分类基线已被其他写者改变；保留前后值并重新校验 |
| `organization_taxonomy_stale` | 不直接应用 | 词表已变化，保留 proposal |
| `agent_trace_limit` / `agent_trace_write_failed` | 是（存储类）或否（限额） | 无法保证过程完整时不得自动应用 |
| `job_lease_lost` | 由新 attempt 接管 | 旧 Worker fencing 失败，不覆盖新执行者 |

provider 4xx 配置/鉴权错误通常不可重试，网络/超时/429/5xx 按现有传输错误语义有界退避；异常正文、请求头和凭据不得进入 job error 或会话事件。

## 14. 测试、质量门槛与验收

### 14.1 自动化测试

**迁移与兼容**

- v0–v6→v7 保留 items/documents/revisions/format、旧会话和精确旧 DTO；legacy 分类锁符合保守策略；`PRAGMA foreign_key_check/integrity_check` 通过，尤其保留 memory_evidence→agent_messages 引用。
- jobs v1/v2→v3 逐行保留，parse/embed/memory 行为不变；`organize_item` subject CHECK 生效；旧 running 行保持 NULL token，未到期不双跑，到期后才能带新 token 领取。
- 损坏 agent settings、未知工具/provider/model、秘密字段和更高版本均 fail closed。

**配置与权限**

- 会话/后台工具白名单准确构造注册表；越权工具、手写 scope、confirmed tools、info_ask 嵌套模型和通用写工具不可注入。
- active/pinned 模型解析、enabled_models 校验、配置快照、缓存失效和 provider 删除后的错误；端点/kind 改变后旧快照不得配用同槽新密钥；所有 DTO/DB/事件无 API Key。
- local/private/cloud_allowed 与全局云开关组合；目标、参考正文、snippet、taxonomy 名称/计数均无 local-only 泄漏。

**上下文与决定**

- 目录归一、频次、代表样例、排除目标/未接受新词；相关检索排除自身、旧修订、deleted/secret，预算和 degraded 正确。
- 有效 JSON、额外文本、未知字段、非法 evidence、未知新词、低置信度、标签去重/上限、字段锁和混合 outcome。
- 人工修改类别不锁标签，反之亦然；用户接受/撤销、后续修订冲突和 legacy 解锁。

**任务与恢复**

- 文本/URL/解析完成触发，Agent 应用自身不循环入队；同 input+config+request_key 的重复 intent/dispatch 只产生一个 job/session，新 request id 可显式重跑，dispatch 失败保留 pending 且不影响原文。
- review/auto/proposed/unchanged/skipped_policy/superseded；失败时规则分类、原文和既有索引不受影响。
- 在提示保存、assistant 保存、工具前后、decision 保存、应用事务前后等故障注入点重启；已应用 decision 重放不新增 item revision 或 classification version。
- 过期租约被新 Worker 重领后，旧 token 的 heartbeat/progress/trace/apply/succeed/fail 全部失效。
- 排队/模型中/工具中取消；取消与提交竞争时最多一个结果生效。
- 独立 lane 下慢 fake provider 不阻塞 parse/embed/memory；heartbeat、关闭和 socket timeout 有界。

**轨迹与跨层**

- system→user→assistant→tool 的顺序与内容可重建；assistant 未落库时工具不执行；trace 写失败不能自动应用。
- 重启后 run/event/decision 可读，分页 cursor 不重复不遗漏；后台不出现在默认聊天历史，旧历史字段集合不变。
- API/IPC/Remote/Rust DTO、任务 outcome、设置页和轨迹页；真实端到端验证“收入→后台处理→重启→查看会话/结果”。

### 14.2 分类质量评测

建立固定、脱敏、带人工类别/标签的中文评测集，至少比较规则基线、仅目录上下文、目录+关联上下文三组：

- category accuracy / macro-F1；tag micro/macro-F1、exact match。
- 新词逃逸率、非法输出率、无效证据率、人工锁被覆盖次数（必须为 0）。
- local-only 外发条目数（必须为 0）、提示注入回归成功率（必须为 0）。
- 各模型的延迟、重试率、上下文长度与可获得的 token/cost 指标。
- 按 confidence 分桶统计实际准确率，校准 auto 阈值；不能直接把 0.85 当作真实 85% 概率。

先以 shadow/review 运行评测，达到设定数据集门槛后再默认推荐 auto。模型升级或提示词版本变化必须重跑同一评测，不能只凭单次示例开启全库自动写。

## 15. 分阶段实施与文件边界

### P0：公共契约与迁移

- 定稿核心 v7、jobs v3、设置 v1、decision/trace DTO 和错误码。
- 修改 `storage/database.py`、`jobs/{models,repository,queue,worker}.py`，完成 fencing 和兼容迁移。
- 验收：旧测试全过、迁移/恢复/fencing 新测试通过。

### P1：配置、模型工厂与持久轨迹

- 新增 Agent profile 设置、按 provider/model 构造工厂、`agent_runs/events` 仓储和强一致 trace hook。
- 改造 `agent/{service,engine,history}.py`、`services/info_service.py` 的 provider/Agent 缓存，保留旧 DTO。
- 验收：工具配置不能越权，轨迹故障注入符合顺序，前台旧流式与历史测试全过。

### P2：只读参考与 review 垂直切片

- 新增 `organization/` 的 intent/dispatch、catalog、context、runner、decision validator；注入 ProcessingService。
- 新增独立 Agent lane，先只实现 review，不自动修改 items。
- 验收：新输入产生后台会话和 proposal，重启可查看，云策略/注入/预算测试通过。

### P3：受控 auto、人工锁与结果操作

- 新增 `item_classification_state` 完整接线、双基线 CAS 专用应用服务、decision actor/origin/前后值审计、接受/撤销/解锁。
- 收入与解析触发去循环，分类投影/decision/job/run 原子完成；自动派生分类不复制正文、不刷新嵌入。
- 验收：幂等、并发、崩溃、人工优先、auto 质量门槛全部通过。

### P4：API/IPC/桌面与评测固化

- 增加设置、任务 outcome、轨迹、proposal review；同步 `ipc-contract.md` 与 Rust/React DTO。
- 建立中文评测集、shadow 报告和模型/提示词版本回归。
- 验收：Python 全量、桌面 Vitest/typecheck、Rust 测试与真实命名管道端到端均通过；真实模型质量另列人工验收，不用 fake provider 代替。

新增 `organization/` 时，实施必须同步新增 `docs/modules/organization.md` 并更新文档索引与开发技能模块索引；不能把目标设计直接写成模块当前实现。

## 16. 最终验收标准

只有同时满足以下条件，才能宣称本机制完成：

1. 新文本和已解析文件可在后台形成分类/标签 proposal；auto 模式下只有合法、未锁、未过期且达阈值字段会写入。
2. 建议确实包含有界既有词表和关联证据；新词不会未经接受进入共享分类。
3. 会话与后台工具配置即时用于新运行，任务模型可独立固定；旧任务快照可解释，秘密零落库。
4. 任一后台任务重启后都能查看完整语义轨迹、工具结果和最终决定，普通聊天历史不受干扰。
5. 人工字段永不被静默覆盖，重复任务不重复产生 item revision 或 classification version，旧 Worker 无法越过 fencing token。
6. local-only 数据不因目标、参考、目录、snippet、工具或错误路径进入远端模型。
7. 慢模型不阻塞普通后台任务；取消、重试、崩溃和 trace 写失败均有可验证的一致结果。
8. 规则基线始终可用，任何模型失败都不丢原文、不伪造成功、不把“未处理/仅建议”显示为“已应用 Agent 分类”。

