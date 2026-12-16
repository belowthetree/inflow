# Rust 任务流水线、关联与叙事（`inflow-pipeline`）

> 覆盖代码：`crates/inflow-pipeline/`；schema 位于 `inflow-storage`，核心组合见 [`rust-core.md`](rust-core.md)。
> 状态：核心与内建五道工序已实施并通过自动化测试；完成大组件 `withheld_item_ids` 保护、`semantic_index` 提交守卫、`relation_build` 事务内向量新鲜度校验、`PipelineRunner` 阶段指纹检查点续跑与 `folder_synthesis` 严格闭合 Schema 校验；真实模型质量与大规模图性能未验证。

## 职责与边界

`inflow-pipeline` 提供按 ordinal 排序的工序注册、持久化设置、逐 attempt 执行器、结构化结果/日志、分类与标签驱动的动态无向关系，以及 Agent 多对多叙事更新。

- 依赖方向：`inflow-domain ← inflow-storage ← inflow-jobs / inflow-rag ← inflow-pipeline ← inflow-core`；不依赖桌面，不反依赖 `IwCore`。
- 一个 `process_pipeline` job 对应一个 item revision 和一条 `pipeline_runs`；解析/嵌入仍由既有 handler，本 crate 不实现 DAG 或任意插件进程。
- 模型由 core 按 RAG settings + SecretFile 注入；本 crate 不读取密钥、不开放写工具、不执行正文中的指令。
- schema 唯一 DDL 仍在 `inflow-storage::schema`；本 crate 的 store 像 jobs repository 一样只拥有本领域参数化 SQL。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/contracts.rs` | 工序/设置/运行/日志/关系/叙事公共类型；`PipelineSettingValue` 自定义 Deserialize 兼容 arbitrary precision |
| `src/registry.rs` | 有序注册、定义校验、五个内建 definitions 与 `PipelineRegistry::builtin()` |
| `src/settings.rs` | `app_metadata.pipeline_settings` v1、严格保存、损坏读取 fail-closed |
| `src/store.rs` | runs/stage attempts/logs、关系、叙事及成员的持久化与聚合读取 |
| `src/runner.rs` | Continue/Skip/Stop、attempt 守卫、指纹检查点恢复、attempt 进度校验、错误脱敏与终态收敛 |
| `src/handler.rs` | `process_pipeline` 的 `JobHandler` 适配 |
| `src/classification.rs` | Agent 单分类、关键词标签与可选摘要、严格 JSON、CAS 派生写 |
| `src/relation.rs` | 共享分类/标签与事务内新鲜度校验的语义近邻候选、评分、证据与当前条目关系重建 |
| `src/narrative/**` | 连通组件、云策略过滤、`max_items` 相关性排序与 `withheld_item_ids` 保护、叙事 reconciliation：`stage`/`plan`/`prompt`/`parse`/`snapshot`/`reconcile` |
| `src/semantic_index.rs` | `semantic_index`(40)：按 attempt/revision/叙事哈希守卫写实体向量并在应用分类后带 attempt 守卫刷新分块向量 |
| `src/folder_synthesis.rs` | `folder_synthesis`(50)：路径脱敏信封、`submit_folder_analysis` 严格五字段闭合校验与最多 2 次自纠错反馈 |
| `tests/` | 真实 SQLite/队列、fake stage/provider 的单元与集成测试 |

## 当前实现

### 工序协议、设置与可观测性

- 内建顺序固定：`semantic_classification`(10) → `relation_build`(20) → `narrative_update`(30) → `semantic_index`(40) → `folder_synthesis`(50)。注册拒绝重复 id/ordinal、空名称和非法选项定义。
- 设置含全局 enabled 与每个 stage 的 enabled/options；显式保存严格校验版本、stage 完整性和选项类型/范围，缺失新选项按声明默认值补齐。**读取**时只有"payload 早于新增 stage"才补启用默认值：已出现的 stage 必须恰好是按 ordinal 排列的前缀（例如升级前的三工序设置），空列表或缺中间工序仍是损坏数据，整体 fail-closed；未知/重复 stage 同样失败关闭。
- `StageDecision`：`Continue` 继续；`Skip` 跳过当前继续；`Stop` 成功停止后续。禁用、上游停止/失败也留下可读阶段结果。
- 每个 attempt 的工序行与日志保留。新 attempt 将遗留 running 标 interrupted；只有整个 run 已 succeeded 才直接收敛。`PipelineStage` 支持 `StageCheckpointPolicy::AlwaysRun` / `Reusable` 与 `upstream_checkpoint_output`（用于向后继 `upstream_chain` 投射跨重试稳定的阶段输出，避免影响对外 `result_json` 契约）：对 `Reusable` 工序（`semantic_classification` / `narrative_update`（`stage_version = 2`，关系边经由去掉临时 `id` 的 `(from, to, kind, origin, score, evidence)` 稳定投影哈希） / `folder_synthesis`），成功 `continue` 会把 `SHA-256(stage_id, stage_version, input_revision, upstream_chain, config_hash, input_hash)` 写入 `pipeline_stage_runs.input_fingerprint`；`relation_build` 在 `upstream_checkpoint_output` 中剔除每次新建的 `relation_id` 与随 attempt 变化的 `removed_count` 并规范排序关系摘要；重试（`attempt > 1`）时若 `attempt < current_attempt` 存在同指纹成功记录且 `can_reuse_checkpoint` 确认有效，直接复刻结果并记 `stage_reused` 跳过模型调用，否则与同 attempt 未完成行一样重新执行。
- 每次写事务与进度上报（`update_progress_for_attempt`）复核 jobs 仍 running 且 attempts 等于当前 attempt。失去任务或取消后旧执行者不能提交。失败同时脱敏后写 run/stage/job；详情读取 stages 按 attempt+ordinal，最新 1000 条日志按 id 升序。
- `PipelineRunSnapshot` 为 core 的 `JobDetails` 提供 run、全部阶段与日志。非流水线任务返回 `pipeline=null`。

### Agent 分类与标签

- 读取当前 item 和当前 revision 正文（最多 8000 Unicode 字），同时查询 `vault::secret_for_item` 是否存在本地保险箱行（仅传布尔标志 `has_secret: true`，绝不读取或发送密文/明文），以不可信 JSON envelope 进行有界、无流式的 `ChatProvider::chat` 调用；除本地受控的 `submit_classification` 提交工具外不开放其它工具。当 `has_secret=true` 时，系统提示告知模型该条目描述本机加密保存的密码/凭据，由模型自然结合主题与凭据语义生成分类与标签（不硬编码具体标签或类别）。
- 分类提交使用唯一 `submit_classification(category,tags,rationale,summary?)` 工具；为兼容既有模型，也接受裸 JSON、Markdown 围栏或前后解释文字中的同结构对象。`category` 是单个非空字符串并严格最多 `MAX_CATEGORY_LENGTH`（32）个 Unicode 字符，`tags` 有界并大小写去重，`rationale` 脱敏且最多 500 字，可选 `summary` 最多 500 字（仅写入非文件夹条目，文件夹条目保留 L1 摘要）；不截断超长 category，非法 JSON/Schema 不写库。
- 能得到对象的结构性/语义 `validation_error` 在同一 job attempt 内通过标准 `assistant.tool_calls` + 配对 `role=tool` 消息把固定、脱敏的错误码和消息反馈给 Agent，要求其修正后重新调用提交工具；每次 attempt 最多 2 次校验反馈（总模型调用最多 3 次），耗尽后才 fatal。成功结果与完成日志记录 `validation_retries`，中间反馈记录安全元数据，不记录原始分类或正文。无法得到对象的 `invalid_json` 与 provider 错误仍走既有可重试队列语义。
- 缺模型/不可用记录 `model_unavailable`；远端必须同时满足 stage `allow_cloud` 与 item `cloud_allowed`，否则 `cloud_policy_denied`。普通新条目在核心（`default_cloud_policy`）默认设 `cloud_allowed`，`security_level=private` 默认且强制为 `local_only`；分类、叙事、实体索引与文件夹解读工序的 `allow_cloud` 默认 true，显式 `local_only` 或关闭工序 `allow_cloud` 时阻断远端发送并保留规则分类。
- **人工分类锁（2026-12-04，T6.2a）**：读取 item 之后、调用模型之前，`store::classification_locked(conn, item_id)` 扫描该条目的**全部 revision**——任一条的 `patch_json.operation == "update_item"` 且 `fields` 含 `category` 或 `tags` 即视为用户显式改过分类（粘性锁：之后只改标题不会把分类交还给模型；目前没有解锁动作）。命中则直接 `Skip(classification_locked)`（不调用模型、不进入 provider/云策略判断），并记一条 `info` 日志 `classification_locked`（data 只含 `item_id` 与 `input_revision`，不含正文）；`relation_build`/`narrative_update` 照常执行。旧 revision 的 superseded 判定排在锁之前。数据层 fail-open（无 revision、`patch_json` 不是对象 → false，宁可让模型重算也不永久锁死），SQL 失败则上抛 `storage_error` 让工序重试（不因瞬时错误覆盖人工编辑）；不升 schema、不改 `revisions` 写入。
- 提交事务复核 job attempt，并通过 `update_item_classification_and_summary_with_guard` 同时比较 input revision 与模型前 category/tags/summary；过期为 Stop(superseded)。保留 format、revision、updated_at 和正文索引。

### 动态关联

- 候选必须非删除、非 secret、非自身，且共享 category 或标签；标签在 Rust 侧以 Unicode lowercase 复核。
- `score=min(1, 0.4*same_category + 0.3*shared_tag_count)`；按 `min_score` 过滤，score DESC/id ASC 后最多 `max_candidates` 条。
- 同一事务读取旧邻接、删除当前条目的 pipeline 边并重建。端点按 UUID 字符串排序，禁止自环和反向重复；证据含 shared_category/shared_tags/score_parts。
- 结果固定含 `affected_item_ids=旧邻接∪新邻接∪当前条目`、关系计数和安全关系摘要，叙事据此处理已拆分组件。
- **语义通道（2026-12-04，M4 T4.2；2026-12-13 事务内新鲜度校验）**：选项 `semantic_candidates`（默认 20，0–100）、`semantic_min_similarity`（默认 0.7，0–1）、`semantic_weight`（**默认 0 = 关闭**，0–1）。启用条件：`semantic_weight > 0` 且 `semantic_candidates > 0` → `StageContext.embedder` 可用 → 在同一 `Db::write` 事务内校验当前条目在 embedder 身份下的已存向量（`item_vectors`）且同时满足 `source_revision == input_revision` 及（当活动分块代际存在当前修订分块时）`text_hash == expected_item_text_hash`，再通过 `nearest_items_in` 取当前修订一致的近邻并按近邻 `expected_item_text_hash` 过滤；任一不满足、过期或读取出错都降级为未启用（reason 为 `disabled` / `embedding_unavailable` / `item_vector_unavailable` / `stale_item_vector` / `storage_error`），**不失败、不调用任何模型**。打分 `score = min(1, label + (1 − label) × semantic_weight × similarity)`——只加分不减分；纯语义近邻（无共享分类/标签）也作为候选。启用时证据追加 `score_parts.label`、`score_parts.semantic` 与 `semantic_similarity`；未启用时候选、分数、证据与旧行为逐字相同。stage result 固定带 `semantic{active,reason,candidates,edges}`；请求了但未启用时记一条 `relation_build_semantic_skipped` warning（只含枚举 reason，不回显底层错误）。
- `relations_for_item` / `relations_for_items` 支持稳定去重读取和图遍历。

### 多对多叙事

- `narratives` 保存 title/purpose_key/purpose/summary/status/origin/algorithm_version/revision；`narrative_items` 是独立复合主键成员表，只存 item id。一个 item 可属多个叙事。
- 从同 attempt 的关系 affected 集合做去重 BFS，按当前边拆组件；旧邻接仍属于清理范围。无关系的**孤立 target** 不再直接跳过：单成员组件也调用一次模型，严格返回 1 条只含该 target 的叙事（`standalone=true`），其它无关系的 affected 成员仍跳过。
- 每个组件选择成员时优先保留当前目标条目，再按 `(relation_score DESC, item.updated_at DESC, item_id ASC)` 挑选前 `max_items` 成员，同时记下全部未能进入提示词的成员（包括云策略过滤成员与 `max_items` 裁剪掉的多成员组件成员）到快照的 `withheld_item_ids`；正文仅当前 revision 且最多 1000 字，对存在本地保险箱行的成员仅透传布尔标志 `has_secret: true`（纳入快照哈希，绝不触碰密钥本身）。模型只接受恰好一个 `submit_narratives` 工具调用，不再解析 `ChatReply.text`；普通组件 `narratives.maxItems=max_narratives` 且允许空数组、每个 `item_ids` 为 2..=max_items 唯一 UUID，孤立组件的叙事与成员数都 exactly-one。五字段 required、对象闭合，`purpose_key` 不加 pattern，`purpose` 字符上限由 `narrative_update` 选项 `max_purpose_chars` 控制（默认 2000，允许 100–10000；SQLite schema v11 `narratives.purpose` CHECK 上限 10000），required `summary` 允许空串。无工具调用为可重试 `invalid_json`，多/错名为 `validation_error(field=tool_calls)`；只有 arguments 进入原 Proposal 校验。
- 模型调用在事务外。提交时复核 job attempt、目标 revision、组件/关系/成员可见性、云策略与正文快照 SHA-256；变化为可重试 revision_conflict。
- reconciliation 优先相同 purpose_key 的最大成员交集，保留匹配叙事 UUID 并更新成员；未匹配提案创建 UUIDv7。含任何 `withheld_item_ids` 成员的现有叙事禁止被匹配覆写或未匹配删减，改为保留完整成员并标 `stale`，防止未展示给模型的成员被误删；其余未接管 Agent 叙事只移除 affected 成员，范围外成员保留并标 stale，空叙事删除；user 叙事不动。单成员 proposal 只匹配“恰好同 target 的单成员 agent 叙事”，不会覆盖多成员叙事。
- 无模型或云拒绝只把受影响 Agent 叙事标 stale，不清空。含不可上传成员的旧叙事不参与提案匹配，防止未发送给模型的成员被误删。
- core 提供 `list_narratives(limit,offset)` 与 `narratives_for_item(item_id)`；2026-12-02 桌面文件检索已新增独立叙事浏览（最近 200 条摘要 + 成员原文），生成算法与 reconciliation 不变。

### 语义实体索引（T5，2026-12-03）

- `semantic_index`(40) 只读当前条目的分类、标签和所属叙事；分类/标签原文作为文本，叙事用 `标题\n摘要`（空的部分省略）。选项：`index_categories`/`index_tags`/`index_narratives`（默认 true）、`max_narratives`（默认 20，1–100）、`allow_cloud`（默认 true）。
- 向量写入 `inflow_storage::entity_vectors`，键为 `(category|tag|narrative, 分类原文/小写标签/叙事 UUID)`；标签 key 统一 `to_lowercase`，与标签在归一化、关联评分和使用计数里的大小写不敏感比较一致，"Rust"/"rust" 不会成为两行。provider/model/维度是身份，文本哈希未变时跳过，切换 embedding 配置会覆盖。读取按当前身份过滤。
- embedder 由 core 按 RAG settings 注入 `StageContext.embedder`；`None`/`available=false` 记 `embedding_unavailable`，远端 embedder 且条目不是 `cloud_allowed` 或 `allow_cloud=false` 记 `cloud_policy_denied`，secret/旧 revision 也跳过。
- 远端 embedder 额外按成员复核叙事：叙事标题/摘要由全体成员正文生成，所以仍含 `local_only`、secret 或已删除成员的叙事不进向量（与叙事工序"目标与每条参考信息独立满足云策略"一致），结果与日志记 `narratives_cloud_blocked`；本地 embedder 不做这一步。
- **提交前守卫（2026-12-13）**：初始只读阶段即校验 `running + expected attempts`；写实体向量改走 `entity_vectors::index_entities_with_guard`，在嵌入调用之后、落盘事务之内逐条复核 `running + attempts`、条目当前修订与云策略、分类/标签匹配，以及每条叙事的最新正文哈希与远端成员可见性（丢任务报 fatal `job_state_error`，过期修订跳过，叙事文本更新时不以旧向量覆盖新向量而仅提交仍有效的标签/分类向量）。
- **分类后刷新分块向量（2026-12-08；2026-12-13 补全代际守卫）**：当同一 `process_pipeline` attempt 中 `semantic_classification` 实际修改了分类或标签（`outcome == "applied"`），且当前活动的分块嵌入代际处于 `ready` 并与注入的 `embedder` 身份一致时，`semantic_index` 在写入实体向量后以 `vectors::index_item_with_guard`（同时复核 `running + attempts` 与修订号，失守报 fatal `job_state_error`，其他嵌入错误记 warning 不中断流水线）刷新该条目的分块与条目向量，使纯向量检索立即感知流水线产出的分类与标签。
- 桌面流水线设置页按 definitions 自动渲染全部五道工序（无需硬编码）；MCP `info_pipeline_settings_get/update` 同样返回/接受五道工序。

### 文件夹语义解读（`folder_synthesis`，2026-12-09 工具化；2026-12-13 严格 Schema 与自纠错）

- `folder_synthesis`(50) 只处理 folder 条目，沿用 secret/旧 revision/云策略与 revision+attempt 守卫；发送的信封不含 `snapshot.root_path`、用户名或敏感正文。
- 模型结果只接受恰好一个 `submit_folder_analysis` 工具调用，不再从 `ChatReply.text` 提取 JSON。OpenAI/OpenCode 通过 `chat_with_required_tool` 指定该函数并保证至少 4096 completion tokens，避免 auto 不调用工具或小预算截断 arguments。工具的 `overview`、`purpose`、`structureNotes`、`keyFindings`、`recommendedFiles` 五字段全部 required，参数与嵌套对象均 `additionalProperties=false`，长度/条数上限与 draft 校验一致。
- 运行时 `validate_analysis` 严格落地声明的闭合驼峰 Schema：顶层必须恰含 declared 五字段且类型正确，缺失必填字段、未知字段、snake_case 字段、`purpose` 为空（已移除 `overview` 回填兜底）、数组元素类型错/额外字段或含 NUL 字节均判为 `validation_error`；相对路径清洗（丢弃绝对路径与 `..` 逃逸）、`redact_sensitive` 与长度/条数上限继续生效。结构性/Schema `validation_error` 会在同一 attempt 内经 `assistant.tool_calls` + `role=tool` 反馈给模型自纠错最多 2 次（成功结果记录 `validation_retries`）；耗尽后转 fatal `validation_error`。没有工具调用时，即使文本是合法 JSON 也返回可重试 `invalid_json`（固定消息、不回显文本）。模型文本与参数不进入日志、结果或错误。

## 不变量与安全约束

1. 所有写入经 `Db::write`，业务入口经 `IwCore`；分类、叙事与文件夹分析分别只持有本地受控的 `submit_classification` / `submit_narratives` / `submit_folder_analysis` 提交工具；模型均无数据库/任务/设置权限。
2. 每个提交复核 running+attempts；过期 revision、分类基线或叙事输入快照不得写入。
3. secret/deleted/旧 revision 不进入模型；远端目标与每个参考条目独立满足云策略。
4. 日志和结果不包含正文、完整 prompt、API Key、绝对路径或原始 provider 异常；错误在返回 worker 前也脱敏。
5. 关系无自环、无反向重复；叙事只保存索引且允许多对多，动态清理不越出受影响范围。
6. 无模型/云拒绝不是 Agent 成功；非法输出和存储错误不伪造成功，不破坏原文或规则分类。
7. `category` 的领域上限始终为 32 个 Unicode 字符，所有路径都拒绝超长值且不得自动截断；模型分类的对象校验错误只通过配对的工具结果反馈，最多 2 次，工具输出不得包含正文、原始 provider 诊断或完整模型回复。

## 已知限制

- 真实远端模型的叙事生成已在隔离目录做过场景级验证（项目/旅行/同一 item 多叙事/增长/拆分）；分类准确率/延迟/提示注入抵抗仍未系统评测。分类仍保留文本 JSON 兼容与自纠错，文件夹分析支持结构/闭合 Schema 错误最多 2 次自纠错反馈；叙事与文件夹分析均只接受对应提交工具参数，不再兼容文本 JSON。真实 `max` 档位下普通笔记和文件夹组件的 `submit_narratives` 均已成功，文件夹五工序全部 succeeded；一次超长 `purpose` 严格校验失败经 CLI 显式重试恢复，后续 MCP 笔记则持续遇到 `llm_provider_error`，属于保留的模型/网关稳定性限制。
- 远端模型要求 item `cloud_policy=cloud_allowed`；当前普通新条目默认 `cloud_allowed`，`security_level=private` 始终为 `local_only`（旧私密库由 core 一次性收窄迁移；历史密码条目描述由 core `secret_description_cloud_v1` 提升为 `normal + cloud_allowed`），core/CLI/MCP 均可设置（`capture_text.cloud_policy`、`update_item` patch、`--cloud-policy`），桌面 UI 尚无条目级入口。流水线可另选专用 provider+model（设置页「任务流水线 → 流水线模型」），失效选择回退活动模型。
- 关系的 SQL 预筛使用 SQLite `lower()`，只保证 ASCII 大小写；Rust 的 Unicode 复核不能找回预筛漏掉的非 ASCII 大小写变体。后续可增加规范化标签索引。
- 热门分类/标签的候选匹配集可能较大；当前会读取匹配集再排序 top-N，未做流式堆或独立候选上限。超大组件、超多叙事的性能未压测。
- `narratives_for_item` 返回该条目的全部叙事，没有单独分页；`list_narratives` 为 1–200 分页。
- 不支持任意第三方可执行工序、DAG、手动分类锁解锁 UI/操作、建议复核或叙事编辑 UI。新增受信工序需实现 trait、注册并声明选项。
- 设置变化影响之后执行的任务；成功历史任务不会被自动回填。同 attempt 未完成重入按幂等工序重跑；跨 attempt 重试仅在 `StageCheckpointPolicy::Reusable` 且 `input_fingerprint` 匹配时复用前次 `succeeded/continue` 结果。`semantic_index` 对 provider 失败仍只 skip，不会为旧条目补写向量；需要重建实体向量时重跑该条目的 pipeline。
- 实体向量表按 `(kind,key)` 覆盖，分类/标签改名后旧 key 不会自动删除（可能被其他条目继续使用）；叙事删除后旧向量行保留。`semantic_entity_search` 会按使用计数/叙事存在性把它们挡在命中之外，但表里不会清理，批量清理/重建实体向量的维护任务尚未提供。
- 标签 key 统一小写，命中里的标签显示为小写形式（原文拼写只在条目标签里保留）。

## 测试

| 范围 | 数量 | 覆盖 |
| --- | ---: | --- |
| `lib` 内联单测 | 17 | `model_json`(7)、`narrative::tool`(3)、`semantic_index`(3)、`folder_synthesis`(4：唯一工具/闭合 schema/严格 camelCase 与字段缺漏/未知键/坏类型拒绝) |
| registry | 8 | 注册排序、重复 id/ordinal、定义/默认值校验、cloud 门默认允许 |
| settings | 16 | 默认、round-trip、严格非法、fail-closed、未知字段、旧 payload 缺新工序或新选项时补默认值、空列表/缺中间工序仍 fail-closed |
| runner | 25 | 工序协议、禁用、错误、attempt 接管、取消、恢复、脱敏、u64、重开；跨 attempt 指纹检查点复用与配置/上游变更/Skip 失效 4 项 |
| classification | 27 | 分类/tags/可选 summary（非文件夹写入、文件夹保留 L1 摘要）、非法输出、模型/云降级、CAS、旧 attempt、内容脱敏；人工分类锁 2 项；保险箱 `has_secret`；`submit_classification` schema 与文本 JSON 兼容；超长 category 工具反馈自纠错、连续错误耗尽、恰好 32 字、多/未知工具调用配对、`validation_retries`；`invalid_json` 队列重试不变 |
| classification_lock | 7 | 锁推导本身：无 revision / `capture_text` revision / 只改标题不锁；改 category 或 tags 锁；之后的标题修订不解锁；损坏 patch fail-open；SQL 失败上抛 `storage_error` |
| relation | 27 | `relation`(15) + `relation_semantic`(12)：评分/证据、阈值/上限、动态替换、无关边、回滚、BFS、重开；语义通道（默认关闭逐字不变、加分融合、无向量/身份不符/无 embedder 降级、`source_revision` 过期与分块 `text_hash` 失配降级 `stale_item_vector`、过期近邻剔除、阈值与上限、secret/软删除近邻不成边、选项越界 fail-closed、读失败降级） |
| narrative | 41 | 项目/旅行、多对多、增长/缩边/拆分、云过滤、快照冲突、孤立单条/幂等、`max_purpose_chars` 控制与校验；`withheld_item_ids` 保留 `max_items` 裁剪/两跳隐藏成员与优先级排序 4 项；真实 `relation_build → narrative_update` 两 attempt 检查点复用与关系变更失效 2 项 |
| semantic_index | 18 | 分类/标签/叙事写入、二次运行不再嵌入、无 embedder/secret/旧 revision/云端拒绝、provider/实体/存储分支、远端成员屏蔽、开关与上限、小写标签 key；嵌入期取消/attempt 接管/修订变迁/叙事内容变更不覆盖新向量/分块刷新 attempt 接管 5 项 |
| folder_synthesis | 9 | 工具参数落库与无 root_path、文本 JSON/空文本拒收、多/错工具调用与非法参数耗尽自纠错（各 3 次调用）、路径脱敏与上限、云策略、HTTP status/reason 日志脱敏、验证反馈自纠错恢复与仅 overview/未知字段拒绝 2 项 |
| 合计 | **195** | **195 passed / 0 failed / 0 ignored**（2026-12-14），`cargo fmt --all --check` 与 `clippy -D warnings` 通过 |

核心组合另有 `inflow-core/tests/pipeline.rs` 9 项，覆盖收入/修订/解析入队、无模型五阶段、任务详情/错误/重开、设置、叙事按条目/分页读取与默认 WorkerPool。

## 变更记录

- 2026-12-16（多语言审查修复 — 流水线三类 LLM 工序接入 AI 生成语言与检查点指纹）：`StageContext`、`PipelineRunner::with_language` 与 `PipelineHandler::with_language` 透传 `ai_output_language` / `ui_locale`；`classification.rs`、`narrative/{prompt,stage}.rs` 与 `folder_synthesis.rs`（移除硬编码 `in Simplified Chinese`）统一注入 `ai_language_instruction`，并将 `language_checkpoint_key` 纳入 `checkpoint_policy` 指纹，确保切换语言后重跑不复用旧语言检查点；涉及 `crates/inflow-pipeline/{src/{contracts,runner,handler,classification,folder_synthesis,narrative/{prompt,stage}}.rs,tests/{classification,folder_synthesis,narrative}.rs}`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-pipeline --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-pipeline --locked` **11 suites / 198 passed / 0 failed**。

- 2026-12-14（修复存在关系边时 `narrative_update` 检查点必然失效）：`narrative/snapshot.rs` 从 `SnapshotRelation` 移除每次重建都会变更的 UUID `id`，改以 `(from_item_id, to_item_id, kind, origin, score, evidence)` 规范排序并通过 `runner::checkpoint_hash` 计算快照哈希；`narrative/stage.rs` 将 `narrative_update` 的检查点 `stage_version` 升至 `2`；`PipelineStage` 新增 `upstream_checkpoint_output` 默认钩子，由 `runner.rs` 注入 `next_upstream_chain`，并在 `RelationBuildStage` 中剔除每次新建的 `relation_id` 与跨 attempt 变化的 `removed_count`、对投影后的 `relations` 稳定排序（保留持久化 `result_json` 原字段不变）；`tests/narrative.rs` 新增真实 `relation_build → narrative_update` 两 attempt 检查点复用与关系变更失效集成测试 2 项。涉及 `crates/inflow-pipeline/src/{contracts,runner,relation,narrative/{snapshot,stage}}.rs`、`crates/inflow-pipeline/tests/narrative.rs`；验证：`cargo test -p inflow-pipeline` **195 passed / 0 failed**，`cargo fmt --all --check` 与 `clippy -D warnings` 通过。

- 2026-12-13（流水线一致性、向量新鲜度、断点检查点与文档同步）：完成六项长期加固——(1) `narrative` 追踪完整 `withheld_item_ids`（云过滤 + `max_items` 裁剪），按 `(relation_score DESC, updated_at DESC, item_id ASC)` 挑选成员并保护多成员组件中含被隐藏成员的已有叙事；(2) `semantic_index` 接入初始 attempt 检查、`entity_vectors::index_entities_with_guard`（复核 running+attempts/revision/云策略/分类标签与叙事正文哈希）及分块刷新 attempt 守卫；(3) `relation_build` 将条目向量/近邻读取迁入写事务内，校验 `source_revision` 与分块 `text_hash` 并在失配时降级 `stale_item_vector`、过滤过期近邻；(4) `PipelineRunner` 支持 `StageCheckpointPolicy` 与 `pipeline_stage_runs.input_fingerprint` 跨 attempt 复用及 `update_progress_for_attempt`；(5) `folder_synthesis` 严格闭合五字段 camelCase 校验并支持最多 2 次自纠错反馈；(6) 修正文档中普通条目默认 `cloud_allowed`、人工分类锁与可选摘要描述。涉及 `crates/inflow-pipeline/src/**`、`crates/inflow-pipeline/tests/**`、`docs/modules/rust-pipeline.md`、`docs/README.md`；验证：`cargo test -p inflow-pipeline` **193 passed / 0 failed**，`cargo fmt --all --check` 与 `clippy -D warnings` 通过。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-pipeline` 改为 `inflow-pipeline`（包名、lib 名 `inflow_pipeline`、目录名与全部引用）。涉及 `crates/inflow-pipeline/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-09（`max_purpose_chars` 可配置与默认上限提升至 2000）：`narrative_update` 新增整数选项 `max_purpose_chars`（标签「叙事用途字数上限」，默认 `2000`，允许 `100–10000`），同步贯穿提示词、`submit_narratives` schema `maxLength` 与严格校验；`inflow-storage` 升至 **schema v11**，将 `narratives.purpose` 的 `CHECK` 上限放宽为 `10000` 并提供外键安全的 v10→v11 幂等重建迁移；旧保存设置缺省该选项时自动回填 `2000`，桌面设置页通过核心定义及重新导出的 `pipeline-definitions.json` 自动呈现。涉及 `crates/inflow-storage/src/{schema,db}.rs`、`crates/inflow-storage/tests/schema.rs`、`crates/inflow-pipeline/src/{registry.rs,narrative/{mod,stage,prompt,tool,parse}.rs}`、`crates/inflow-pipeline/tests/{settings,narrative}.rs`、`desktop/src/test/fixtures/pipeline-definitions.json`、`desktop/src/{bridge/MockDesktopBridge.test.ts,components/SettingsDialog.test.tsx}`。

- 2026-12-09（`E:\Asset\model` 工具参数截断修复）：真实库副本显示本地扫描 complete（428 文件/115 目录），1024 tokens + `max` 下安全诊断为 `reason=invalid_tool_arguments`；仅把副本预算升至 4096 即成功。落地 `chat_with_required_tool`：分类/叙事/文件夹使用指定函数 tool_choice，OpenAI 必交工具至少 4096 tokens、保留更高配置，Agent auto/原预算不变；folder provider 日志只新增数字 status/白名单 reason。最终新副本保持保存配置 1024/max，由代码自动提升后 folder_synthesis succeeded、写入 135 字概览；真实源库未修改。涉及 `crates/inflow-rag/src/{contracts.rs,chat/{mod,openai}.rs}`、三个流水线提交工序及测试；验证：pipeline **171 passed**、workspace **127 suites / 2099 passed / 0 failed / 5 ignored**、fmt/clippy 全绿。

- 2026-12-09（叙事工具真实云端验收）：真实 `opencode_go/deepseek-v4.1-flash` 的隔离 `high` 完整 CLI/MCP 验收 `ok=true`、零显式重试，普通与多条目组件的 `submit_narratives`、文件夹五工序、MCP 笔记叙事、搜索/实体/LLM 问答均通过（问答 1/2 引用，stderr clean）。`max` 下普通与文件夹叙事工具也已成功、文件夹五工序通过；一次超长 purpose 严格校验后显式重试恢复，但 MCP 笔记持续 provider error，因此不宣称 max 全量通过。报告 `target/cloud-live-narrative-tool-high-20261209-131555/report.json`。

- 2026-12-09（`submit_narratives` 工具化）：`narrative_update` 新增唯一受控 `submit_narratives` 工具及普通/孤立动态 Schema，五字段 required、对象闭合、唯一 UUID 数组成员；普通组件保留空 narratives，孤立组件 exactly-one。只有唯一同名 `ToolCall.arguments` 进入原 Proposal 校验与 reconciliation，文本 JSON 不再兼容；无工具为可重试 `invalid_json`，多/错名为 `validation_error(field=tool_calls)`。核心 scripted server、质量门白名单和桌面 E2E fake provider 同步工具化。涉及 `crates/inflow-pipeline/src/narrative/**`、`crates/inflow-pipeline/tests/narrative.rs`、`crates/inflow-core/tests/{common/scripted_server.rs,agent.rs,quality_eval.rs}`、`desktop/e2e/fake-provider.mjs`；验证：pipeline **170 passed / 0 failed / 0 ignored**、CLI/MCP **69 passed**、workspace **127 suites / 2097 passed / 0 failed / 5 ignored**、桌面 Rust **45 passed**、前端 **464 passed** + typecheck/build，fmt/clippy 全绿。

- 2026-12-09（实机云端验收）：真实 `opencode_go/deepseek-v4.1-flash` 经 CLI `process` 和 MCP stdio 验证文件夹五工序全部成功，`submit_folder_analysis` 返回分析并写回非空概览，MCP `stageName=文件夹语义解读`；CLI/MCP LLM 问答均 answered 且有引用。隔离测试使用 `high`，源库 `max` 配置未改；`max` 叙事 JSON 重试耗尽风险保留为已知限制。报告 `target/cloud-live-green-20261209-104959/acceptance-final.json` → `ok=true`。

- 2026-12-09：`folder_synthesis` 从文本 JSON 改为唯一 `submit_folder_analysis` 工具提交；五字段 required、参数与嵌套对象闭合，只校验 `ToolCall.arguments` 并沿用 revision/attempt 守卫。无工具调用按可重试 `invalid_json`，多个/错误名称为 `validation_error(field=tool_calls)`，模型文本与参数不进日志/结果/错误。涉及 `crates/inflow-pipeline/{src,tests}/folder_synthesis.rs`；验证：`cargo test -p inflow-pipeline --locked` **165 passed / 0 failed / 0 ignored**、clippy `-D warnings` 与两份文件 rustfmt `--check` 通过；真实远端工具调用未验证。

- 2026-12-08：修复模型 `category` 超过 32 字导致 `process_pipeline` 直接以 `validation_error` 失败，按用户要求不截断分类。分类 Agent 通过唯一 `submit_classification` 工具提交并兼容文本 JSON；对象结构/语义错误在同一 attempt 内以配对 `assistant.tool_calls`/`role=tool` 消息反馈，最多 2 次反馈、3 次模型调用，成功结果与完成日志记录 `validation_retries`，耗尽后才 fatal；`invalid_json` 和 provider 错误保持既有队列语义。涉及 `crates/inflow-pipeline/{src,tests}/classification.rs`、`docs/pipeline-narrative-design.md`；验证：`cargo test -p inflow-pipeline --locked` **159 passed / 0 failed / 0 ignored**（classification 26）、`cargo test -p inflow-core --test pipeline --locked` **9 passed**、`cargo clippy -p inflow-pipeline --all-targets --locked -- -D warnings`、前端 **444 passed** 与 typecheck 通过；`run.bat check` 全仓门禁仍受未触碰文件的既有 rustfmt 差异、`inflow-core` `large_enum_variant` clippy 错误及 `inflow-cli` 4/5 工序旧断言失败影响，非本次改动引入。
- 2026-12-08：流水线向模型透传密码条目的结构化事实标志 `has_secret: true`（绝不读取或发送密文/明文），并在分类变更后刷新分块向量。`classification.rs` 与 `narrative/{plan,snapshot,prompt}.rs` 查询 `vault::secret_for_item` 存在性，仅为保险箱条目在 `untrusted_data` 中附带 `"has_secret": true` 并在系统提示说明其描述本机加密密码/凭据，由模型自然归纳分类、标签与叙事；`semantic_index.rs` 在同一 attempt 的 `semantic_classification` 实际更新分类/标签（`outcome == "applied"`）且活动向量代际身份匹配时，以修订守卫 best-effort 刷新该条目的分块/条目向量（使纯向量检索感知最新分类/标签）。涉及 `crates/inflow-pipeline/{src/{classification,semantic_index,narrative/{plan,snapshot,prompt}}.rs,tests/classification.rs}`；验证：`rustfmt --check` 通过、`cargo clippy -p inflow-pipeline --all-targets --locked -- -D warnings` 通过、`cargo test -p inflow-pipeline --locked` **155 passed / 0 failed**（`classification` 22）。
- 2026-12-04（M6 T6.2a，主代理修正后）：`semantic_classification` 增加人工分类锁。`store::classification_locked(conn, item_id)` 扫描该条目**全部** revision 的 `patch_json`（`operation == update_item` 且 `fields` 含 `category`/`tags` 即锁），不升 schema、不改 revision 写入；数据层 fail-open（无 revision / 非对象 → false），SQL 失败上抛 `storage_error`。命中时在读取 item 之后、provider 判断之前 `Skip(classification_locked)` 并记只含 `item_id`/`input_revision` 的 `info` 日志，模型调用为 0，`relation_build`/`narrative_update` 仍执行；旧 revision 的 superseded 判定优先。**主代理修正**：初版只看最新一条 revision（用户先改分类、之后只改标题就会解锁，模型随即覆盖人工分类）且吞掉 SQL 错误（瞬时错误下同样会覆盖），已改为扫描全部 revision 并上抛 SQL 错误，新增 `tests/classification_lock.rs` 7 项。涉及 `crates/inflow-pipeline/src/{classification,store}.rs`、`crates/inflow-pipeline/tests/{classification,classification_lock}.rs`；验证：`cargo test -p inflow-pipeline` **151 passed / 0 failed**。已知限制：没有解锁动作。
- 2026-12-04（M4 T4.2）：`relation_build` 增加语义通道——新增 `semantic_candidates` / `semantic_min_similarity` / `semantic_weight`（默认 0 = 关闭）三个选项；只读已存条目向量查近邻（不调用模型），`score = min(1, label + (1 − label) × w × similarity)` 只加分不减分；启用时证据追加 `score_parts.label` / `score_parts.semantic` / `semantic_similarity`，result 固定带 `semantic{active,reason,candidates,edges}`；无 embedder / 无向量 / 身份不符 / 读失败都降级为未启用并记 reason。默认权重下候选、分数、证据与旧行为逐字相同（新增选项会按定义默认值补进旧设置，因此默认必须为 0）。涉及 `crates/inflow-pipeline/src/{relation,registry}.rs`、新 `tests/relation_semantic.rs`；验证：`cargo test -p inflow-pipeline` **142 passed / 0 failed**、clippy `-D warnings` 与 fmt 通过；全量门禁 `scripts\check.cmd` **1819 passed / 0 failed / 4 ignored**。
- 2026-12-03（审查修正）：`semantic_index` 远端 embedder 跳过仍含 `local_only`/secret/已删除成员的叙事（记 `narratives_cloud_blocked`）；`index_entities` 错误按码分流（provider 失败 skip、超长实体 `invalid_entity` skip、存储错误可重试）；标签 key 统一小写；读取旧设置只在"已出现 stage 恰好是按 ordinal 的前缀"时补启用默认值，空列表与缺中间工序恢复 fail-closed。涉及 `crates/inflow-pipeline/src/{semantic_index,settings}.rs`、`tests/{semantic_index,settings}.rs`；验证：`cargo test -p inflow-pipeline` **133 passed / 0 failed**、workspace **1720 passed / 1 ignored**、clippy `-D warnings` 通过。

- 2026-12-03：新增 `semantic_index`(40) 工序，把当前条目的分类、标签和所属叙事写入 `entity_embeddings`；`StageContext`/`PipelineRunner`/`PipelineHandler` 增加可选 embedder（builder 注入，不破坏既有调用），旧设置缺该工序时读取补默认值；embedding 失败按 skip 处理，不影响流水线成功。涉及 `crates/inflow-pipeline/src/{semantic_index.rs,contracts.rs,registry.rs,runner.rs,handler.rs,settings.rs,lib.rs}`、`tests/{semantic_index.rs,registry.rs,settings.rs,narrative.rs}`；验证：`cargo test -p inflow-pipeline` **122 passed / 0 failed**、workspace **1710 passed / 0 failed**。

- 2026-12-02：桌面文件检索新增独立叙事浏览，core 复用 `list_narratives` 增加桌面 DTO 分页投影；叙事生成/存储/reconciliation 未改。涉及 `crates/inflow-core/src/pipeline.rs`、`desktop/src/components/library-workspace/**`；验证：`inflow-core/tests/pipeline.rs` **9 passed**、workspace **1674 passed**、前端 **218 passed**；真实模型质量与 WebView 未验收。
- 2026-12-02：架构优化 Phase 2：`settings.rs` 的 app_metadata 读写收敛到共享 helper，新增 `save_settings_in(tx, &PipelineSettings)` 供上层同事务组合，`save_settings(db)` 校验后委托；损坏设置仍 fail-closed。涉及 `crates/inflow-pipeline/src/settings.rs`；验证：`cargo test -p inflow-pipeline` **114 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-12-01：架构优化 Phase 1：`narrative.rs` 2063 行拆为 `narrative/**`（stage/plan/prompt/parse/snapshot/reconcile）；提交前二次 `build_plan` + `snapshot_hash` 的 CAS 语义与 `SYSTEM_PROMPT` 原文保留。涉及 `crates/inflow-pipeline/src/narrative`；验证：`cargo test -p inflow-pipeline` **114 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）。
- 2026-12-01：`narrative_update` 支持孤立 target 的单条叙事：单成员组件调用一次模型，严格 1 条且 item_ids 只含 target；单成员 proposal 只匹配单成员 agent 叙事，不覆盖多成员叙事；结果增加 `standalone` 与 `relation_count`。涉及 `crates/inflow-pipeline/src/narrative.rs`、`tests/narrative.rs`；验证：`cargo test -p inflow-pipeline` **114 passed / 0 failed / 0 ignored**（narrative 32），真实模型单条 smoke 通过（`target/mcp-round18/standalone-narrative/`）。
- 2026-12-01：`semantic_classification`/`narrative_update` 的 `allow_cloud` 默认改为 true（条目仍需 `cloud_allowed`，secret 永不发送）；配合 core 的云端默认迁移和流水线专用模型选择。涉及 `crates/inflow-pipeline/src/registry.rs`；验证：`inflow-pipeline` 测试通过，全 workspace **1647 passed / 0 failed / 0 ignored**。
- 2026-12-01：新增容错 JSON 提取 `model_json::parse_object`（Markdown 围栏、前后解释文字、平衡对象），分类/叙事共用；`invalid_json` 改为可重试（结构/语义错误仍 fatal），错误固定消息不泄漏模型原文。涉及 `crates/inflow-pipeline/src/{lib,model_json,classification,narrative}.rs`、`crates/inflow-pipeline/tests/{classification,narrative}.rs`；验证：`cargo test -p inflow-pipeline` **108 passed / 0 failed / 0 ignored**（含 fake provider first=retry_wait → second=succeeded），clippy/fmt 通过。
- 2026-12-01：用隔离的真实模型验证项目/旅行叙事、同一 item 多叙事、增长与缩边/拆分；记录模型偶发 `invalid_json` 与 item `cloud_policy` 无公开入口的缺口。涉及本文件；验证：MCP 读取 + 外部 Worker，最终 12 个叙事（项目 4、旅行 8），证据 `target/mcp-round18/V11-model/`。
- 2026-11-30：新增 `inflow-pipeline` 的注册/设置/执行/日志、Agent 分类、动态关系和多对多叙事，接入 core worker 与 facade；涉及 `crates/inflow-pipeline/`、`crates/inflow-core/`、`crates/inflow-parsing/`、`crates/inflow-storage/`；验证：`cmd /c scripts\check.cmd` → workspace **1605 passed / 0 failed / 0 ignored**（含多进程子进程重复输出 3 条既有口径），其中 pipeline 97、核心流水线 7。
