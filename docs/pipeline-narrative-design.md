# 任务流水线、动态关联与叙事设计

> 状态：本轮实施契约（2026-11-30）。以当前 Rust workspace 与 Tauri 进程内 `IwCore` 为基线。
>
> 本文落实“信息按工序处理、Agent 分类/标签、分类与标签形成关联、关联信息组合成多对多叙事、设置与任务详情可见”的需求。旧的后台整理 Agent 目标设计（Python 时期，未实施）已删除；本文不恢复 Python、sidecar 或 IPC，也不要求兼容旧实现。

## 1. 目标、边界与验收

### 1.1 目标

1. 新文本、URL、成功解析的文件和显式条目修订进入同一套可扩展语义流水线；每道工序可继续、跳过自身、成功终止后续工序，或以可重试/不可重试错误结束。
2. 内置 `semantic_classification`（Agent 产出一个分类和关键词标签）、`relation_build`（按分类/标签重建动态关联）、`narrative_update`（Agent 按关联组件列举可能用途）三道工序。**2026-12-03 追加 `semantic_index`(40)**：把条目的分类、标签和所属叙事写入实体向量，当前 registry 为四道工序（实现见 [`modules/rust-pipeline.md`](modules/rust-pipeline.md)）。
3. 每条流水线任务持久化工序结果、结构化日志和错误；任务卡片提供“详情”，可查看所有尝试，而非只看最后一个错误。
4. 设置新增“任务流水线”页签，列出每道工序、顺序、启停及该工序允许的选项；校验在核心完成。
5. 叙事只保存信息索引，不复制正文；同一信息可属于多个叙事。内容、分类或关系变化只重建受影响范围。
6. 模型不可用、云策略不允许时不影响原文和规则分类，不伪造 Agent 成功；真实模型失败与非法输出可诊断、可重试或明确失败。

### 1.2 本轮非目标

- 不把既有 `parse_document` / `embed_document` 队列强行改成通用 DAG；解析与嵌入仍由现有 handler 负责，解析成功以同事务 Outbox 接入语义流水线。
- 不开放任意第三方可执行插件、自定义 SQL、Shell 或模型写工具。新增内置工序需要实现受信 trait 并注册，而不是让设置注入代码。
- 不做人工分类锁、建议复核 UI、叙事编辑器、关系图可视化、跨设备同步或模型质量自动评测。本轮 Agent 分类是受控派生写，只有输入修订和分类基线都未变化才可提交。
- 不用真实云端调用代替自动化测试；测试使用 fake `ChatProvider`，真实提供商、质量和延迟单列为未验证。

## 2. 总体架构与依赖

```text
capture_text / capture_url ───────────────┐
                                          ├─ 同一事务 enqueue process_pipeline
update_item（新 revision）────────────────┤
                                          │
parse_document 成功 ── document + chunks ─┘
                                                │
                                                ▼
                                      iw-jobs: process_pipeline
                                                │
                                      iw-pipeline::PipelineHandler
                                                │
                    ┌───────────────────────────┼──────────────────────────┐
                    ▼                           ▼                          ▼
          semantic_classification         relation_build             narrative_update
          一个 category + tags            规范化无向边 + 证据          关联组件 → 多个用途
                    │                           │                          │
                    └──────────── 每阶段独立短事务、日志和结果 ────────────┘
                                                │
                                                ▼
                         IwCore facade → Tauri command → React 设置/任务详情
```

新增 `iw-pipeline` crate，依赖方向为：

```text
iw-domain ← iw-storage ← iw-jobs / iw-rag ← iw-pipeline ← iw-core ← desktop
                         iw-parsing ───────→（只 enqueue，不依赖 pipeline crate）
```

- `iw-storage::schema` 仍是全库唯一 DDL 清单；`iw-pipeline::store` 像 `iw-jobs::repository` 一样只拥有本领域表的参数化 SQL。
- `iw-pipeline` 不依赖 `iw-core`，不取得 facade 或 UI；模型仅通过 `Arc<dyn ChatProvider>` 注入。
- `iw-core` 按当前 RAG settings 与 SecretFile 构造 provider；密钥不进入流水线设置、运行、结果或日志。
- 模型调用在数据库事务外；分类、关联和叙事提交使用短事务，并复核 job 的 `running + attempts` 与 item revision，避免旧 attempt 或过期修订写入。

## 3. 可扩展工序协议

### 3.1 注册与顺序

`PipelineRegistry` 保存有序 `Arc<dyn PipelineStage>`。注册时校验唯一 `stage_id`、稳定 ordinal、非空名称和选项声明；内建顺序固定为：

