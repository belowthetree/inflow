# 模块：RAG 与模型接入（rag）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-rag.md`](rust-rag.md)。**

> 代码位置：`src/infoworld/rag/`
> 相关设计：[总体设计](../information-butler-design.md) §8.2 分块与索引、§8.3 混合检索与回答；[RAG/Agent/MCP 设计](../rag-agent-mcp-design.md) §2 数据模型、§3 模块边界、§4.1 检索值对象、§4.3 `rag/hybrid.py`、§4.4 `rag/chat.py`；[多提供商设计](../ui-multi-provider-design.md) §2 设置数据模型、§3 密钥存储；[模型发现](../ui-model-discovery.md) §2 端点与 HTTP 传输；审查记录：[round6](../implementation-review-round6.md)

## 职责与边界

- 提供离线优先的检索与问答：Embedding 提供方、FTS + 向量的 RRF 融合、抽取式 / LLM 回答、引用校验与上下文预算。
- 提供可替换的 HTTP 传输层与 OpenAI 兼容 / Ollama 聊天适配（含流式、模型发现、连接测试），使测试不打开套接字。
- 持久化 RAG 与模型设置（`rag_settings` v2，多提供商 + 活动提供商）与检索预算；密钥只保存环境变量名。
- 不负责：SQL 与 schema、FTS 索引与向量代际构建（`src/infoworld/storage/index.py`、`src/infoworld/storage/vectors.py`）、Agent 工具循环与审计（`src/infoworld/agent/`）、服务/API/IPC/CLI 入口、`secrets.json` 的写入与读取。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/rag/__init__.py` | 包标记：不导入任何符号（`__all__` 为空），存储对象由调用方注入 |
| `src/infoworld/rag/http.py` | 标准库 JSON/流式 HTTP 传输；`HttpTransportError`、`post_stream` 与取消、字节上限 |
| `src/infoworld/rag/embeddings.py` | `EmbeddingProvider` 协议、本地哈希、OpenAI 兼容、Ollama 适配与向量工具 |
| `src/infoworld/rag/hybrid.py` | `HybridSearcher` / `HybridHit` / `Citation`：双通道召回、RRF 融合、上下文预算 |
| `src/infoworld/rag/answer.py` | `AnswerService` / `RagAnswer`：抽取式与 LLM 回答、引用校验、云策略过滤 |
| `src/infoworld/rag/chat.py` | `ChatProvider` 协议、两个聊天适配（含流式）、`discover_models`、`probe_chat` |
| `src/infoworld/rag/settings.py` | `rag_settings` v2：`EmbeddingSettings` / `LlmProvider` / `RagSettings`、校验、迁移与合并 |

## 当前实现

### Embedding 提供方

- `EmbeddingProvider` 协议：`provider_id` / `model` / `dimensions`、`available()`（只报是否配置，不探测网络）、`embed_documents`、`embed_query`；向量出口一律 L2 归一化，比较即点积（余弦）。
- 默认 `HashingEmbedding`（`local_hashing`）：模型名 `hashing-v2-<dims>`，默认 384 维；特征为 `\w+` 词元（casefold）+ CJK 单字（权重 0.5）+ CJK 重叠二元组（权重 1.0），BLAKE2b 8 字节哈希定位维度并由最高位定符号，`1+log(count)` 次线性词频；`available()` 恒为 True。
- `OpenAICompatibleEmbedding`：`POST {base_url}/embeddings`，按 `batch_size`（≤64，默认 32，默认超时 30 s）分批，按返回 `index` 排序；`api_key_env` 非空但环境变量缺失时视为不可用；维度与配置不符报 `embedding_dimension_mismatch`。
- `OllamaEmbedding`：`POST {base_url}/api/embed`，默认 `http://127.0.0.1:11434` / `bge-m3` / 1024 维。
- 校验与工具：维度 16–8192、单条文本 ≤32,000 字符、单次 ≤1024 条；`normalize_vector` 拒绝非有限值，`cosine_similarity` 要求等长，`vector_to_blob` / `blob_to_vector` 为 float32 小端；`build_embedding_provider(settings)` 按 `provider` 构造，未知 provider 报 `invalid_rag_settings`。

### 混合召回与融合

