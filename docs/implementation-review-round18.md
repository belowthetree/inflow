# InfoWorld 实施与审查记录 · 第 18 轮

> 日期：2026-11-30  
> 方案：[`pipeline-narrative-design.md`](pipeline-narrative-design.md)  
> 范围：Rust 任务流水线、Agent 分类/标签、动态关联、多对多叙事、设置与任务详情。  
> 状态：已完成本轮回合的代码、分批审查与自动化门禁；真实模型质量和本轮新 UI 的真实 WebView 验收仍按 §4 列为未验证。

## 1. 执行口径

严格按方案的 T0 → T1 → T2 → T3 → T4a → T4b 批次执行；公共契约/schema 由主代理定稿，实现子代理使用 `dsh-opencode-go/deepseek-v4.1-flash`，每批由主代理查看真实 diff 并亲自复跑验收后才进入下一批。子代理不得执行 Git 写操作，测试不得写真实用户数据。

## 2. 设计与不变量

- 新增 `iw-pipeline`，复用 `iw-jobs` 的持久队列；一个 `process_pipeline` job 对一个 item revision，阶段行按 attempt 保留。
- schema v3 新增 `pipeline_runs`、`pipeline_stage_runs`、`pipeline_logs`、`item_relations`、`narratives`、`narrative_items`。
- 分类只接受一个 category 和有界 tags；写入同时校验 revision 与调用模型前分类基线，保留 format/revision/时间戳。
- 关系按 UUID 排序保存无向边，保留共享分类/标签证据；叙事只保存 item 索引，支持多对多和受影响范围的动态 reconciliation。
- 模型调用不持有写事务；无模型/云策略不允许记录跳过，非法输出和真实错误不伪装成功；日志不保存正文、完整 prompt、路径或秘密。
- 桌面新增流水线设置和任务详情；DTO 仍由 ts-rs 生成，Mock 不冒充真实持久化。

## 3. 分批审查

### T0：公共契约与数据骨架（主代理）

交付：书面方案与 docs 索引；`JobType::ProcessPipeline`；schema v3 六表、v1/v2→v3 immediate 迁移；`iw-pipeline` 公共 contracts 与内建 stage definitions；分类 CAS 仓储原语。

主代理审查发现/处理：

1. 初跑 domain 时 `job_type_values` 与 `parse_allowed_list_covers_every_value` 的固定清单未含新类型，已补齐，而非删除断言。
2. schema 测试硬编码 v2 且 v1 降级夹具未移除新表，已更新；迁移断言新增六表计数并保留 jobs/integrity/fk。
3. queue 非 item 类型错误的 allowed 列表最初漏掉 `process_pipeline`，审查源码时补齐。
4. 分类 CAS 新测试覆盖成功写入、旧 revision 和旧分类基线零写入，确认 format/revision/updated_at 不变。

验证：

- `cargo test -p iw-storage --test schema` → **13 passed / 0 failed / 0 ignored**（含无向边/自环、多对多成员与级联清理新用例）。
- `cargo test -p iw-domain -p iw-jobs -p iw-pipeline` → 各测试目标全过（domain 108 lib + 24 models + 9 retrieval；jobs 70；pipeline 骨架尚无行为测试）。
- `cargo test -p iw-storage --test repositories guarded_classification_requires_the_exact_revision_and_baseline` → **1 passed**。
- `cargo check --workspace` → 通过。
- `cmd /c scripts\check.cmd -Package iw-storage` 的 paths 套件仍有 **2 个既知 ACL 环境失败**（`runtime_acl_error`，sandbox 下无法收紧临时目录 ACL）；不得据此声称 storage 全量通过，最终门禁需用可执行 ACL 的环境复验。

### T1：执行器与可观测性（已通过）

子代理交付 settings/registry/runner/store/handler 与真实 SQLite/fake stage 测试。主代理首审未直接放行，发现并要求返工：未完成 run 的同 attempt 工序复用没有配置指纹；日志上限误取最早 1000 条；failure message 需要同时脱敏后再返回 worker。方案随之明确为“只有成功终态 run 直接收敛；未完成 run 重入按幂等工序重跑”，不引入伪指纹。

返工后另补未知 wire 字段 fail-closed、最新 1000 日志升序、路径/Bearer 脱敏和超 u32 的日志 id/duration。主代理复跑 `cmd /c scripts\check.cmd -Package iw-pipeline` → rustfmt 通过、clippy `-D warnings` 通过、**40 passed / 0 failed / 0 ignored**（registry 7、runner 21、settings 12）。改动未越过授权文件。

### T2：分类、关联与叙事

#### T2a：Agent 分类（已通过）