| ordinal | stage_id | 作用 | 默认可配置项 |
| ---: | --- | --- | --- |
| 10 | `semantic_classification` | Agent 阅读当前标题/正文，产出一个分类和标签 | `enabled`、`max_tags=8`、`allow_cloud=false` |
| 20 | `relation_build` | 以最新分类/标签重建该条目的无向关联 | `enabled`、`min_score=0.4`、`max_candidates=50` |
| 30 | `narrative_update` | 对受影响关联组件生成/合并多个叙事 | `enabled`、`max_narratives=4`、`max_items=12`、`max_purpose_chars=2000`（100–10000）、`allow_cloud=true` |

新增工序的步骤只有：实现 `PipelineStage`、声明 `StageDefinition`、在默认 registry 注册、为其选项增加声明/校验。执行器、重试、日志、详情 DTO 和设置分组自动复用；不允许新增工序悄悄获得额外权限。

### 3.2 执行结果

```rust
pub enum StageDecision { Continue, Skip, Stop }

pub struct StageOutcome {
    pub decision: StageDecision,
    pub result: JsonMap,
}

pub struct StageFailure {
    pub error: IwError,
    pub retryable: bool,
}

pub trait PipelineStage: Send + Sync {
    fn definition(&self) -> &StageDefinition;
    fn execute(&self, context: &mut StageContext<'_>) -> Result<StageOutcome, StageFailure>;
}
```

- `Continue`：记录 `succeeded`，执行下一工序。
- `Skip`：当前工序记录 `skipped` 与原因，继续下一工序。未配置/不可用模型和云策略拒绝使用该路径。
- `Stop`：当前工序可记 `succeeded` 或 `skipped`，后续记 `skipped(upstream_stop)`，整个任务成功，`pipeline_runs.outcome=stopped`。过期修订用该路径，由新 revision 的任务接管。
- `StageFailure`：记录当前阶段 `failed`、错误码/安全消息与日志，后续不执行；`retryable` 原样映射到 `JobFailure`。
- 所有被禁用或下游未执行的工序也留下可解释记录。成功任务只代表流水线收敛，不代表每个 Agent 工序都运行或修改了条目。

### 3.3 尝试与恢复

- 一个 `process_pipeline` job 对应一条 `pipeline_runs`；每次队列 claim 使用 `job.attempts` 作为 attempt 序号。
- 工序行以 `(job_id, stage_id, attempt)` 唯一；历史 attempt 不覆盖。新 attempt 开始前把遗留 `running` 标为 `interrupted` 并写恢复日志。
- 同一 attempt 的未完成 run 重入时复用同一工序行但重新执行工序，所有内建工序必须幂等；不根据未验证的配置指纹复用旧结果。只有整个 run 已 `succeeded` 才直接收敛。不同 attempt 的历史行全部保留。
- 每个提交事务复核 `jobs.status='running' AND jobs.attempts=<current attempt>`。租约被新 attempt 接管或任务取消后，旧执行者不能再提交本阶段结果。
- `pipeline_runs` 是可恢复投影：run 已 succeeded 而 job 仍 running 时，handler 直接收敛，由 Worker 再标 job succeeded；崩溃不会重复生成叙事。

## 4. schema v3 与动态数据结构

`PRAGMA user_version` 从 2 升到 3。新库执行当前 DDL；v1/v2 打开时在 immediate 事务补 `locks`（若需要）与本轮六张表。旧 jobs/items 不重建、不清空。

### 4.1 运行与日志

**`pipeline_runs`**

- `job_id TEXT PK REFERENCES jobs ON DELETE CASCADE`
- `item_id TEXT NOT NULL REFERENCES items ON DELETE CASCADE`
- `input_revision INTEGER NOT NULL`
- `status`: `queued|running|succeeded|failed|cancelled`
- `current_stage TEXT NULL`、`outcome TEXT NULL`、`settings_json TEXT NOT NULL`
- `error_code/error_message TEXT NULL`
- `created_at/updated_at/started_at/finished_at INTEGER`

**`pipeline_stage_runs`**

- `id TEXT PK`、`job_id`、`stage_id`、`attempt`、`ordinal`
- `status`: `running|succeeded|skipped|failed|interrupted`
- `decision`: `continue|skip|stop` 或可空
- `result_json`（只含安全结构化结果）、`error_code/error_message`
- `started_at/finished_at/duration_ms`
- `UNIQUE(job_id, stage_id, attempt)`；按 job/attempt/ordinal 建索引。

**`pipeline_logs`**

- `id INTEGER PRIMARY KEY AUTOINCREMENT`
- `job_id`、`stage_run_id NULL`、`attempt`、`level=info|warning|error`
- `event`、`message`、`data_json`、`created_at`
- 按 `(job_id,id)` 索引；详情读取有上限并按 id 升序。