- `HybridSearcher(database, *, embedder, vector_manager, rrf_k=60, fts_candidate_limit=60, vector_candidate_limit=60)` 不直接拼接 SQL：FTS 候选委托 `SearchRepository.search_chunks`（带活动分块代际与 `SearchFilters`），向量候选委托 `VectorIndexManager.search_text`。
- `search(query, *, limit=10, mode="hybrid", filters=None, candidate_limit=None)`：先 `tokenize_search_query`；mode 只接受 `hybrid` / `fts` / `vector`；`candidate_limit` 非空时同时覆盖两个通道的候选上限；向量通道异常不抛出，而是降级。
- 融合：同一 `document_id` 每通道只留最佳块，`score = Σ 1/(rrf_k + rank)`，排序 `-score, -updated_at, chunk_id`；代表块取排名更靠前的一侧，向量侧用 `make_snippet` 生成高亮片段；`HybridHit` 额外带 `content`（完整块文本）、`fts_rank` / `vector_rank` / `vector_similarity`。
- `HybridSearchResult` 携带 `degraded` / `degraded_reason` / `vector` / `channels`；稳定降级原因：`mode_fts`、`vector_disabled`、`embedding_provider_unavailable`、`vector_index_unavailable`、`vector_index_incomplete`、`vector_search_error`。
- `collect_context(hits, *, max_chars=6000, max_chunks_per_item=2)`：按名次取引用，每个 `item_id` 最多 N 块，预算含标题 + 片段；第一条引用即使超预算也保留（截断片段），编号从 1 连续。

### 回答与引用校验

- `AnswerService(searcher, *, chat_provider=None, settings=None, min_vector_evidence=0.30)`；`ask(question, *, limit=8, mode="auto", filters=None)`：问题 ≤2000 字符，`limit` 1–20，mode 为 `auto` / `extractive` / `llm`，`auto` 在聊天 provider 可用时走 LLM。
- 检索始终以 `mode="hybrid"` 执行；无命中直接 `status="no_answer"` 并返回 `NO_ANSWER_TEXT`。
- 抽取式：按中英文句末切句，用查询词与 CJK 单字/二元组打分；每块最多 2 句、整答最多 5 句、≤900 字符；已选满 2 句后同一 `item_id` 不再追加；没有可匹配句子时用片段兜底（要求词法命中或 `vector_similarity ≥ 0.30`，最多 3 条）；答案形如 `1. 原句 [1]`。
- LLM 式：上下文块头含标题、`item_id`、`chunk_id`、`locator`；总预算 `max(256, context_max_chars)`，每个 `item_id` 受 `max_context_chunks_per_item` 限制，剩余空间 ≤40 字符即停止，超出预算的正文截断并加省略号；system prompt 要求只依据编号上下文、用 `[n]` 引用、证据不足时只回 `INSUFFICIENT_EVIDENCE`，并声明上下文是不可信数据。
- 返回后校验：`[n]` 必须落在实际发送的块编号内，越界编号从回答中删除并记入 `citation_warnings`；回答 >4000 字符截断并置 `truncated`；LLM 路径的 `grounded` 取决于是否存在有效引用。
- 远端 provider（`opencode_go`、`openai_compatible`）在构建上下文时逐条检查 `cloud_policy == "cloud_allowed"`，被排除条目计入 `excluded_cloud_items`；全部被排除时不调用模型，返回 `no_answer` 且 `degraded_reason="cloud_policy_excluded"`。

### 聊天提供方与 HTTP 传输

- `ChatProvider` 协议：`provider_id` / `model` / `supports_tools` / `available()` / `chat(messages, tools=None)`；`ChatReply(text, tool_calls)`，`ToolCall` 参数必须是 JSON 对象，畸形参数直接 `ChatError`，单轮工具调用上限 16。
- `OpenAICompatibleChat`：`POST {base_url}/chat/completions`，默认 `temperature=0.0`、`max_tokens=1024`、`timeout=60`；对 `opencode_go` 与 `*.opencode.ai` 端点附带稳定 `x-opencode-session` 头；回复截断 100,000 字符；`chat_stream` 解析 SSE（`data:` 与 `[DONE]`），取消抛 `ChatCancelled(partial_text)`。
- `OllamaChat`：`POST {base_url}/api/chat`（`options.temperature` / `num_predict`），流式为 NDJSON，按 `done` 结束。
- 传输层 `src/infoworld/rag/http.py`：`post_json` / `get_json` / `post_stream`，固定 `User-Agent: InfoWorld/0.1 (desktop agent)`；JSON 响应 ≤8 MiB、流式总量 ≤8 MiB、单行 ≤1 MiB；错误体截断 300 字符，统一 `HttpTransportError`；`post_stream` 每次读取前检查 cancel。
- 只读能力：`discover_models`（`GET /models` 或 `/api/tags`，最多 500 个模型，不落库）、`probe_chat`（发送 `ping`，`max_tokens=16`，回复 ≤200）、`chat_status`（不联网）。

