# Rust RAG 与模型接入（M4 `iw-rag`）

> 对应方案：[`../rust-core-rewrite-plan.md`](../rust-core-rewrite-plan.md) §8 M4、§9、§10；任务卡与审查见 [`../implementation-review-round13.md`](../implementation-review-round13.md)
> 覆盖代码：`crates/iw-rag/`
> 状态：**已交付（2026-11-29，M4 T0–T8 全部通过）**

## 职责与边界

`iw-rag` 负责本地哈希/远端 embedding、FTS+向量混合召回、抽取式/生成式回答、引用与云策略、聊天/模型 HTTP 和 `rag_settings` v2。复用 `iw-domain`、`iw-storage` 的代际/向量与 `iw-jobs` 的 handler；持久化业务编排由 `iw-core` 完成。

## 关键文件

| 路径 | 当前作用 |
| --- | --- |
| `src/contracts.rs` | M4 公共检索、回答、ChatProvider 与 EmbeddingProvider 契约 |
| `src/lib.rs` | crate 公开出口 |
| `src/embeddings.rs` | 本地 hashing 向量、Python 参考兼容、向量/文本/批量校验 |
| `src/builtin/**` | 内置 ONNX 模型目录（3 个）、pin 的文件/SHA256/许可、fastembed 本地推理 provider 与进程内缓存 |
| `src/embed_handler.rs` | 真实 EmbedDocument handler 与 guarded 增量向量写入 |
| `src/hybrid.rs` | FTS/向量 RRF、降级、状态进度与上下文预算 |
| `src/settings/**` | rag_settings v2、迁移/合并与提供商状态纯逻辑：`types`/`validation`/`store`/`catalog`/`secrets` |
| `src/http.rs` | 可替换 HTTP、Rustls ring、流式限流/取消与脱敏 |
| `src/chat/**` | OpenAI/Ollama chat、工具调用、模型发现与连接探测：`openai`/`ollama`/`stream`/`discover` |
| `src/answer.rs` | 抽取/LLM 回答、引用校验与逐条云策略 |

## 当前实现

T0 冻结公共类型：SearchMode/AnswerMode/AnswerStatus、HybridHit/HybridSearchResult、Citation/完整 RagAnswer、ChatProvider/ChatReply/ToolCall 与 EmbeddingProvider。`RagAnswer` 保留旧服务的完整字段；向量复用 `iw_storage::vectors::Embedder`，不另造存储格式。

### 本地向量与 handler

- `HashingEmbedding` 默认 `local_hashing/hashing-v2-384`，16–8192 维；词元 casefold、CJK 单字 0.5/重叠二元 1.0、BLAKE2b-64 定位/符号与 1+ln(count) 权重，f64 L2 归一后 f32 输出。固定维度/有限值，单文本 32000 字、单次 1024 条；零特征输出零向量。与 Python 参考向量和 CJK/混合 token 相似度在 1e-6 内一致。
- `EmbedHandler` 只按 job item/revision 处理当前 document/chunks。`ensure_current` 后用 `index_item_with_guard` 增量写入，guard 在活动代际复核后、delete/insert 前同事务重读 job running 与 item revision；取消 Skip 零写，stale revision 回滚并 fatal，Worker 不覆盖取消。
- 删除/secret/无当前文档或 chunks 为幂等成功；provider 不可用/临时模型网络/I/O/存储/internal 与代际竞争可重试，非法输入、revision/维度/永久索引错误 fatal。core 已同时注册 parse/embed；首次 ensure 可能同步重建。

### 内置 ONNX 向量模型（应用内推理）