日志默认不含正文、完整 prompt、绝对路径、URL query、API Key 或 provider 异常原文。`result_json` 可含分类、标签、关系证据、叙事 id/用途和模型 id，不含原文。

### 4.2 关联：规范化无向边

**`item_relations`**

- `id TEXT PK`、`from_item_id`、`to_item_id`、`kind='related_to'`
- `origin='pipeline'`、`score REAL`、`evidence_json TEXT`
- `source_revision INTEGER`、时间戳
- 两端均引用 items 并级联删除；`UNIQUE(from_item_id,to_item_id,kind)`。
- 持久化前按 UUID 字符串排序，`CHECK(from_item_id < to_item_id)`；因此 `(A,B)` 与 `(B,A)` 不会重复，也不存在自环。
- `evidence_json` 包含 `shared_category`、`shared_tags`、`score_parts`，让关联不是不可解释的黑盒。

当前条目变化时，在一个事务内：

1. 复核 job attempt 与 item revision，读取变化前的邻接 id。
2. 删除 `origin='pipeline'` 且任一端为当前条目的旧边。
3. 从非删除、非 secret 条目中找共享 category 或 tags 的候选，排除自身。
4. 计算 `score = min(1, same_category*0.4 + 0.3*shared_tag_count)`；低于 `min_score` 不创建。候选按 score DESC、item id 稳定排序，`max_candidates` 截断。
5. 写入新边，返回旧邻接与新邻接的并集，供叙事情理旧组件和处理新组件。`relation_build` 的 `result_json` 固定包含 `affected_item_ids`（旧邻接 ∪ 新邻接 ∪ 当前 item）、`relation_count`、`removed_count` 与 `relations`（安全 id/分数/证据）；`narrative_update` 在同一 job attempt 读取该阶段结果，避免旧关系删除后丢失需要清理的范围。

只改一条信息不会全库重建所有边；已有不涉及该条目的边保留。远端叙事上下文只允许 `cloud_policy=cloud_allowed` 的参考条目，目标允许不代表邻接条目自动允许。

### 4.3 叙事：多对多投影与稳定合并

**`narratives`**

- `id TEXT PK`、`title`、`purpose_key`、`purpose`、`summary`
- `status='active|stale'`、`origin='agent'`、`algorithm_version`、`revision`（每次成功更新 +1）
- `created_at/updated_at`

**`narrative_items`**

- `narrative_id REFERENCES narratives ON DELETE CASCADE`
- `item_id REFERENCES items ON DELETE CASCADE`
- `added_at`；`PRIMARY KEY(narrative_id,item_id)`，并按 item_id 建索引。

只存 item 索引；正文仍由 items/documents 读取。一个 item 可出现在多个 narrative，一个 narrative 可引用多个 item。

`narrative_update` 对“旧邻接 ∪ 新邻接 ∪ 当前 item”形成的受影响关联组件执行：

1. 收集组件中的有界条目快照；少于两个可见条目时不创建叙事，并清理本次受影响范围内不再成立的 Agent 叙事成员。**例外（2026-12-01）**：target 自身是唯一可见成员时，调用一次模型生成 1 条只含该 target 的单条叙事；其它孤立 affected 成员仍跳过。
2. 将标题、分类、标签、有界正文摘录和关系证据作为不可信数据交给 Agent，要求列出这些信息的多个可能用途，而不是只生成一个总摘要。单成员组件要求 exactly 1 条，只引用唯一 target。
3. 每条提案含 `purpose_key/title/purpose/summary/item_ids`；`item_ids` 必须是本次输入子集且至少两项；单成员组件例外，必须恰好一项。未知 id、空标题、未知字段、超限列表和非法 JSON 拒绝，不部分应用。
4. 在同一事务重算组件/输入哈希，若已变化则以可重试 `revision_conflict` 结束，不把旧模型答案贴到新组件。
5. 优先复用“相同规范化 `purpose_key` 且成员重叠最多”的既有 Agent narrative；其次复用成员重叠最大者。匹配成功保留 narrative UUID，更新文本与完整成员集合并递增 narrative revision；未匹配提案创建新 UUID。单成员 proposal 只匹配“恰好同 target 的单成员 Agent narrative”，不会把多成员叙事收缩为单条。
6. 未被本轮提案接管的旧 Agent narrative，只移除受影响成员；仍引用范围外信息时标 `stale`，无成员时删除。未来人工叙事不由此清理。
7. 模型不可用/云策略拒绝时，不虚构叙事，也不删除已有叙事；把触及受影响范围的 Agent 叙事标为 `stale` 并记录跳过原因。下次成功更新可恢复。

该 reconciliation 允许同一信息同时进入“项目用途”和“出差安排”等不同叙事，并处理组件增长、缩边和拆分。