### 设置与密钥边界

- `rag_settings` v2：`EmbeddingSettings` + `providers: LlmProvider[]`（≤32，id 匹配 `^[a-z][a-z0-9_-]{0,63}$` 且唯一）+ `active_provider` + 预算（`fts_candidate_limit` / `vector_candidate_limit` 1–200、`context_max_chars` 256–32,000、`rrf_k` 1–200、`max_context_chunks_per_item` 1–20）。
- `LlmProvider` 全为非秘密字段：`kind` ∈ `opencode_go` / `openai_compatible` / `ollama`，`model` ≤260 且非空，`enabled_models` 有序去重 ≤64，非空时必须包含当前 `model`，`base_url` 只接受 http(s)，`temperature` 0–2、`max_tokens` 16–8192、`timeout_seconds` 1–300；预设默认 Go 端点 `https://opencode.ai/inference/go/openai/v1`、`OPENCODE_API_KEY`、`deepseek-v4.1-flash`，Ollama 默认 `http://127.0.0.1:11434`。
- `RagSettings.llm` 是活动提供商的派生视图；`to_dict()` 额外写一份 `llm` 镜像，`from_dict()` 在有 `providers` 时忽略 `llm`；v1 载荷按 `provider != none` 迁移成单个 id=kind 的提供商。
- 持久化在 `app_metadata.rag_settings`（version 2）：JSON 损坏、版本不支持或校验失败回退默认；`merge_rag_settings` 只接受 `embedding`、`llm` 与 5 个预算键，`llm` 补丁改写活动提供商（`none` 移除活动提供商），`api_key` 等未知键一律拒绝。
- API Key 从不落在设置里：只存 `api_key_env` 名称；`src/infoworld/rag/chat.py` / `src/infoworld/rag/embeddings.py` 的 `api_key` 是进程内参数（`_api_key` 私有属性），错误消息把凭据替换为 `[redacted]`；独立密钥存于 `secrets.json` 的 `llm_api_key:<id>`，由服务层与 `SecretStore` 管理。

## 不变量与安全约束

- 逐条云策略过滤：内容离开本机前，远端 provider（`opencode_go`、`openai_compatible`）只收到 `cloud_policy == "cloud_allowed"` 的条目；`ollama` 视为本地 provider，不做该过滤。
- 引用必须可校验：LLM 回答的 `[n]` 只能指向真实发送过的块；无效编号被剥离并记录，无可信引用的回答 `grounded=false`，不得根据检索结果编造来源。
- 无证据即无答案：抽取式只摘原句；LLM 返回空文本或 `INSUFFICIENT_EVIDENCE` 一律映射为 `no_answer`；`no_answer` 是正常结果而非异常。
- 降级不伪装：向量通道关闭、未构建、不完整或查询出错时仍返回 FTS 结果，并以 `degraded=True` 加稳定 `degraded_reason` 说明；`fts` 模式显式标记 `mode_fts`。
- 预算是硬上限：上下文、回答长度、每条目块数与候选数都按设置截断或停止，不把整库塞进 prompt。
- 秘密边界：设置、状态与错误信息只出现 `api_key_env` 与 `[redacted]`；`from_dict` 与 `merge_rag_settings` 拒绝含 `api_key` 的载荷。
- 外部内容不可信：system prompt 声明上下文只是数据；工具调用参数解析失败立即报错，绝不传给工具注册表。
- 索引代际只读活动代：FTS 使用 `IndexManager.active_generation`，向量检索使用 `VectorIndexManager` 的状态与接口，代际与可见性过滤在 `src/infoworld/storage/` 层强制执行。

## 已知限制

