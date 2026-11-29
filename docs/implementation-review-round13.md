# 第十三轮审查记录：Rust 重写 M4（RAG 与模型接入）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §5、§8 M4、§9、§10；[`rag-agent-mcp-design.md`](rag-agent-mcp-design.md) §2–§5；[`ui-multi-provider-design.md`](ui-multi-provider-design.md)；[`ui-model-discovery.md`](ui-model-discovery.md)
> 基线：M3 已交付，workspace **711 passed / 0 failed / 0 ignored**，Python **1162 passed**，桌面 Rust **59 passed / 1 ignored**，前端 **86 passed**。
> 状态：**已交付（M4 T0–T8 全部通过，2026-11-29）；下一步 M5**
> 模型：后续实现子代理使用用户指定的官方 `deepseek-account/deepseek-flash`；每批主代理看真实 diff、亲跑验收，通过才派下一批。

## 1. 目标与边界

交付 `crates/iw-rag` 与 core 集成：本地哈希 embedding、真实 embed handler、批量/增量/影子代际、FTS+向量 RRF、预过滤与降级、抽取式/生成式回答、引用校验、`no_answer`、`cloud_policy` 逐条外发控制、OpenAI 兼容/Ollama HTTP 与流式、`rag_settings` v2、多提供商/独立密钥、模型发现与连接测试。

- 不新增 SQLite schema：复用 M1/M2 的 `chunks`、`chunk_embeddings`、`embedding_generations`、`app_metadata` 与 `jobs`。
- 复用 `iw_storage::vectors::{Embedder, EmbeddingIndexStatus, ensure_current, index_document, index_item, index_pending, search_text}`、`SearchFilters`/chunk hits 与 `iw-storage` 的 provider-scoped DPAPI `SecretFile`。
- `iw-rag → iw-domain/iw-storage/iw-jobs`；`iw-core` 负责 facade 与 handler 装配；jobs 不反依赖 rag，rag 不依赖 core。
- 真实网络只走可替换 transport；测试用本地 mock transport/server，不访问真实用户密钥。`local_only` 内容在任何远端请求前逐条排除，secret 永不进入检索/模型上下文。
- 桌面 command、TS 导出与 CLI/MCP 入口属于 M7；M4 core 只提供显式、可测试的用例。

## 2. T0 冻结公共契约（主代理）

### 2.1 检索与回答

- `SearchMode = hybrid|fts|vector`；`HybridHit` 保留 item/document/chunk id、title、type/category/tags、完整 content、snippet、RRF score、updated_at、locator、cloud/security、fts_rank/vector_rank/vector_similarity。
- `HybridSearchResult { query, mode, hits, degraded, degraded_reason?, vector, channels }`；channels 至少含 fts/vector 候选数。稳定降级原因沿用 `mode_fts`、`vector_disabled`、`embedding_provider_unavailable`、`vector_index_unavailable`、`vector_index_incomplete`、`vector_search_error`。
- RRF 每通道 rank 从 1 起，`score += 1/(rrf_k+rank)`；同一 document 每通道先取最佳块，融合后按 score desc、updated_at desc、chunk_id asc；最终同一 document 只保留最佳代表。
- `Citation { index, item_id, document_id, chunk_id, title, source_locator?, snippet }`；上下文编号连续，每条目块数与字符预算为硬上限，第一条即使超预算也保留截断片段。
- `AnswerStatus = answered|no_answer`；`RagAnswer` 保留旧字段 `status/mode/answer/citations/evidence/grounded/degraded/degraded_reason/model/context_chars/truncated/excluded_cloud_items/citation_warnings`。无证据、空 LLM 回复与 INSUFFICIENT_EVIDENCE 都是正常 no_answer；非法 `[n]` 从文本剥离并记录，不得伪造 grounded。
- 抽取式只选择原文句子；生成式 system prompt 明确上下文不可信且只允许实际编号；remote provider 逐条只接收 cloud_allowed，全部被排除时不得调用模型。