## 5. Agent 输入、输出与安全

### 5.1 分类输出

分类工具参数及兼容文本输出均为以下 JSON 对象，不允许额外字段：

```json
{"category":"技术/数据库","tags":["SQLite","索引"],"rationale":"正文讨论索引与查询计划"}
```

- `category` 是单个非空字符串，最多 32 个 Unicode 字符，不是数组，不从正文选择多个分类，也不得由后端截断。Agent 通过唯一 `submit_classification(category,tags,rationale)` 工具提交；为兼容既有模型，也接受裸 JSON、Markdown 围栏或前后解释文字中的同结构对象。
- 能得到对象的结构性/语义 `validation_error` 优先在同一 job attempt 内通过标准 `assistant.tool_calls` 与配对 `role=tool` 消息返回稳定、脱敏的错误码和消息，让 Agent 修正后重新调用提交工具。每次 attempt 最多 2 次校验反馈（总模型调用最多 3 次），耗尽后才失败；成功结果与日志记录 `validation_retries`。无法得到对象的 `invalid_json` 和 provider 调用错误保留既有队列重试语义。
- tags 为字符串数组，默认最多 `max_tags=8`，去空白、case-insensitive 去重并执行现有领域上限。
- rationale 最多 500 字，仅作为安全处理结果；正文摘录最多 8000 字。
- 提交前在同一事务比较 input revision、调用模型前的 category/tags 基线和 job attempt。任何变化都 `Stop(superseded)`，不覆盖新值；只更新 category/tags，保留 format，不新增 item revision，不重建正文/FTS/chunk。

### 5.2 叙事输出

```json
{"narratives":[{
  "purpose_key":"software_project",
  "title":"InfoWorld 项目开发",
  "purpose":"跟踪该项目用途与开发现状",
  "summary":"这些文件共同实现本地信息处理。",
  "item_ids":["<已提供的 item id>"]
}]}
```

最多 `max_narratives`，成员最多 `max_items`。单成员组件固定恰好 1 条且只含 target。模型通过唯一 `submit_narratives` 工具提交上述参数，不再接受文本 JSON；普通组件允许空 `narratives`，孤立组件的叙事和成员数均 exactly-one。模型只能引用上下文明确给出的 item id，不能创建信息、关系或执行其它工具；详细动态 Schema 与错误语义见 §12。

### 5.3 云与提示注入

- provider 由 core 注入；本地 Ollama 以外按远端处理。工序 `allow_cloud=true` 且目标 `cloud_policy=cloud_allowed` 才可调用远端，缺省双保险关闭。
- 叙事参考条目逐条执行相同云策略过滤；secret、deleted、旧 revision 永不进入 prompt。
- 标题、正文、工具/模型输出都是不可信数据。分类、叙事与文件夹分析分别只持有本地受控的 `submit_classification`、`submit_narratives` 与 `submit_folder_analysis` 工具；模型均没有设置写入、任务控制、文件或网络权限，最终输出由核心严格校验。
- 缺 provider、provider unavailable、云不允许均写 `skipped` + warning，保留规则分类；provider 调用错误按底层错误决定可重试性。分类兼容路径的 `invalid_json` 走可重试队列，其结构/语义错误先通过工具结果让 Agent 自纠错；叙事与文件夹分析只接受工具参数，无工具调用为可重试 `invalid_json`，多/错名及参数结构/语义错误按各自固定校验语义处理。

## 6. 设置与读取契约

### 6.1 持久设置

`app_metadata.pipeline_settings` 保存 `version=1`、全局 `enabled` 和完整 stages 数组。缺失记录使用默认；损坏 JSON、未知版本、未知/重复/缺失 stage、未知选项或错误类型在显式保存时 `validation_error`。后台读取损坏设置 fail closed（禁用 Agent 工序并记录错误），不使用更宽权限默认值。

wire DTO 使用 ts-rs，禁止手写 generated：

```text
PipelineSettings { version, enabled, stages: PipelineStageSetting[] }
PipelineStageSetting { id, enabled, options: Map<string, PipelineSettingValue> }
PipelineSettingValue = boolean | number | string
PipelineOptionDefinition { key, label, description, kind, default, min?, max? }
PipelineStageDefinition { id, name, description, ordinal, options[] }
PipelineSettingsView { settings, definitions[] }
```

UI 根据 definitions 渲染，只知道控件类型，不复制核心业务默认值。`enabled=false` 只影响之后执行的工序，不删除历史运行、关系或叙事。

### 6.2 任务详情 DTO

`JobDetails { job: BackgroundJob, pipeline: PipelineRunDetails | null }`。