- `builtin_onnx` 是第四个 embedding provider（wire 名 `builtin_onnx`），与 `local_hashing`/`openai_compatible`/`ollama` 并列。设置里的 `model` 是冻结目录 id：`bge-small-zh-v1.5`（512 维，默认）、`bge-m3`（1024 维，8192 上下文）、`all-MiniLM-L6-v2`（384 维，英文）。
- `builtin::catalog` 编译进每个模型的维度、上下文、pooling（BGE 用 CLS，MiniLM 用 mean）、query/document 前缀、许可、5 个文件的精确字节数与 SHA-256，以及 ModelScope → hf-mirror → Hugging Face 三个固定下载源；调用方只能传目录 id，不能传 URL 或路径。
- `builtin::provider::BuiltinOnnxEmbedding` 用 `fastembed`（ONNX Runtime + tokenizers）加载用户目录里的 `model_int8.onnx` + tokenizer 四件套；**构造不读文件**，首个 `embed` 才加载会话并缓存在 provider 内。`available()` 只做文件存在/长度检查，不探测网络、不加载模型。批量 32，线程数取 `available_parallelism` 上限 4，输出再次校验维度/有限值（fastembed 已做 L2 归一）。检索路径调用 storage `Embedder::embed_query`，内置 provider 用 `query_prefix`，批量文档用 `document_prefix`，两条前缀不会混用。
- 进程级 provider 缓存以 `(目录, 模型 id, 维度)` 为键，检索、worker、状态读取复用同一个 ONNX 会话；下载/删除/切换（含通用 `update_rag_settings`）后由 core 调 `clear_model_cache()`。
- `EmbeddingSettings::normalize` 对 `builtin_onnx` 强制目录 id 与目录维度，拒绝 `base_url`/`api_key_env`；`merge` 从远端切到内置时清空这两个字段并填默认模型/维度。
- `build_embedding_provider_with_models(settings, models_root)` 是带模型目录的构造入口；旧的 `build_embedding_provider` 对 `builtin_onnx` 返回 `embedding_unavailable`（测试/非 core 调用不会猜目录）。
- 远端 provider 的 `Embedder::is_remote()` 按端点判定：loopback（`localhost`/`127.0.0.0/8`/`::1`，例如默认 Ollama、LM Studio）视为本地，仍索引 `local_only`；其他地址（含私网）视为远端，storage 的重建、索引、覆盖计数与 pending 回填只选 `cloud_allowed`。查询向量本身仍会发给远端/本地服务。

### hybrid RRF 与上下文

- `HybridSearcher` 复用 storage 的 `search_chunks`/`search_text` 与活动代际，不手写 SQL或代际写。FTS/向量候选默认各 60，RRF k=60；每 document 每通道取最佳块，rank 从 1，融合按 score desc、updated_at desc、chunk_id asc，最终每 document 只留一个代表。
- `fts` 模式不调用 embedder并标 `mode_fts`；无 provider/代际不匹配/provider 不可用/不完整/存储查询错误分别报告 `vector_disabled`/`vector_index_unavailable`/`embedding_provider_unavailable`/`vector_index_incomplete`/`vector_search_error`。向量失败不抹掉 FTS 结果，vector-only 不可用时不伪造命中。
- vector 状态 JSON 包含 generation/index_generation/provider/model/dimensions/status/chunk_count、真实 `expected_chunk_count`/`pending_chunks`、usable/provider_available/last_error；secret/deleted/旧 revision 不进入计数。incomplete 直接用 pending>0 判断。
- `collect_context` 按名次、每条目块数与 Unicode 字符合计预算生成连续编号 Citation；第一条超预算时保留标题并截断片段，不把多字节字符切碎。

### rag_settings v2 与提供商

- `EmbeddingSettings`/`LlmProvider`/`LlmSettings`/`RagSettings` 实现严格校验、normalize、JSON 字典与 `app_metadata.rag_settings` v2 读写；缺失/损坏/不支持版本/非法字段回退离线默认，真实 DB 错误以 storage_error 返回，非法保存不覆盖旧值。
- 提供商最多 32、enabled_models 最多 64，id 与 `provider_secret_name` 规则一致且唯一，活动 id 必须存在；OpenCode Go/OpenAI 兼容/Ollama 预设、模型与 URL/env/采样/超时预算均按旧语义。`llm` 是活动 provider 的派生镜像；providers 存在时忽略输入镜像，v1 非 none 迁移为单活动 provider。
- merge 只接受 embedding、llm 与 5 个检索预算键，llm 补丁改活动 provider；none 只移除活动并让剩余首项接管，未知/api_key/providers/active_provider 补丁拒绝。状态纯函数接收 stored-key 布尔与环境谓词，不读秘密、不联网。
- 设置与错误不含真实密钥、模型路径或 active id 回显；主代理移除了模型不在启用列表和 active_provider 不存在时的值 details，并新增路径形态输入的回归。真实 SecretFile 独立槽与 core 密钥生命周期已在 T7 验收。

### HTTP 与远端 embedding

- `HttpTransport` 统一 GET/POST JSON 与逐行流式 POST，生产 `ReqwestTransport` 在创建 client 前安装 Rustls ring provider（重复/并发安全），固定 User-Agent、显式 timeout；JSON/流各 8 MiB、单流行 100 万字，增量读取并检查取消，取消为 `llm_cancelled`。请求 Debug 不含 URL/headers/body；HTTP 错误只保留安全 status 和经 domain 脱敏的短原因。
- OpenAI 兼容 `POST {base}/embeddings`，每批默认 32/上限 64，返回 index 必须恰为每批 0..n-1，按 index 还原输入顺序；Ollama `POST {base}/api/embed`，默认本地端点/bge-m3/1024。两者校验数量/维度/有限值并 L2 归一化；key 仅从环境变量进入内存 Authorization，缺失时 OpenAI 不可用、Ollama 可匿名，错误/Debug 不回显。
- `build_embedding_provider` 默认离线 hashing，只有远端配置被显式构造才建 HTTP transport；支持测试 transport 注入。T6 再执行回答的逐条云策略，不把所有内容默认外发。