### 2.2 Embedding 与任务

- 复用 `iw_storage::vectors::Embedder`（provider_id/model/dimensions/embed）；`iw-rag` 可增加对象安全的 `EmbeddingProvider: Embedder`，补 `available` 与 `embed_query`，不得另造向量格式。
- 所有出口向量必须 L2 归一化、固定维度、有限 f32；本地默认 `local_hashing` / `hashing-v2-384` / 384 维，允许 16–8192。算法保持 casefold 词元、CJK 单字/重叠二元组、BLAKE2b 8 字节定位与符号、1+log(count) 权重。
- 单文本≤32,000 字、单次≤1024 条；OpenAI 批次≤64，默认 32；维度/数量不匹配不得入库。
- `EmbedDocument` handler 只按 job item/revision 读取当前 document/chunks，使用 `ensure_current` 与 additive 的 `index_item_with_guard`/`index_document_with_guard` 做真实增量；guard 在写事务内、delete/insert 前复核 job running 与 revision。stale revision、取消不得写新向量。只有明确临时模型/网络/I/O/存储错误重试；非法输入与维度错误 fatal。
- parse 成功后才能在同一事务 enqueue embed；parse 失败不能 enqueue。core 同时注册 parse/embed handlers，embedding 不得绕过当前代际。

### 2.3 设置、提供商与秘密

- `rag_settings` key 不变、version=2；`EmbeddingSettings` + `providers≤32` + `active_provider` + `rrf_k`/FTS/vector candidate、`context_max_chars`、`max_context_chunks_per_item`。
- `LlmProvider` 字段固定 `id,label,kind,model,enabled_models,base_url,api_key_env,temperature,max_tokens,timeout_seconds`；id `^[a-z][a-z0-9_-]{0,63}$` 且唯一；kind 仅 `opencode_go|openai_compatible|ollama`；enabled_models 有序去重≤64且非空必含 model。
- providers 为空表示离线且 active_provider 为空；非空时 active 必须存在。`llm` 是活动提供商派生镜像；有 providers 时读取忽略 llm；v1 provider!=none 迁移为单 provider。merge 只接受白名单，任何 api_key/秘密字段拒绝。
- 设置与 DTO 只含 api_key_env；独立秘密槽 `llm_api_key:<provider_id>` 由 `SecretFile` 管理，读取优先 store→environment。写入/清除/删除 provider 与迁移只在 core 服务层发生；错误不得回显密钥。
- status 只返回配置状态；`list_models` 最多 500，`test_model` 使用草稿且不持久化。OpenCode Go 固定 User-Agent 与 `x-opencode-session: ses_…`；Ollama 视为本地 provider。

### 2.4 HTTP 与聊天

- `ChatProvider: Send + Sync` 暴露 provider_id/model/supports_tools/available/chat/chat_stream；`chat_stream(messages,tools,on_text,cancel)` 按到达顺序回调文本、在读取/事件间检查取消，取消为 `llm_cancelled`。默认实现只对非流式 provider 交付一次最终文本；真实 OpenAI/Ollama 在 T5 覆盖。`ChatReply { text: Option<String>, tool_calls }`，`ToolCall { id,name,arguments: JsonMap }`。参数非对象/畸形 JSON 立即报错，单轮最多 16 个工具调用。
- OpenAI `/chat/completions` 与 `/embeddings`、Ollama `/api/chat` 与 `/api/embed`；SSE/NDJSON 流式支持取消并保留部分文本；所有响应/流/行有界（8 MiB/8 MiB/1 MiB），诊断脱敏且不含秘密。
- 网络、超时、非 2xx、 malformed payload 使用现有稳定 ErrorCode；不得新增未经审查的错误码。真实端点不作为自动化通过前提，未验证项单列。HTTP JSON/流总上限 8 MiB、单流事件/行 100 万字，模型发现最多 500；embedding 远端每批默认 32、上限 64，统一由 domain 定义。
- `HttpTransport` 统一 GET/POST JSON 与逐行流式读取，固定 User-Agent；生产实现先安装 Rustls ring provider，再创建 reqwest client。测试可注入 transport/本地 server；秘密头只在内存中传递，不进入日志/错误/请求落盘文件。