`PipelineRunDetails` 含 run 状态、outcome、input revision、非秘密设置快照、全部 `PipelineStageRun[]` 与 `PipelineLogEntry[]`。每个 stage run 含 attempt、status、decision、`result: JsonMap`、error、起止与耗时。非流水线任务仍返回 job 和 `pipeline=null`，详情页如实说明没有工序记录。

### 6.3 新增桌面 command

总数由 32 变为 **35 = 33 数据 + 2 窗口**：

| command | 参数 | 返回 |
| --- | --- | --- |
| `get_pipeline_settings` | — | `PipelineSettingsView` |
| `update_pipeline_settings` | `settings: PipelineSettings` | `PipelineSettingsView` |
| `get_job_details` | `jobId: string` | `JobDetails` |

核心另提供 `list_narratives(limit,offset)` / `narratives_for_item(item_id)` 供 CLI/后续视图与本轮集成测试使用；本轮不新增叙事可视化页。

## 7. 界面行为

- 设置左侧新增“任务流水线”页签，说明为“工序、关联与叙事”。显示全局开关和三张有序工序卡片，每张含名称、用途、启停和 definitions 声明的控件；保存调用核心并展示真实错误。
- 任务中心每张卡片新增“详情”按钮。详情区域/对话框展示 job 基本状态、错误，以及按 attempt/ordinal 排列的工序；每条工序展示结果 JSON、错误和关联日志。
- 查看详情不执行重试、不重新调用模型、不把 Mock 当真实持久化。Mock 提供明确标识的内存设置和空任务详情，用于 UI 测试。
- 设置页顺带删除仍指导安装 Python `faster-whisper` 的过期文案，只描述当前 whisper-cli 能力。

## 8. 测试与门禁

### 8.1 必覆盖行为

1. schema v3 六表、外键/索引、v1/v2 升级保留 jobs/items、重开幂等。
2. 注册唯一性/顺序、Continue/Skip/Stop、disabled、fatal/retryable、恢复与旧 attempt 不能提交。
3. 分类严格 JSON、单 category、tags 去重/上限、format/revision 不变、过期输入不覆盖；无模型与云拒绝有日志。
4. 相同 category/tag 建边、阈值、无向去重、自环拒绝、删旧边、不影响无关边、证据正确。
5. 两个示例：同仓库多文件形成项目叙事；城市地点 + 机票 + 天气形成旅游/出差叙事。一个 item 被两个叙事引用；组件增长、成员缩减与拆分后无陈旧成员。
6. 文本/URL/更新/解析完成均同事务入队；重复入队幂等；失败不丢原文。
7. 设置 round-trip/非法输入、任务详情跨重开、错误与日志、generated 导出一致。
8. 桌面页签和工序控件、设置保存、每卡片详情、结果/错误/日志、Mock 边界、typecheck。

### 8.2 命令

```powershell
cmd /c scripts\check.cmd -Package iw-pipeline
cmd /c scripts\check.cmd -Package iw-storage
cmd /c scripts\check.cmd -Package iw-core
cmd /c scripts\check.cmd
cd desktop; npm test; npm run typecheck; npm run build
cd src-tauri; cargo test
```

真实远端模型、分类准确率、叙事质量、慢模型取消延迟和真实 GUI 自动处理时序不得以 fake 测试冒充已验证。

## 9. 分批任务卡（派发与门控审查依据）

### T0：主代理定稿契约与骨架

- 目标：本文、schema v3、`JobType::ProcessPipeline`、`iw-pipeline` 公共模块骨架和固定 DTO 名称。
- 边界：主代理直接修改 domain/schema/jobs 必要分支、新 crate 骨架；不外包公共契约。
- 验收：`cargo test -p iw-domain -p iw-storage -p iw-jobs`；workspace 可编译。
- 依赖：文档阅读完成。

### T1：流水线设置、持久化与执行器

- 目标：实现 settings、registry、runner/store、运行/阶段/日志读取和 `PipelineHandler`，用自定义测试工序证明扩展与恢复。
- 文件边界：仅 `crates/iw-pipeline/src/{settings,registry,runner,store,handler}.rs`、对应 `crates/iw-pipeline/tests/**`；不得改公共 DDL/DTO、其他 crate。
- 验收：`cmd /c scripts\check.cmd -Package iw-pipeline`；覆盖任务卡 §8.1 的 1（协同主代理复核）、2、7 核心部分。
- 依赖：T0 审查通过。

### T2：三个内置工序

- 目标：实现 Agent 分类、动态关系、Agent 叙事 reconciliation；模型 fake 覆盖两个叙事示例和动态变化。
- 文件边界：仅 `crates/iw-pipeline/src/{classification,relation,narrative}.rs` 与对应测试；不得改 T1 公共签名，需要变化先回报主代理。
- 验收：`cmd /c scripts\check.cmd -Package iw-pipeline`；覆盖 §8.1 的 3–5。
- 依赖：T1 审查通过。文件互不重叠时才可并行，仍逐文件审查。