### 聊天与模型操作

- OpenAI 兼容 `/chat/completions` 与 Ollama `/api/chat` 实现 ChatProvider/chat/chat_stream；SSE data/[DONE] 与 NDJSON/done 支持文本增量、工具调用按 index 累积、参数对象/坏 JSON 拒绝，单轮≤16。回复区分 null/空串，流式取消为 llm_cancelled且已回调文本保留；非流式 trait fallback 也检查取消。
- OpenCode Go/opencode.ai 及子域使用每 provider 实例稳定的 `x-opencode-session: ses_<32hex>`；UA 由 transport 固定。运行时 key 优先于环境变量，仅入内存 Authorization；provider/config Debug 与错误不回显密钥/绝对路径。
- `discover_models` 支持 `/models` 与 `/api/tags`，trim/排序/去重/最多500，空列表合法，默认 20 秒；`probe_chat` 用最小 ping/max_tokens=16、回复≤200、默认45秒且不持久化。`build_chat_provider` 按 LlmSettings 构造，离线不建 HTTP client。
- 受控偏差：模型发现按排序输出而非保留服务端顺序；OpenAI 缺工具调用 id 明确报错，Ollama 无 id 合成 `call_<index>`。真实端点未验证。

### 回答与 core 集成

- `AnswerService` 保留完整 RagAnswer 字段：auto/extractive/llm、检索 degraded、无证据/空回复/INSUFFICIENT_EVIDENCE 的 no_answer、真实引用与非法引用剥离/警告；抽取每块 2 句/总共 5 句/900 字，LLM 回复 4000 字并标记 truncated，弱向量不冒充证据。
- 远端 openai_compatible/opencode_go 在组装 prompt 前逐条排除非 cloud_allowed；全排除不调用模型并报告 `cloud_policy_excluded`。Ollama 本地内容不按远端过滤，secret 由检索层不可见。实际捕获 messages 的测试覆盖这些边界。
- IwCore 每次 worker pass 同时注册 ParseHandler/EmbedHandler，parse 成功/已有文档幂等路径同事务确保 embed 任务；capture_text 的 item/source/document/revision/chunks 与 embed 入队同事务，返回 job id。embed 用 `DERIVED_JOB_PRIORITY=-1`，低于 source parse 的 0，避免同时间戳顺序倒置。
- core 提供 hybrid/ask/rag settings/status/vector rebuild/model settings/独立密钥/草稿发现与探测；模型状态只有 `api_key_configured/source` 等配置状态，真实 key 只在 SecretFile→ChatProvider 内存在。完整用例与真库闭环在 `iw-core/tests/rag.rs`。

## 不变量与安全约束

1. 检索只读活动代际，secret 不可见；向量异常必须显式 degraded。
2. 引用只能指向实际上下文；无证据返回 no_answer，不编造。
3. `local_only` 内容不得进入远端请求，秘密只写不读，错误不得回显凭据/绝对路径。
4. handler 由 core 装配，jobs 不反依赖 rag；不得绕过当前 revision/代际写向量。

## 已知限制

本地/远端向量、EmbedHandler、hybrid RRF、rag_settings v2、HTTP、聊天/流式、模型操作、回答与 core 集成均已验收。内置 ONNX 推理把 `fastembed`（ONNX Runtime + tokenizers）引入 `iw-rag`：Windows 静态链接 ONNX Runtime，二进制明显变大；`bge-m3` 加载需数百 MB 内存，暂只支持 CPU、批量 32、无 GPU/DirectML 选择；目录只有 3 个模型，导入自定义 ONNX 未提供。casefold 的完整 Unicode full-fold 仍有边界；并发代际移动沿用 storage 返回 0 的语义。真实远端 provider/TLS/工具方言、非 Windows 秘密分支与真实 I/O 故障注入未验证；桌面模型设置/whisper 模型 command 已在 M7 交付。内置 bge-small 的 ONNX 加载与 512 维嵌入已用真实下载文件实测（约 0.15 s），但应用内下载/取消/续传与桌面界面尚未实机验收。

## 测试

- 内联 **28**；embeddings 15、embed_handler 9、hybrid 19、settings 48、HTTP 15、remote_embeddings 23、chat 25、chat_stream 17、answer 25。`iw-rag` 合计 **218 passed / 0 failed / 0 ignored**；回答顺序/并行各 **25 passed**。
- 本轮新增：`builtin::catalog` 4 项（id 唯一/文件齐全/三源 URL/维度）、`builtin::provider` 2 项（缺文件不可用、身份稳定）、`embeddings::tests::loopback_embedding_endpoints_are_not_remote`；`tests/settings.rs` 新增 `builtin_embedding_settings_are_pinned_to_the_catalog`（unknown model、维度不符、merge 清空远端字段）。`cargo test -p iw-rag --lib` **28 passed**；`--test settings` **49 passed**；ONNX 真实加载用临时 spike 实测（bge-small int8、512 维、0.15 s，验证后移除测试文件）；真实 bge-small 下载 + 本地推理另已端到端通过。
- 全仓 **950 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过；桌面 Rust **59 passed / 1 ignored**，前端 **86 passed** 与 typecheck 通过；旧 RAG+模型设置规格 **216 passed**，真实端点未验证。