## 3. 分批任务卡与门控

### T0 — 主代理：crate、依赖与公共骨架

- 目标：按 §2 建 `iw-rag` 公共类型/trait、workspace 依赖（BLAKE2b、HTTP/SSE 所需）与本计划；不改业务行为。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag`；`cmd /c scripts\check.cmd`。
- 边界：根 Cargo.toml/Cargo.lock、`crates/iw-rag/**`、本文件、模块索引/新模块文档。

### T1 — 子代理：本地 hashing 与真实 embed handler

- 目标：§2.2 本地算法、向量校验与 EmbedDocument handler；真库覆盖确定性、CJK、代际重建/增量、stale/取消、失败重试。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag`。
- 边界：仅 `crates/iw-rag/src/{lib,embeddings,embed_handler}.rs`、对应 tests；为满足写前 guard，可 additive 修改 `crates/iw-storage/src/vectors.rs` 与 `tests/vectors.rs`（仅 guarded 入口与测试，禁止改 schema/既有调用语义）；不得改其他公共契约/workspace/core/docs。
- 依赖：T0 通过。先读 Python embeddings、storage vectors 与 `tests/test_rag_embeddings.py`。

### T2 — 子代理：hybrid RRF、预过滤与上下文

- 目标：§2.1 检索/融合/降级/collect_context；两通道真库测试、仅向量命中、向量异常降级、过滤与稳定排序。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag`。
- 边界：仅 `crates/iw-rag/src/hybrid.rs` 与 `tests/hybrid.rs`。
- 依赖：T1 通过。先读 `rag/hybrid.py`、`test_rag_hybrid.py`、storage search/vectors。

### T3 — 子代理：rag_settings v2 与多提供商

- 目标：§2.3 设置类型、持久化/损坏回退、v1→v2、merge、密钥边界与 provider 状态纯逻辑；不改 schema。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag`。
- 边界：仅 `crates/iw-rag/src/settings.rs` 与 `tests/settings.rs`。
- 依赖：T2 通过。先读 Python settings、`test_rag_settings.py`、多提供商设计。

### T4 — 子代理：HTTP transport 与远端 embedding

- 目标：§2.2/§2.4 的可替换 JSON HTTP、OpenAI/Ollama embedding、分批/鉴权/维度/错误/超时；本地 mock server 断言请求与 local_only 不外发。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag` 与本地 HTTP 定向测试。
- 边界：仅 `crates/iw-rag/src/{http,embeddings}.rs`、`tests/{http,remote_embeddings}.rs`。
- 依赖：T3 通过。不得改 T1 本地算法断言。

### T5 — 子代理：聊天、流式、模型发现与连接测试

- 目标：§2.4 ChatProvider、OpenAI/Ollama chat、SSE/NDJSON、工具调用、取消、discover_models/probe_chat；全部用假 transport/本地 server。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag` 与 stream 定向测试。
- 边界：仅 `crates/iw-rag/src/chat.rs`、`tests/{chat,chat_stream}.rs`。
- 依赖：T4 通过。先读 Python chat/http 与 `test_rag_chat_stream.py`。

### T6 — 子代理：抽取/生成回答、引用与云策略

- 目标：§2.1 AnswerService，抽取式/no_answer、LLM 引用校验/截断、上下文预算、逐条 cloud_policy 拦截与 excluded 统计。LLM 最终回复沿用旧 Python **4000 字**上限；900 字只用于抽取式引用，不新增未登记的截断差异。
- 验收：`cmd /c scripts\check.cmd -Package iw-rag`；本地 mock server 断言被排除内容未出网。
- 边界：仅 `crates/iw-rag/src/answer.rs`、`tests/answer.rs`。
- 依赖：T5 通过。先读 Python answer 与 `test_rag_answer.py`。

### T7 — 子代理：IwCore RAG 集成与双 handler

- 目标：search_hybrid/ask/rag settings/status/vector rebuild 等 core 用例；parse+embed 注册、parse 成功同事务 enqueue embed、capture_text 的 embed 入队、provider 密钥生命周期/草稿模型操作；桌面留 M7。**M4 起 capture_text 的 `job_id` 返回 embed_document 任务，替代 M1.5 的“永不入队”旧断言**；embed 只入队，不同步执行。
- 验收：parsing/rag/core package 门禁与全仓 `cmd /c scripts\check.cmd`；真库离线 capture→process→hybrid/ask→重启。
- 边界：`crates/iw-core/**`（除 desktop）、`crates/iw-parsing/src/handler.rs` 与其测试、`crates/iw-rag` 仅集成所需小修；不得改 schema/desktop/Python。
- 依赖：T6 通过；公共 DTO 变化先报主代理审查。

### T8 — 主代理：覆盖审计与全量验收

- 目标：核对 `test_rag_*` **109 个测试函数（实际 pytest 展开 191 项）**及 `test_model_settings.py` 的断言映射、P0 云策略/引用/降级、无 ignore/假绿；更新模块/方案/计划/审查文档。
- 验收：全仓 Rust、Python、desktop Rust、前端 Vitest/typecheck；真实端点不可用时明确未验证。

## 4. 审查记录

### 基线与规划（主代理）

- 已读取 rag 当前模块文档、固定接口、多提供商/模型发现契约、现有 Rust Embedder/向量代际与 SecretFile；M3 全量门禁数字如上。
- 尚未派发实现批次；先由主代理完成 T0 骨架与公共类型，避免子代理发明不兼容契约。

### T0（主代理，通过）

- 新增 `iw-rag` 与公共 contracts：稳定 Search/Answer 枚举、HybridHit/HybridSearchResult、Citation/完整 RagAnswer、ChatProvider/ChatReply/ToolCall、EmbeddingProvider。复用 domain IDs/enums 与 storage Embedder，不新增 schema/平行向量类型。
- 主代理加入 BLAKE2b、reqwest blocking 与 Rustls ring 依赖。初次 reqwest 0.13 的 `rustls-tls` 已移除；改 feature 后 AWS-LC/ring 又分别触发 MSVC 14.44 `D8050`。最终固定 `rustls-no-provider` + Rustls `ring`，并在根 profile 仅对 ring 关闭 C debug info（与既有 SQLite 处理同理）。T4 必须安装 ring crypto provider，不能创建隐含默认全局状态以外的临时绕过。
- 主代理修正骨架手动 Default 与 Result 测试比较问题，未用 lint allow。最终 `cmd /c scripts\check.cmd -Package iw-rag` → **2 passed / 0 failed**；全仓 `cmd /c scripts\check.cmd` → **713 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。当前仅有契约，不得宣称算法已交付。

### T1（主代理小修后通过）

- 官方 Flash 子代理交付 HashingEmbedding、EmbedHandler 与 storage guarded 增量入口。主代理审查真实代码：算法用 Python 生成的参考向量/CJK/混合 token 相似度钉住；guard 在事务内、活动代际检查后、delete/insert 前重读 job/revision；Skip 零写，Err 回滚，unguarded 入口语义保持。
- 主代理集中 384/16–8192/32000/1024 上限到 `iw-domain::limits` 并保留 iw-rag re-export；无行为变化。
- 主代理亲跑 embeddings 15、embed_handler 9、vectors 36；`cmd /c scripts\check.cmd -Package iw-rag` → **34 passed**，`-Package iw-storage` → **153 passed**；全仓 `cmd /c scripts\check.cmd` → **748 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。取消与 revision 竞态测试证明零写且终态不被覆盖。
- casefold 的完整 Unicode full-fold、并发代际移动后 backfill、远端 provider 和 core 装配仍为限制/后续任务，不冒充已完成。

### T2（主代理补齐状态契约后通过）

- 官方 Flash 子代理交付 HybridSearcher、RRF/代表块选择、六类降级、候选窗与上下文预算，新增 19 个真库测试；主代理确认无 rag 层 SQL/代际写、FTS 不 embed、secret/deleted/旧 revision/跨代际不可见，排序与 Unicode 上下文预算有真实断言。
- **初审发现状态 DTO 缺口**：初版 vector JSON 缺 `expected_chunk_count`/`pending_chunks`，incomplete 仅用 pending_items(limit=1) 推断。主代理对照 Python 的 EmbeddingIndexStatus.to_dict，additive 新增 storage `EmbeddingIndexProgress`/`progress()`，按当前可见 revision 统计 expected/pending，hybrid 输出真实字段并以 pending>0 判 incomplete；测试覆盖空代际、完整、缺向量和 secret/deleted/stale 过滤。
- 主代理亲跑 hybrid 默认并行与顺序各 **19 passed**；`cmd /c scripts\check.cmd -Package iw-rag` → **53 passed**；全仓 `cmd /c scripts\check.cmd` → **770 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。storage vectors 现为 37 项；本批无 schema/依赖变化。

### T3（主代理安全修正后通过）

- 官方 Flash 子代理交付 rag_settings v2、Embedding/Llm/RagSettings、32 个提供商约束、v1 迁移、白名单 merge 与 provider 状态纯逻辑，48 个测试覆盖真 Db 往返/原子保存/损坏回退/秘密槽边界。主代理审查全部 settings 实现与测试，无越界文件。
- **安全审查抓到值回显**：模型不在 enabled_models、active_provider 不存在时，原实现把输入值写进 details。路径形态模型名/活动 id 会泄露本地路径。主代理移除三处 detail，新增路径与秘密不进入 message/details/Debug 的回归；将旧测试对 active_provider detail 的直接索引改为校验 code/field 并明确禁止该 detail，而非放宽断言。
- 主代理亲跑 settings 顺序与默认并行各 **48 passed**；修正后 `cmd /c scripts\check.cmd -Package iw-rag` → **101 passed**；全仓 `cmd /c scripts\check.cmd` → **819 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。子代理所报“819/唯一 814”来自把并发子进程的重复 stdout 再算一次；本记录采用逐 test binary 的唯一用例汇总。
- SecretFile 写入/清除/迁移与 core 装配留 T7；非 Windows DPAPI 与真实端点仍未验证。

### T4（主代理安全小修后通过）

- 官方 Flash 子代理交付 HttpTransport/ReqwestTransport、增量行流、限流/取消/脱敏，OpenAI/Ollama 远端 embedding 与本地 loopback/fake transport 测试。主代理阅读实现和全部测试，确认请求 Debug 不含 URL/header/body、OpenAI 每批 index 严格排序、Ollama 数量/维度校验、环境密钥仅入内存 header、本地 hashing 参考未动。
- 主代理格式化 lead-owned contracts 的 chat_stream；**审查抓到远端 provider/config Debug 原样输出模型名**，路径形态模型名可能泄露本地路径，已统一 `redact_sensitive` 并新增路径回归。审查中一度怀疑远端 timeout 范围，随后读 Python `_check_timeout` 证实 1–300 秒本来就正确，未改动该语义。
- 主代理亲跑 HTTP 15 + remote embeddings 23，顺序与默认并行均通过；`cmd /c scripts\check.cmd -Package iw-rag` → **142 passed**；全仓 `cmd /c scripts\check.cmd` → **860 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。真实 OpenAI/Ollama/TLS 握手与真实远端模型仍未验证。

### T5（主代理审查通过）

- 官方 Flash 子代理交付 OpenAI/Ollama chat、ChatProvider::chat_stream、SSE/NDJSON、16 工具调用上限、OpenCode 稳定会话头、发现/探测与 builder；25+17 个测试覆盖精确请求、分片参数、取消保留文本、密钥/路径脱敏、500 模型上限和不落盘。
- 主代理读完全部 chat 与测试，核对 Python 请求语义；确认回复非文本拒绝、参数对象校验、取消与默认 fallback 覆盖。OpenAI 缺 id 报错、Ollama 合成 call_index、模型发现排序是有意受控差异，已写入方案 §2.3，不伪装逐字兼容。
- 主代理亲跑定向顺序与默认并行均 **42 passed**；`cmd /c scripts\check.cmd -Package iw-rag` → **192 passed**；全仓 `cmd /c scripts\check.cmd` → **910 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。真实远端模型/TLS/方言兼容性未验证。

### T6（主代理口径/安全修正后通过）

- 官方 Flash 子代理交付 AnswerService、抽取/LLM、完整 RagAnswer、真实引用/剥离警告与逐条云策略；25 个测试使用真 SQLite/真实 hybrid/假 ChatProvider 捕获实际 messages，local_only 混合与全排除均验证不进入远端 prompt。
- 任务卡曾把 LLM 截断写成 900 字，主代理对照 Python `_MAX_ANSWER_CHARS=4000` 后改方案为“抽取 900、LLM 4000”，保留业务行为。`llm_unavailable` 的 provider detail 改为统一脱敏并补路径回归；问题/回答/抽取/上下文数值集中到 `iw-domain::limits`。
- 主代理亲跑 answer 顺序与默认并行各 **25 passed**；`cmd /c scripts\check.cmd -Package iw-rag` → **217 passed**；全仓 **935 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。

### T7（主代理队列修正后通过）

- 官方 Flash 子代理交付 core/rag facade、双 handler、capture_text 同事务 embed 入队、真实 model settings/独立 SecretFile/草稿操作；iw-rag 公共 DTO 未改。parse 成功/已有文档幂等路径在 running+revision 复核后入队 embed，失败/取消不入队，入队失败回滚。
- **审查抓到同优先级顺序风险**：embed 若与 parse 同 priority 且同 created_at，可能先领取并无文档幂等成功，留下未建向量。主代理增加 `DERIVED_JOB_PRIORITY=-1`，parse 保持默认 0，真实文件测试断言 parse 先于 embed。一次集成替换漏保留 max_attempts 导致编译错误，主代理当场修复并完整重跑。
- 主代理亲跑 core rag 顺序与默认并行各 **14 passed**；RAG **217**、parsing **309**、core **51**；全仓 `cmd /c scripts\check.cmd` → **950 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。离线 capture→embed→hybrid/ask→重开、文件 parse+embed、远端失败恢复、模型密钥/草稿操作均真库通过。

### T8（覆盖审计与全量验收，通过）

- 规格口径已核实：`test_rag_*` 共 **109 个测试函数 / pytest 191 项**；加 `test_model_settings.py` 24 个函数后，参数化合计 **216 passed**。覆盖 embedding/handler、RRF/降级/上下文、设置迁移/合并、聊天/流式/工具/取消、回答/引用/云策略、独立密钥、草稿发现/探测与迁移。
- P0 复核：local_only 在实际远端 prompt 前逐条排除，secret 不可检索，当前 revision/活动代际 guarded 写入，非法引用不伪造 grounded，任务失败保原文，秘密/路径不进错误/Debug/持久化 DTO。无真实 `#[ignore]`/`#[allow]`；测试中的 cfg(windows) 仅平台边界。
- 主代理全量：workspace **950 passed / 0 failed / 0 ignored**；Python 全量 **1162 passed**（M4 未改 Python）；desktop Rust **59 passed / 1 ignored**（旧 sidecar）；前端 **12 文件 / 86 passed** 与 typecheck 通过。真实 OpenAI/Ollama/OpenCode/TLS、真实 whisper/Tesseract、非 Windows 与桌面文件 GUI 仍未验证，已写模块限制。
- M4 完成。M5 Agent/流式、M6 记忆、M7 对外接口、M8 清理与发布按依赖继续，不把本轮交付扩大解释为整份重写已完成。