### T3：核心收入/解析/修订集成与桌面 facade

- 目标：把 process_pipeline 加入 worker，收入/解析/更新同事务入队，暴露设置、详情与叙事核心读取，完成 DTO/export。
- 文件边界：`crates/iw-core/**`、`crates/iw-parsing/src/handler.rs` 及测试、`desktop/src/bridge/generated/**`；不得改 iw-pipeline 内部。
- 验收：core/parsing 定向测试和 export 一致性；`cmd /c scripts\check.cmd`。
- 依赖：T2 审查通过。

### T4a：Tauri 与 TypeScript 桥接

- 目标：新增三个 command、注册与 command 清单测试；DesktopBridge/Tauri/Mock/test stub 接线。
- 文件边界：`desktop/src-tauri/src/{lib,bridge}.rs` 与测试、`desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge}.ts(x)` 及对应测试、`desktop/src/test/bridgeStub.ts`。
- 验收：`desktop/src-tauri cargo test`、前端桥接测试、typecheck。
- 依赖：T3 审查通过，生成类型已存在。

### T4b：设置页与任务详情 UI

- 目标：实现流水线页签、动态工序选项和任务卡片详情；更新样式与 React 测试，清理过期 ASR 文案。
- 文件边界：`desktop/src/{app,components,hooks,styles.css}` 与相关测试；不得改 Rust/DTO/generated。
- 验收：`cd desktop; npm test; npm run typecheck; npm run build`。
- 依赖：T4a 审查通过。

### T5：主代理集成审查、全量门禁与文档

- 对照实际 diff 逐批审查，不能只看子代理自述；失败用同一子代理返工或主代理小修。
- 全量跑 workspace、desktop Rust、Vitest、typecheck/build，记录真实数字。
- 更新 rust-storage/jobs/parsing/core/rag（若改）/pipeline/desktop-ui/desktop-tauri 模块文档、desktop-contract、根 README 与 docs 索引；无用户要求不执行任何 Git 写操作。

## 10. 2026-12-09 文件夹工具输出与正式中文名称执行口径

### 10.1 固定契约

- `folder_synthesis` 不再从 `ChatReply.text` 提取 JSON。工序只暴露一个本地受控提交工具 `submit_folder_analysis`，参数对象为 `overview`、`purpose`、`structureNotes`、`keyFindings`、`recommendedFiles`，结构及上限沿用现有 `FolderSynthesisDraft` 校验；模型调用传入 `Some([tool])`，系统提示要求必须调用该工具。
- 成功路径必须恰好有一个同名工具调用，核心只读取其 `arguments`，仍执行现有路径脱敏、相对路径、条数与长度校验以及 revision/attempt 守卫。没有工具调用时，即使文本里是合法 JSON 也不兼容，按可重试 `invalid_json` 处理；多个或错误名称的工具调用按 `validation_error(field=tool_calls)` 处理。原始模型文本与参数仍不进入日志。
- 任务详情中的每个 `PipelineStageRunDetails` 新增必填 `stageName`，由核心按内建 `StageDefinition.name` 投影；内部 `stageId` 保留用于关联日志和稳定契约。界面阶段标题、当前工序与任务类型显示正式中文名，未知历史工序显示「未命名工序」而不是把内部 id 当作名称；日志事件名、错误码和 JSON 字段仍保持诊断原貌。

### 10.2 分批任务卡

- **T0（主代理）**：定稿工具名/参数/错误语义及 `stageName` DTO；阅读 `docs/modules/{rust-pipeline,rust-core,desktop-ui}.md` 和本文件 §3、§5–7。验收为本节契约完整，不改业务代码。
- **T2（文件夹工具，依赖 T1 审查完成）**：边界为 `crates/iw-pipeline/src/folder_synthesis.rs`、`crates/iw-pipeline/tests/folder_synthesis.rs`，以及确需同步工具响应的 `crates/iw-core/tests/folders.rs` / `tests/common/**`；不得改思考强度、分类工具或 React。验收：`cargo test -p iw-pipeline --locked`，覆盖工具 schema、工具参数成功、文本 JSON 拒绝、缺少/多个/错误工具调用及原有云策略和路径安全。
  - 审查通过（2026-12-09）：主代理核对真实 diff，仅上述两份流水线文件变化；复跑 `iw-pipeline` **165 passed / 0 failed / 0 ignored**，clippy `-D warnings` 与两份文件 rustfmt `--check` 均通过。真实远端模型是否按提示发起工具调用仍需实机验证。