## 变更记录

- 2026-12-02：新增 `builtin_onnx` 内置 ONNX 向量模型（bge-small-zh-v1.5 / bge-m3 / all-MiniLM-L6-v2）：冻结目录（维度、pooling、前缀、许可、5 文件 SHA-256、三源 URL）、fastembed 用户自定义模型加载、进程级会话缓存、`build_embedding_provider_with_models`、设置强制目录维度/清空远端字段、远端 `Embedder::is_remote`。涉及 `crates/iw-rag/src/{builtin/**,settings/{types,catalog,validation}.rs,embeddings.rs,lib.rs,hybrid.rs}`、`tests/{settings.rs,builtin_spike.rs}`；验证：`cargo test -p iw-rag --lib` **27 passed**、`--test settings` **49 passed**、真实 bge-small int8 加载/嵌入 0.15 s。
- 2026-12-02：架构优化 Phase 2：`settings/store.rs` 的私有 `read_metadata` 与保存 SQL 收敛到 `iw_storage::db::{read_metadata,write_metadata,storage_error}`；v1→v2 迁移、decode 与 validation 语义不变。涉及 `crates/iw-rag/src/settings/store.rs`；验证：`cargo test -p iw-rag` **217 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-12-01：架构优化 Phase 1：`settings.rs` 2374 行拆为 `settings/**`（types/validation/store/catalog/secrets），`chat.rs` 1933 行拆为 `chat/**`（openai/ollama/stream/discover）；`lib.rs` 与公开签名不变，v1→v2 迁移与密钥来源判定未改。涉及 `crates/iw-rag/src/{settings,chat}`；验证：`cargo test -p iw-rag` **217 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）。
- 2026-11-29：M8 T1 更新桌面接入状态（M7 已交付模型设置/whisper 模型 command；真实远端模型与 GUI 大模型下载仍未验证）；涉及 `docs/modules/rust-rag.md`；验证：全仓门禁见 round17。

- 2026-11-29：M4 T6–T8 交付回答/引用/云策略、core 双 handler 与模型密钥生命周期；主代理修复 provider detail 路径回显、回答上限集中化与派生 embed 优先级。验证：answer **25 passed**、iw-rag **217 passed**、全仓 **950 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**、旧 RAG+模型规格 **216 passed**；真实端点与桌面 GUI 未验证。
- 2026-11-29：M4 T5 交付 OpenAI/Ollama chat、SSE/NDJSON、工具调用/取消、稳定会话头、模型发现/连接测试；验证：定向 **42 passed**、iw-rag **192 passed**、全仓 **910 passed**；真实端点未验证。
- 2026-11-29：M4 T4 交付可替换 HTTP、Rustls ring、流式行读取/取消/限流/脱敏及 OpenAI/Ollama embedding；主代理修复 Debug 模型路径泄露并核对旧 timeout 语义。验证：定向 **38 passed**、iw-rag **142 passed**、全仓 **860 passed**；真实端点未验证。
- 2026-11-29：M4 T3 交付 rag_settings v2、多提供商、迁移/合并与秘密状态边界；主代理修复模型名/active_provider 的路径回显并补回归。验证：settings 顺序/并行各 **48 passed**、iw-rag **101 passed**、全仓 **819 passed**，rustfmt/clippy 通过；HTTP/core/真实端点未验证。
- 2026-11-29：M4 T2 交付 HybridSearcher、RRF/降级与上下文；主代理审查并补齐 expected/pending 状态契约及 storage 只读进度。验证：hybrid 并行/顺序各 **19 passed**、iw-rag **53 passed**、全仓 **770 passed**，rustfmt/clippy 通过。
- 2026-11-29：M4 T1 交付本地 hashing、真实 EmbedHandler 与 guarded storage 增量写入；主代理集中 embedding 数值上限并审查取消/revision/代际安全。验证：iw-rag **34 passed**、iw-storage **153 passed**、全仓 **748 passed**，rustfmt/clippy 通过；远端与 core 集成未验证。
- 2026-11-29：M4 T0 建立 crate 与公共契约骨架，验证：`scripts\check.cmd -Package iw-rag` → **2 passed**，全仓 `scripts\check.cmd` → **713 passed**；仅契约交付，算法未开始。