实现 `SemanticClassificationStage` 与 16 个真实 SQLite/fake provider 测试。主代理核对模型无工具、严格 JSON、单个 category、tags 规范化/上限、无模型/云策略跳过、revision+分类基线 CAS、旧 attempt 拒绝和结果/日志脱敏。复跑 `cmd /c scripts\check.cmd -Package iw-pipeline` → fmt/clippy 通过，iw-pipeline 合计 **56 passed / 0 failed / 0 ignored**（classification 16 + T1 40）。真实模型质量未验证。

#### T2b：动态关联（通过，带已登记限制）

实现 `RelationBuildStage`、关系写入/读取/BFS 批量 API 与 15 个测试。主代理核对参数化 category/json_each 候选、0.4/0.3 评分与证据、无向规范化、旧/新邻接 affected 集合、删旧建新回滚和 attempt/revision 守卫。复跑后 iw-pipeline **71 passed / 0 failed / 0 ignored**，fmt/clippy 通过。

限制须写模块文档：SQLite `lower()` 预筛只保证 ASCII 大小写，Rust 复核虽为 Unicode lowercase，但不能找回预筛漏掉的非 ASCII 大小写变体；候选匹配集没有独立 SQL 行数上限，热门词需要后续规范化标签索引/流式 top-N 优化。本轮不把它伪称为已解决。

#### T2c：叙事（返工后通过）

交付 `NarrativeUpdateStage`、叙事读写/helper、`PipelineRegistry::builtin()` 和动态测试。主代理审查组件 BFS、不可信输入、严格 JSON、提交快照 SHA-256、purpose/overlap 复用、多对多成员和 user 叙事保护时发现：含云端 blocked 成员的旧 Agent 叙事仍可能被提案匹配并全量替换成员，违反保留约束。已让原子代理在匹配候选中排除这类叙事，并新增“alpha(cloud)+hidden(local)+outside 混合旧叙事”的回归；旧 UUID/成员/revision 保留且只 stale，新叙事独立创建。

最终主代理复跑 `cmd /c scripts\check.cmd -Package iw-pipeline` → fmt/clippy 通过、**97 passed / 0 failed / 0 ignored**（narrative 26、classification 16、relation 15、T1 40）。真实模型质量与超大图性能未验证。

### T3：核心与解析集成（返工后通过）

交付 worker ProcessPipeline 装配、文本/URL/修订/解析同事务入队、设置/任务详情/叙事 facade、DTO 与 62 个 generated TS 文件。核心 capture 返回 job id 的原语义不变，流水线 priority=-2；无模型时分类/叙事跳过、关联可运行。

主代理审查/修复：
- `duration_ms: Option<u64>` 必须导出 `number | null`，不能为了过测试改成非空 number。
- 子代理发现 serde_json `arbitrary_precision` 使 untagged 设置值在 core 依赖图反序列化失败。首版 core 手工解析被主代理判定为重复契约，改为 pipeline contracts 与 core DTO 各自的显式 Deserialize，core 恢复委托 settings::load_settings；新增 wire roundtrip/非法输入测试。
- 完全权限下全 workspace 首轮仅有新测试 `job_details_survive_reopen_with_results_logs_and_failures` 失败：夹具向 `json_valid` 列写非法 JSON，被 schema 正确拒绝。主代理改成合法但不符合契约的 JSON，定点复跑 core pipeline **7/7 passed**；其余已执行目标通过。
- 默认 export 清理 generated 在本机权限环境仍 PermissionDenied，未伪称通过；改用同一 export 二进制写 `target/m18-generated-check-20261130`，主代理逐文件 SHA-256 比对 **62 个 binding 全部一致**。探针文件已在确认绝对路径后删除，诊断未修改 ACL。

### T4：桌面桥接与 UI

#### T4a：Tauri 与 TypeScript 桥接（已通过）

新增 `get_pipeline_settings`、`update_pipeline_settings`、`get_job_details`，注册冻结为 **35 = 33 数据 + 2 窗口**。DesktopBridge/Tauri/Mock/test stub 均接 generated DTO；Mock 设置仅内存深拷贝，任务详情明确 not_found，不伪造日志。主代理复跑：desktop Rust **14 passed / 0 failed / 0 ignored**，前端 **12 files / 98 passed**，typecheck 通过。真实 WebView invoke 留待最终说明。

#### T4b：设置与任务详情 UI（返工后通过）

新增 `usePipelineSettings`、`PipelineSettingsPanel`、`JobDetailsPanel`；设置新增第四页签“任务流水线”，按 definitions 渲染全局/工序启停与动态选项。任务中心每卡可内联查看阶段结果、错误和日志，详情读取有迟到响应保护，非 pipeline 与空 itemId 均有明确行为。清理 faster-whisper 的 Python 文案/输入。