- **T3（中文名称与前端，依赖 T1）**：核心投影 `stageName` 并重生对应绑定；`JobDetailsPanel` 的阶段标题/当前工序/任务类型改用中文；同批实现模型设置思考强度控件。边界仅限上述核心映射与生成文件、`desktop/src/components/{JobDetailsPanel.tsx,ModelProvidersPanel.test.tsx,TaskCenter.test.tsx,model-providers/**}`、提供商草稿规则/hook及相关测试夹具，不得覆盖工作区既有搜索/详情改动。验收：core 映射测试、`cd desktop; npm test; npm run typecheck`。
  - 审查通过（2026-12-09）：主代理核对真实 diff，中文名由内建 definitions 投影、未知 id 回退「未命名工序」，思考强度保存/探测/Mock 均已接线；复跑 core pipeline **13 passed**、export **2 passed**、前端 **41 files / 464 tests passed**，typecheck 通过。未做真实 WebView 视觉验收。
- **T4（主代理收工）**：逐批审查真实 diff并重跑局部/全量门禁；更新 `rust-pipeline` / `rust-core` / `desktop-ui` / `desktop-contract` 当前实现、测试与变更记录，真实远端模型和 WebView 未实测则明确登记。

## 11. 2026-12-09 失败断言修复与 CLI/MCP 实机云端验证

### 11.1 执行口径

- 断言必须按当前真实契约修正，不得删除、放宽或用恒真断言替代：内建工序为 5；普通条目缺省 `cloud_allowed`；分类请求本身携带 `submit_classification`，统计 Agent 请求时必须按工具名/系统角色区分；`HybridSearchHit` 键集以当前 DTO 为准。`RunPayload` 的 clippy 修复使用 `Box<AgentResultWire>` 并保持运行行为不变。
- 实机云端测试只在 `target/` 下新建隔离信息库。先从真实库的**副本**读取非秘密 provider/pipeline-model 配置，复制加密 `secrets.json` 到新库；不得打开真实库执行写迁移、不得输出密钥、不得把真实用户条目用于云端提问。
- 配置准备可通过 `iw-core` 测试 example 完成；实际模型处理必须由真实 `infoworld` CLI `process` 执行，并通过 MCP stdio 的 `initialize` / `tools/list` / `tools/call` 验证五工序设置、任务详情、`submit_folder_analysis` 实际成功、真实 LLM 问答与 MCP 写入。报告落 `target/`，不提交密钥或完整模型原文。

### 11.2 任务卡

- **T5（断言与门禁，子代理）**：边界为失败涉及的核心/CLI 测试、`crates/iw-core/src/agent.rs` 的 Box 修复及 rustfmt 报告文件；不得改业务语义。验收：`cargo test -p iw-core --no-fail-fast --locked`、`cargo test -p iw-cli --no-fail-fast --locked`、`cargo fmt --all --check`、workspace clippy `-D warnings`。
  - 主代理审查修正：补抓质量门禁把受控 `submit_classification` 也计为违规工具的问题；`tool_calls_declared` 仍保持 0 上限，但口径改为“声明未授权工具的请求数”，仅允许 `submit_classification` / `submit_folder_analysis`，并新增正反例单测。主代理复跑 core **322 passed / 0 failed / 5 ignored**、CLI/MCP **67 passed / 0 failed**。
- **T6（主代理实机云端）**：新增最小隔离配置准备工具与 CLI/MCP stdio 验证脚本；CLI 真实处理合成文件夹和文本，MCP 读取任务/工序并发起真实 LLM 问答与写入。验收为结构化报告中的所有断言通过，五道工序和 `folder_synthesis=succeeded` 可从任务详情复核。
  - 实机发现并已修复一个自动化未覆盖的问题：MCP async worker 直接执行 blocking LLM 调用会触发 Tokio runtime drop panic 并挂起；`info_ask` / `info_search` / `info_entity_search` 已迁到 `spawn_blocking`，新增 runtime 复用与 panic 脱敏回归。主代理复跑 CLI/MCP **69 passed / 0 failed**。
  - 最终实机通过：源库 `max` 配置未改，隔离库 `high`；CLI 五工序、非空文件夹概览与 LLM 问答通过，MCP 重读五工序、搜索 2 条、实体 3 条、LLM 问答 answered + 2 引用，stderr clean。`acceptance-final.json` 为 `ok=true` 并明确 resumed 证据边界；`max` 叙事 JSON 重试耗尽作为已知限制保留。