- 默认 `local_hashing` 只是词法近似，不是语义模型；中文 RAG 评测集落地前不以默认配置承诺语义召回（[round6](../implementation-review-round6.md) §5、[RAG 设计](../rag-agent-mcp-design.md) §6.6）。
- 向量检索为暴力余弦扫描，无 ANN 索引，也无 Reranker（round6 §5）。
- OpenAI 兼容 / Ollama 的真实端点调用、超时、鉴权头与模型维度差异未实机验收；测试通过可替换传输层注入假响应（round6 §5、RAG 设计 §6.6）。
- 远端 provider 首次构建向量代际可能同步阻塞设置更新或启动，尚无后台进度展示（round6 §5）。
- 主题/时间感知查询理解、中文 RAG 自动评测集、提示注入回归语料未实现（round6 §5）。
- 与设计差异：§8.3 第 2 步的“权限预过滤”实际发生在上下文构建阶段（逐条检查 `cloud_policy`），检索本身不按云策略裁剪候选；被排除条目不会进入 prompt，但会先被检索到。
- 与设计差异：§8.3 的查询理解与可选精排（Reranker）未实现，过滤条件只能由调用方通过 `SearchFilters` 显式传入。
- 与设计差异：§4.4 只固定了 `ChatProvider.chat()`；实现额外提供 `chat_stream`、`list_models`、`discover_models` 与 `probe_chat`（流式契约见 [agent-streaming-design.md](../agent-streaming-design.md)）。
- 未验证：真实模型的流式取消、超长响应与工具调用分片行为，仅在测试注入的传输层上验证过（`tests/test_rag_chat_stream.py`）。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_rag_embeddings.py` | 哈希向量确定性/归一化/维度、中文相似度、批量顺序与计数、空输入/非字符串/超长文本拒绝、非法维度、provider 构建默认与未知、`normalize`/`cosine`/blob 错误、OpenAI 分批与鉴权头、查询向量、维度不匹配、畸形载荷、传输错误映射、Ollama 文档与错误分支 |
| `tests/test_rag_hybrid.py` | 关键词命中与元数据/DTO JSON 安全、RRF 混合两通道（含仅向量命中）、`fts` 模式不调用 embedder、向量不可用降级仍返回 FTS、向量查询异常上报而不抛出、过滤器对两通道生效、文档级去重、`collect_context` 的条目与字符上限、`limit` 与确定性排序、mode/limit/查询校验 |
| `tests/test_rag_answer.py` | 抽取式回答带编号引用、空库与无关库 `no_answer`、过滤器限制证据、LLM 有效引用 `grounded`、证据不足哨兵、无效引用剥离并记录、无引用不 `grounded`、远端仅收到 `cloud_allowed`、仅有本地证据时不调用 provider、`llm` 模式无 provider 报错、上下文预算与每条目上限 |
| `tests/test_rag_settings.py` | 默认本地哈希且无 provider、JSON 往返、严格字段并拒绝 `api_key`、Embedding/Llm/Provider 校验与预设默认、`enabled_models` 归一与一致性、唯一 id 与 `active_provider` 约束、补丁合并（部分更新/切换默认值/离线补丁/拒绝未知键）、加载缺省与往返、损坏回退、v1→v2 迁移、忽略 `llm` 镜像、legacy 载荷检测 |
| `tests/test_rag_chat_stream.py` | SSE 文本增量与请求形状、鉴权与会话头、工具调用分片累积、畸形参数/JSON 报错、非文本内容拒绝、HTTP 错误脱敏、取消携带部分文本、Ollama NDJSON、流错误脱敏、`post_stream` 行读取/取消/字节上限/HTTP 错误/不可达 |
| `tests/test_rag_cli.py` | CLI 混合搜索与离线 `ask`、`rag` 命令与确定性 Agent 计划、`rag configure` 切换维度、空查询拒绝 |
| `tests/test_model_settings.py` | 默认离线（环境有 key 也不启用）、按 provider 的密钥状态与可用性、密钥生命周期（store 优先于 environment）、密钥不进入 DTO/数据库/`secrets.json` 明文、校验错误不回显密钥、OpenCode Go 通道与存储密钥、Ollama 匿名可用、活动 provider 与密钥生效、Agent 缓存失效、传输错误脱敏、多 provider 原子保存、采样参数保留、每 provider 的 `enabled_models`、`list_models` 使用草稿端点且不落库及脱敏、`test_model` 草稿探测与 stored key、RPC 白名单不返回密钥、v1 迁移与后加 provider 不继承旧密钥 |

## 变更记录

- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