主代理首审发现数值输入空白/非法会 `Number(...)` 后静默回退默认值，且全局关闭文案误称不入队；要求返工。最终空/非法/非整数显示字段级错误并聚焦、不调用保存，文案改为任务记录 no_work。主代理复跑 `npm test` → **13 files / 115 passed / 0 failed**；`npm run typecheck` 与 `npm run build` 通过。build 只有既有 Tauri `INEFFECTIVE_DYNAMIC_IMPORT` 警告。真实 WebView 截图、新 command 实际交互和真实模型未验证。

## 4. 最终验证

### 已通过的自动化门禁

- 统一入口 `cmd /c run.bat check` → **exit 0**：rustfmt、clippy `-D warnings`、Rust workspace、前端 Vitest 与 typecheck 全部通过；日志 `target/m18-final-check.log`。
- Rust workspace：101 条 `test result: ok` 结果行，按仓库既有多进程子进程输出口径合计 **1605 passed / 0 failed / 0 ignored**；其中 `iw-pipeline` **97 passed**，核心流水线集成 **7 passed**。101 行包含 `iw-storage/tests/concurrent.rs` 子进程重复打印的 3 条结果，沿用 M7/M8 统计口径，不把它描述成去重测试函数数。
- 桌面独立 Rust workspace：`desktop/src-tauri cargo test` → **14 passed / 0 failed / 0 ignored**。
- 前端：`npm test` → **13 files / 115 passed / 0 failed**；`npm run typecheck` 通过；`npm run build` 通过，只有既有 Tauri API `INEFFECTIVE_DYNAMIC_IMPORT` 警告。
- ts-rs：默认 export 在本机 generated 目录的清理步骤仍遇 PermissionDenied，未把它记为成功；改用同一 export 二进制写 `target/m18-generated-check-20261130`，主代理逐文件 SHA-256 比对 **62 个 binding 全部一致**。核心 export 一致性测试在完整 workspace 门禁中通过。
- `git diff --check` 通过。未执行 Git commit/push/stash/reset 等写操作。

### 交付内容对照

1. **流水线**：新增可注册工序协议、稳定顺序、Continue/Skip/Stop、逐 attempt 结果与最新日志、恢复/取消/旧 attempt 守卫；设置可启停和按定义配置。
2. **分类与关联**：Agent 产出一个分类和有界标签；分类 CAS 防覆盖；动态无向边带评分与证据，旧/新邻接进入受影响范围。
3. **叙事**：项目与旅行两个示例、多对多成员、组件增长/缩边/拆分、UUID 复用、旧成员清理和 user/blocked 叙事保护均有测试；core 可分页列出或按 item 反查。
4. **桌面**：35 个 command（33 数据 + 2 窗口）、流水线设置页签、所有任务卡片的只读详情，错误和日志均可见。

### 未验证与已知限制（不宣称完成这些项）

- 未调用真实远端/本地模型验证分类准确率、叙事质量、延迟或真实提示注入抵抗；自动化全部使用 fake provider。
- 未在本轮真实 Tauri WebView 中手测/截图新增设置和详情，也未跑三个新 command 的真实 invoke 交互；现有证据为 Rust command/core 测试、桥接测试和 React 组件测试。
- 关系 SQL 预筛的 `lower()` 只保证 ASCII 大小写；非 ASCII 大小写变体可能漏候选。热门分类/标签的匹配集可能较大，超大组件/超多叙事未做性能压测。
- 本轮不提供叙事可视化/编辑页、任意第三方可执行工序、DAG、人工分类锁或建议复核 UI；叙事仅有核心存储与读取。
- M8 的 whisper-cli/真实模型、签名、干净 Win11 等发布缺口不因本轮而改变。

所有受影响模块文档、docs 索引、desktop-contract、根 README、implementation-plan 与新模块 rust-pipeline 均已同步；新增模块也加入 `.dsh/skills/dev` 的后续阅读索引。

后续真实 MCP/桌面验证由其他会话按 [`mcp-verification-round18.md`](mcp-verification-round18.md) 逐项领取。2026-11-30 的验证会话已执行 V01–V12；2026-12-01 补充 6 个 MCP 工具后用真实模型重验 V11 通过，修复 `cloud_policy` 无公开入口与模型非 JSON 不可重试，并进一步把云端处理改为默认允许、迁移旧条目、增加流水线专用模型与任务详情叙事列表；随后为孤立条目增加单条叙事与旧库回填，并为信息卡片增加软删除。最新汇总 11 通过 / 1 受限 / 0 失败（V12 仍需真实模型质量与桌面 WebView 验收），记录见该文档 §7、§9、§10、§11、§12、§13。