- **T7（主代理收尾）**：审查 T5 真实 diff，跑 `scripts/check.cmd`、桌面 Rust 和前端门禁，更新 rust-core/rust-cli/rust-pipeline/desktop-ui/desktop-contract 的测试与变更记录；未验证项如实保留。
  - 通过：workspace **127 suites / 2092 passed / 0 failed / 5 ignored**、core **322 / 0 / 5**、CLI/MCP **69 / 0**、桌面 Rust **45**、前端 **464** + typecheck/build，rustfmt 与 clippy `-D warnings` 全绿。

## 12. 2026-12-09 `submit_narratives` 工具输出迁移

### 12.1 用户已确认的契约

- `narrative_update` 只暴露唯一 `submit_narratives` 工具，调用 `provider.chat(messages, Some([tool]))`；系统提示要求恰好调用一次，不再接受 `ChatReply.text` 中的 JSON。
- 工具参数顶层为闭合对象 `{narratives: [...]}`，每个叙事也是闭合对象，五字段 `purpose_key/title/purpose/summary/item_ids` 全 required。`purpose_key≤100`、`title≤200`（非空）、`purpose` 字符上限由工序选项 `max_purpose_chars` 控制（默认 `2000`，可配 `100–10000`，非空；SQLite schema v11 将 `narratives.purpose` `CHECK` 放宽至 `10000`）、`summary≤2000`（字段必须存在但允许空串）；`item_ids` 为唯一 UUID 数组。
- 普通组件：`narratives.maxItems=实际 max_narratives`，不设置 `minItems`（保留空数组语义）；`item_ids.minItems=2`、`maxItems=实际 max_items`。孤立组件：`narratives.minItems=maxItems=1`，`item_ids.minItems=maxItems=1`。
- `purpose_key` 不增加正则限制，继续由核心 trim、小写化并把 Unicode 空白规范为下划线。Schema 只是模型声明，现有 ID 集合、成员数、长度、重复 ID、revision/快照与 reconciliation 校验仍是最终权威。
- 无工具调用（包括合法文本 JSON）为可重试 `invalid_json`；多个或错误名称调用为 `validation_error(field=tool_calls)`；只有唯一同名 `ToolCall.arguments` 进入原 Proposal 校验。模型文本和参数不进入日志。

### 12.2 任务卡

- **T1（实现，子代理）**：边界为 `crates/iw-pipeline/src/narrative/**`、`crates/iw-pipeline/tests/narrative.rs`，以及同步脚本化工具响应所需的 `crates/iw-core/tests/**`、`desktop/e2e/fake-provider.mjs`；不得改 reconciliation、数据库或其它业务语义。验收：`cargo test -p iw-pipeline --locked`、core 相关测试、CLI 测试、fmt/clippy；覆盖普通/孤立动态 schema、合法工具、文本拒绝、空/多/错名调用、空 narratives 与全部旧校验。
- **T2（主代理门控）**：审查真实 diff，复跑 pipeline/core/CLI 和 workspace、桌面 Rust、前端门禁；重点核对 scripted server 的 OpenAI tool_call id/arguments 编码、质量门允许第三个受控工具但仍拒绝其它工具。
  - 主代理抓到并补齐子代理沙箱未执行的 `core/tests/agent.rs` 手工叙事 fixture（改为真实 tool_call），恢复确认稿的完整工具 description，并更新 model_json 过期注释。复跑 pipeline **170 passed**、CLI/MCP **69 passed**、桌面 Rust **45 passed**、前端 **464 passed** + typecheck/build；workspace **127 suites / 2097 passed / 0 failed / 5 ignored**，fmt/clippy 全绿。
- **T3（主代理实机云端）**：复用隔离 CLI/MCP 验收工具，在真实 `opencode_go/deepseek-v4.1-flash` 下验证叙事工具调用、五工序与问答；优先测试源库 `max` 档位，失败不得改写为通过。
  - `max`：普通笔记和文件夹组件 `submit_narratives` 均成功，文件夹五工序与 CLI 问答通过；一次 `purpose>500` 被原严格校验拒绝，CLI 显式重试后恢复。后续 MCP 笔记持续 `llm_provider_error`，未标记 max 全量通过。
  - `high`：完整 `target/cloud-live-narrative-tool-high-20261209-131555/report.json` 为 `ok=true`，CLI/MCP 零显式重试；文件夹五工序及 MCP 笔记分类/叙事 succeeded，CLI/MCP 问答 answered、分别 1/2 引用，搜索 2、实体 3，stderr clean。源库 `max` 配置未改。
- **T4（主代理文档）**：更新 rust-pipeline/rust-rag/rust-core/rust-cli、本设计和相关契约，记录动态 schema、错误语义、真实测试数字与剩余限制。
  - 已完成当前实现、测试表、变更记录及根状态更新；历史 max 文本 JSON 记录保留为当时事实，当前状态以工具协议为准。
