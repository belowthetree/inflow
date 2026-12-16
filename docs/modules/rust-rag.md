# Rust RAG 与模型接入（M4 `inflow-rag`）

> 覆盖代码：`crates/inflow-rag/`
> 状态：**已交付（2026-11-29，M4 T0–T8 全部通过）**

## 职责与边界

`inflow-rag` 负责本地哈希/远端 embedding、FTS+向量混合召回、抽取式/生成式回答、引用与云策略、聊天/模型 HTTP 和 `rag_settings` v2。复用 `inflow-domain`、`inflow-storage` 的代际/向量与 `inflow-jobs` 的 handler；持久化业务编排由 `inflow-core` 完成。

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
| `build.rs` | macOS 目标下自动定位 `clang --print-resource-dir` 的 `libclang_rt.osx.a`，解决 release/LTO 链接静态 `libonnxruntime` 时缺少 `___isPlatformVersionAtLeast` 的问题 |

## 当前实现

T0 冻结公共类型：SearchMode/AnswerMode/AnswerStatus、HybridHit/HybridSearchResult、Citation/完整 RagAnswer、ChatProvider/ChatReply/ToolCall 与 EmbeddingProvider。`RagAnswer` 保留旧服务的完整字段；向量复用 `inflow_storage::vectors::Embedder`，不另造存储格式。

### 本地向量与 handler

- `HashingEmbedding` 默认 `local_hashing/hashing-v2-384`，16–8192 维；词元 casefold、CJK 单字 0.5/重叠二元 1.0、BLAKE2b-64 定位/符号与 1+ln(count) 权重，f64 L2 归一后 f32 输出。固定维度/有限值，单文本 32000 字、单次 1024 条；零特征输出零向量。与 Python 参考向量和 CJK/混合 token 相似度在 1e-6 内一致。
- `EmbedHandler` 只按 job item/revision 处理当前 document/chunks。`ensure_current` 后用 `index_item_with_guard` 增量写入，guard 在活动代际复核后、delete/insert 前同事务重读 job `running` 状态与 `attempts == expected_attempts` 以及 item `revision`；取消或被后续 attempt 接管 Skip/中止零写，stale revision 回滚并 fatal，Worker 不覆盖后续 attempt。
- 删除/secret/无当前文档或 chunks 为幂等成功；provider 不可用/临时模型网络/I/O/存储/internal 与代际竞争可重试，非法输入、revision/维度/永久索引错误 fatal。core 已同时注册 parse/embed；首次 ensure 可能同步重建。

### 内置 ONNX 向量模型（应用内推理）

- `builtin_onnx` 是第四个 embedding provider（wire 名 `builtin_onnx`），与 `local_hashing`/`openai_compatible`/`ollama` 并列。设置里的 `model` 是冻结目录 id：`bge-small-zh-v1.5`（512 维，默认）、`bge-m3`（1024 维，8192 上下文）、`all-MiniLM-L6-v2`（384 维，英文）。
- `builtin::catalog` 编译进每个模型的维度、上下文、pooling（BGE 用 CLS，MiniLM 用 mean）、query/document 前缀、许可、5 个文件的精确字节数与 SHA-256，以及 ModelScope → hf-mirror → Hugging Face 三个固定下载源；调用方只能传目录 id，不能传 URL 或路径。
- `builtin::provider::BuiltinOnnxEmbedding` 用 `fastembed`（ONNX Runtime + tokenizers）加载用户目录里的 `model_int8.onnx` + tokenizer 四件套；**构造不读文件**，首个 `embed` 才加载会话并缓存在 provider 内。`available()` 只做文件存在/长度检查，不探测网络、不加载模型。批量 32，线程数取 `available_parallelism` 上限 4，输出再次校验维度/有限值（fastembed 已做 L2 归一）。检索路径调用 storage `Embedder::embed_query`，内置 provider 用 `query_prefix`，批量文档用 `document_prefix`，两条前缀不会混用。
- **推理设备**：`embedding.device` 取 `auto`（默认，优先 GPU）或 `cpu`（强制 CPU）；对 hashing/远端 provider 只是保留用户选择，不产生硬件行为。Windows 上 `auto` 通过 `fastembed/directml`（内部启用 `ort/directml`，并为 DML 关闭 memory pattern/并行执行）把 `DirectML` 执行提供器交给会话；其它平台没有 DirectML 运行时，始终走 CPU。GPU 会话创建失败或首次推理失败（显卡/驱动/DirectML 版本/显存/算子不支持）时，provider 重建一次 CPU 会话并重试同一批，`DeviceReport` 记录 requested/active/detail，detail 经 `redact_sensitive` 截断且不含绝对路径；索引失败不会因 GPU 不可用而中断。`EmbeddingProvider::device_report` 对 hashing/远端 provider 默认返回 `None`。
- 进程级 provider 缓存以 `(目录, 模型 id, 维度, device)` 为键，检索、worker、状态读取复用同一个 ONNX 会话；下载/删除/切换（含通用 `update_rag_settings` 与桌面保存）后由 core 调 `clear_model_cache()`。读取 `EmbeddingPage.runtime` 不会触发模型加载：会话加载前 `activeDevice` 为 `null`。
- `EmbeddingSettings::normalize` 对 `builtin_onnx` 强制目录 id 与目录维度，拒绝 `base_url`/`api_key_env`，并原样保留 device；`merge` 从远端切到内置时清空这两个字段并填默认模型/维度，device 随当前值延续（旧 payload 缺字段时默认 `auto`）。
- `build_embedding_provider_with_models(settings, models_root)` 是带模型目录的构造入口；旧的 `build_embedding_provider` 对 `builtin_onnx` 返回 `embedding_unavailable`（测试/非 core 调用不会猜目录）。
- **运行时交付**：ONNX Runtime 的 DirectML 构建依赖 `DirectML.dll`（1.15+；Windows 11 自带的是 1.8，会让 `SkipLayerNormalization` 在首次推理时报 `E_INVALIDARG` 并触发 CPU 回退）。安装包通过 `scripts/prepare-tauri-bundle.ps1` 把 ONNX Runtime 构建缓存里的 1.15.4 复制到 `desktop/src-tauri/binaries/DirectML.dll`，再由 `bundle.resources` 映射到 exe 同目录；Windows 的 DLL 搜索顺序只允许应用目录覆盖 `System32`，因此安装包必须把该文件放在 exe 旁。开发/测试机未放置新 DLL 时会自动回退 CPU，不会伪装 GPU 生效。
- 远端 provider 的 `Embedder::is_remote()` 按端点判定：loopback（`localhost`/`127.0.0.0/8`/`::1`，例如默认 Ollama、LM Studio）视为本地，仍索引 `local_only`；其他地址（含私网）视为远端，storage 的重建、索引、覆盖计数与 pending 回填只选 `cloud_allowed`。查询向量本身仍会发给远端/本地服务。

### hybrid RRF 与上下文

- `HybridSearcher` 复用 storage 的 `search_chunks`/`search_text` 与活动代际，不手写 SQL或代际写。FTS/向量候选默认各 60，RRF k=60；每 document 每通道取最佳块，rank 从 1，融合按 score desc、updated_at desc、chunk_id asc，最终每 document 只留一个代表。
- **可选的融合后重排（2026-12-04，M4 T4.3b）**：`RerankConfig` 三个默认 0（关闭）的旋钮，由 `with_config_and_rerank` 注入（`with_config` / `new` 行为不变）。`vector_min_similarity > 0` 在融合前 `retain` 掉相似度低于阈值的向量候选（被过滤的候选不再占 rank，`channels["vector"]` 报过滤后的数量）；`label_boost > 0` 对「分类或任一标签包含某个长度 ≥ 2 的查询 token」的命中乘 `1 + boost`；`recency_half_life_days > 0` 再乘 `0.5^(age_days / half_life)`（`now` 每次 search 只取一次，顺序是先 label 后 recency）。三项为 0 时不进入任何乘法 / `powf`，分数与排序逐位不变。
- `fts` 模式不调用 embedder并标 `mode_fts`；无 provider/代际不匹配/provider 不可用/不完整/存储查询错误分别报告 `vector_disabled`/`vector_index_unavailable`/`embedding_provider_unavailable`/`vector_index_incomplete`/`vector_search_error`。向量失败不抹掉 FTS 结果，vector-only 不可用时不伪造命中。
- vector 状态 JSON 包含 generation/index_generation/provider/model/dimensions/status/chunk_count、真实 `expected_chunk_count`/`pending_chunks`、usable/provider_available/last_error；secret/deleted/旧 revision 不进入计数。incomplete 直接用 pending>0 判断。
- `collect_context` 按名次、每条目块数与 Unicode 字符合计预算生成连续编号 Citation；第一条超预算时保留标题并截断片段，不把多字节字符切碎。

### rag_settings v2 与提供商

- `EmbeddingSettings`/`LlmProvider`/`LlmSettings`/`RagSettings` 实现严格校验、normalize、JSON 字典与 `app_metadata.rag_settings` v2 读写；缺失/损坏/不支持版本/非法字段回退离线默认，真实 DB 错误以 storage_error 返回，非法保存不覆盖旧值。`embedding` 新增可选 `device`（`auto`/`cpu`）后仍是 version 2：缺字段按 `auto` 解码，`to_dict` 总会写出；旧版本二进制读到该字段会按未知字段回退默认，这是降级方向的已知兼容限制，升级方向不受影响。
- 提供商最多 32、enabled_models 最多 64，id 与 `provider_secret_name` 规则一致且唯一，活动 id 必须存在；OpenCode Go/OpenAI 兼容/Ollama 预设、模型与 URL/env/采样/超时预算均按旧语义。`llm` 是活动 provider 的派生镜像；providers 存在时忽略输入镜像，v1 非 none 迁移为单活动 provider。
- merge 只接受 embedding、llm 与 5 个检索预算键，llm 补丁改活动 provider；none 只移除活动并让剩余首项接管，未知/api_key/providers/active_provider 补丁拒绝。状态纯函数接收 stored-key 布尔与环境谓词，不读秘密、不联网。
- 2026-12-04 起 `RagSettings` 多三个可选 number 键（版本仍为 2，缺键取默认 0.0，`to_dict` 总会写出）：`recency_half_life_days`（`0` 或 `[1, 3650]`，0.5 这类「几乎关闭」的值被拒绝）、`label_boost`（`[0, 2]`）、`vector_min_similarity`（`[0, 1]`）；`from_dict` 与 merge 都接受，越界 / 类型错 / 非有限值是 `validation_error`（`details["field"]` 为键名），未知键仍被拒绝。桌面设置页与 CLI 暂不暴露这三个键。
- 2026-12-04 起（T5.3a）`RagSettings` 再多两个键（版本仍为 2，缺键取默认，`to_dict` 总会写出）：`memory_demand_boost`（f64，`[0, 1]`，默认 **0.0 = 关闭**；非有限值/越界为 `validation_error`，`details["field"] = memory_demand_boost`）与 `memory_demand_limit`（u32，`[1, 20]`，默认 5；越界 `details["field"] = memory_demand_limit`）。两者只由 `inflow-core` 的检索后加权读取，`inflow-rag` 的检索器本身不消费它们（`RerankConfig` 不变）；`from_dict`、merge 与序列化都接受，桌面/CLI 暂不暴露。
- 每个 provider 与派生 `llm` 新增 `reasoning_effort`（`auto | low | medium | high | max`，默认 `auto`），版本仍为 2；旧 payload 缺字段按 `auto`，`to_dict` 总写出，非法值是带 `details.allowed` 的字段级 `validation_error`，`llm` merge 补丁与 v1 迁移同样保留该字段。桌面整表保存时，旧客户端省略字段会按 provider id 继承已存档位，不会静默重置为 `auto`。
- 设置与错误不含真实密钥、模型路径或 active id 回显；主代理移除了模型不在启用列表和 active_provider 不存在时的值 details，并新增路径形态输入的回归。真实 SecretFile 独立槽与 core 密钥生命周期已在 T7 验收。

### HTTP 与远端 embedding

- `HttpTransport` 统一 GET/POST JSON 与逐行流式 POST，生产 `ReqwestTransport` 在创建 client 前安装 Rustls ring provider（重复/并发安全），固定 User-Agent、显式 timeout；JSON/流各 8 MiB、单流行 100 万字，增量读取并检查取消，取消为 `llm_cancelled`。请求 Debug 不含 URL/headers/body；HTTP 错误只保留安全 status 和经 domain 脱敏的短原因。
- OpenAI 兼容 `POST {base}/embeddings`，每批默认 32/上限 64，返回 index 必须恰为每批 0..n-1，按 index 还原输入顺序；Ollama `POST {base}/api/embed`，默认本地端点/bge-m3/1024。两者校验数量/维度/有限值并 L2 归一化；key 仅从环境变量进入内存 Authorization，缺失时 OpenAI 不可用、Ollama 可匿名，错误/Debug 不回显。
- `build_embedding_provider` 默认离线 hashing，只有远端配置被显式构造才建 HTTP transport；支持测试 transport 注入。T6 再执行回答的逐条云策略，不把所有内容默认外发。

### 聊天与模型操作

- OpenAI 兼容 `/chat/completions` 与 Ollama `/api/chat` 实现 ChatProvider/chat/chat_stream；SSE data/[DONE] 与 NDJSON/done 支持文本增量、工具调用按 index 累积、参数对象/坏 JSON 拒绝，单轮≤16。回复区分 null/空串，流式取消为 llm_cancelled且已回调文本保留；非流式 trait fallback 也检查取消。`ChatConfig::with_reasoning_effort` 将非 `auto` 档位在 OpenAI 兼容/OpenCode Go 的非流式与流式请求中写为顶层 `reasoning_effort`，在 Ollama 中写为顶层 `think`；`auto` 完全不写这些键，实际支持档位由模型决定。连接测试也使用草稿档位。
- OpenCode Go/opencode.ai 及子域使用每 provider 实例稳定的 `x-opencode-session: ses_<32hex>`；UA 由 transport 固定。运行时 key 优先于环境变量，仅入内存 Authorization；provider/config Debug 与错误不回显密钥/绝对路径。
- **必交工具请求（2026-12-09 真实目录修复）**：`ChatProvider::chat_with_required_tool` 提供默认兼容实现；OpenAI 兼容/OpenCode Go 覆写后发送指定函数的 `tool_choice`，并把 completion 预算提高到至少 **4096 tokens**（更高用户配置保留），避免 1024 + 高思考强度截断工具 arguments。普通 `chat` / Agent 仍为 `tool_choice=auto` 且沿用原 token 预算，Ollama 等未覆写 provider 走默认 schema 提交。响应/传输错误增加白名单化 `details.reason`（`http_status/transport/invalid_response/malformed_tool_call/invalid_tool_arguments/tool_call_limit`）与既有数字 status；原始响应正文仍不进入日志。
- `discover_models` 支持 `/models` 与 `/api/tags`，trim/排序/去重/最多500，空列表合法，默认 20 秒；`probe_chat` 用最小 ping/max_tokens=16、回复≤200、默认45秒且不持久化。`build_chat_provider` 按 LlmSettings 构造，离线不建 HTTP client。
- 受控偏差：模型发现按排序输出而非保留服务端顺序；OpenAI 缺工具调用 id 明确报错，Ollama 无 id 合成 `call_<index>`。真实端点未验证。

### 回答与 core 集成

- `AnswerService` 保留完整 RagAnswer 字段：auto/extractive/llm、检索 degraded、无证据/空回复/INSUFFICIENT_EVIDENCE 的 no_answer、真实引用与非法引用剥离/警告；抽取每块 2 句/总共 5 句/900 字，LLM 回复 4000 字并标记 truncated，弱向量不冒充证据。`ask` / `ask_value` 本版**不应用**记忆 demand 加权：加权只在 `inflow-core` 的 `search_hybrid` facade 层（T5.3a），本 crate 的检索器与 AnswerService 未被改动。
- 远端 openai_compatible/opencode_go 在组装 prompt 前逐条排除非 cloud_allowed；全排除不调用模型并报告 `cloud_policy_excluded`。Ollama 本地内容不按远端过滤，secret 由检索层不可见。实际捕获 messages 的测试覆盖这些边界。
- IwCore 每次 worker pass 同时注册 ParseHandler/EmbedHandler，parse 成功/已有文档幂等路径同事务确保 embed 任务；capture_text 的 item/source/document/revision/chunks 与 embed 入队同事务，返回 job id。embed 用 `DERIVED_JOB_PRIORITY=-1`，低于 source parse 的 0，避免同时间戳顺序倒置。
- core 提供 hybrid/ask/rag settings/status/vector rebuild/model settings/独立密钥/草稿发现与探测；模型状态只有 `api_key_configured/source` 等配置状态，真实 key 只在 SecretFile→ChatProvider 内存在。`semantic_entity_search(query, kind, limit)` 复用当前 embedding provider 与 `inflow_storage::entity_vectors`，对流水线写入的分类/标签/叙事向量做余弦检索，返回 provider/model/dimensions、total（仍在使用的实体数）、命中 label/score/item_count；未知 kind 与空查询分别返回 validation/invalid_query，provider 不可用返回 `embedding_unavailable`。完整用例与真库闭环在 `inflow-core/tests/rag.rs`。

## 不变量与安全约束

1. 检索只读活动代际，secret 不可见；向量异常必须显式 degraded。
2. 引用只能指向实际上下文；无证据返回 no_answer，不编造。
3. `local_only` 内容不得进入远端请求，秘密只写不读，错误不得回显凭据/绝对路径。
4. handler 由 core 装配，jobs 不反依赖 rag；不得绕过当前 revision/代际写向量。
5. 设备状态必须如实：只有真正创建并完成推理的 GPU 会话才报告 `active=gpu`；GPU 会话/推理失败必须回退 CPU、重试同一批并记录 `fallbackReason`，不得静默伪装 GPU 生效，也不得让一次 GPU 失败中断索引。
6. 设备是 provider 缓存键的一部分；切换设备必须清空缓存。设备相关的错误/状态只保留经过脱敏的短原因，不含模型路径、用户目录或凭据。

## 已知限制

- **平台**：GPU 加速只在 Windows 的 ONNX Runtime DirectML 构建上提供；Linux/macOS 始终 CPU。当前没有 CUDA/TensorRT 提供器，也没有多 GPU 设备选择（默认交给 DirectML 选第一块适配器）。
- **运行时版本**：DirectML EP 需要 `DirectML.dll` 1.15+（本次关联 1.15.4）。Windows 11 自带的是 1.8，用它时 bge-m3 的 `SkipLayerNormalization` 会在首次推理报 `E_INVALIDARG`，provider 会回退 CPU 并在状态中给出原因。安装包已加入 DirectML 资源 staging，但 `npm run tauri build` 与安装器实机验收尚未执行；未放置新 DLL 的开发/测试运行只能得到 CPU 结果。
- **设备切换与索引一致性**：设备不参与向量代际身份；保存设备后桌面只提示重建，不自动重建。同一模型 CPU 与 DirectML 的 int8 输出存在数值差异（本轮 bge-m3 8 条文本的最小余弦 **0.9824**），混用两代向量会轻微降低一致性；切换设备后建议重建向量索引。CLI 的 `rag configure` 走 `update_rag_settings`，会同步 ensure/重建代际。
- **模型与内存**：目录只有 3 个模型，导入自定义 ONNX 未提供；`bge-m3` 加载需数百 MB 内存；批量固定 32，没有按 GPU 显存自动调大。DirectML 上游处于 sustained engineering，未来升级 ONNX Runtime/ort 时需复核该 EP 是否仍随构建提供。
- **设置兼容**：`embedding.device` 与 `reasoning_effort` 都是 v2 的可选字段，旧 payload 缺字段按 `auto` 读取；旧版本二进制读到新字段会按未知字段回退离线默认（只影响降级方向）。非 `auto` 思考档位是否受理由具体模型/端点决定，本地不伪造能力探测。真实 OpenCode Go/DeepSeek 的 `high` 档位已通过 CLI/MCP 聊天、工具分析和问答；`max` 请求可到达模型，但较高档位仍可能产生超长或不合 schema 的工具参数，档位不是质量或 schema 合规保证，核心严格校验必须保留。
- OpenCode Go 的真实 Chat Completions、工具调用和 high/max 思考档位已做本次 CLI/MCP 验收；其他远端 provider/TLS/工具方言、非 Windows 秘密分支与真实 I/O 故障注入未验证；应用内下载/取消/续传与桌面界面尚未实机验收。casefold 的完整 Unicode full-fold 仍有边界；并发代际移动沿用 storage 返回 0 的语义。

## 测试

- 内联 **29**；embeddings 15、embed_handler 10、hybrid 25、settings 65、HTTP 15、remote_embeddings 23、chat 29、chat_stream 18、answer 25、`gpu_embedding` 2（默认按环境条件跳过）。`inflow-rag` 合计 **256 passed / 0 failed / 0 ignored**。新增思考强度旧 payload 默认/五档往返与非法值、merge/v1 迁移、OpenAI/Ollama 非流式与流式请求方言、连接测试档位覆盖，以及 `EmbedHandler` 租约被后续 attempt 接管拒绝写入测试。
- 本轮新增（T5.3a）：`tests/settings.rs` 5 项——`memory_demand_settings_default_to_off_and_round_trip`（默认 0.0/5、`to_dict`、往返）、`a_stored_payload_without_the_memory_demand_keys_decodes_to_the_off_defaults`、`merge_accepts_and_applies_the_memory_demand_keys`、`memory_demand_settings_accept_the_boundaries`（0.0/1.0 与 1/20）、`memory_demand_settings_reject_out_of_range_and_wrong_typed_values`（越界 / 类型错 / `normalize` 拒绝 NaN±∞）；`defaults_are_offline_local_hashing_and_match_the_python_shape` 的完整 payload 断言补两个新键。
- 本轮新增：`builtin::provider::shared_provider_separates_devices`（设备进入缓存键、未加载时 `active=None`）、`tests/settings.rs::embedding_device_defaults_to_auto_and_round_trips`（默认 auto、显式 cpu、merge 保留/切换、非法值不回声）、`tests/gpu_embedding.rs` 2 项（父进程 staging 新版 DirectML 后重执行子进程；子进程断言 `active=gpu`、`detail=None` 并打印批量耗时）。
- 真实 GPU 验证（`INFOWORLD_GPU_TEST=1` + `INFOWORLD_GPU_MODEL_DIR`，debug 构建，RTX 5070 Ti，DirectML 1.15.4）：bge-m3 int8 8 条文本 **8.5–8.8 ms/text**；同机 CPU 基线条目约 **20.1 ms/text**（临时 spike）。System32 的 DirectML 1.8 场景实测进入 CPU 回退并记录 `active=cpu` + 原因。
- 全仓 `scripts\check.cmd`：rustfmt/clippy 通过，workspace **1695 passed / 0 failed / 0 ignored**；桌面 Rust **20 passed**；前端 **22 文件 / 246 tests passed**、typecheck 与 build（仅既有 Tauri dynamic-import 警告）通过。

## 变更记录

- 2026-12-16（多语言审查修复 — 问答提示词与无证据回退文案本地化）：在 `answer.rs` 新增 `NO_ANSWER_TEXT_EN`、`no_answer_text(locale)` 与 `AnswerService::with_language(ai_output_language, ui_locale)`，LLM 问答系统提示词追加 `ai_language_instruction(..., AiPromptTarget::RagAnswer)`，全部 `NoAnswer` 路径按 `effective_ai_locale` 输出中/英文回退文案；涉及 `crates/inflow-rag/{src/{answer,lib}.rs,tests/answer.rs}`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-rag --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-rag --locked` **11 suites / 257 passed / 0 failed**。

- 2026-12-15（macOS Phase 3：新增 `build.rs` 链接 `clang_rt.osx`）：macOS 上 `ort-sys 2.0.0-rc.15` 预编译静态 `libonnxruntime` 内含 CoreML 检测 `@available(...)` 调用，在 `--release` / LTO 下因 `rustc` 传给 Apple 链接器的 `-nodefaultlibs` 会出现 `___isPlatformVersionAtLeast` 未定义错误。新增 `crates/inflow-rag/build.rs`（仅在 `CARGO_CFG_TARGET_OS == "macos"` 生效，查询 `${CC:-clang} --print-resource-dir` 并向 `inflow-cli`/`inflow-desktop` 等下游产出 `cargo:rustc-link-search=native=<darwin_dir>` 与 `cargo:rustc-link-lib=static=clang_rt.osx`）。涉及 `crates/inflow-rag/build.rs`；验证：Windows 与 macOS 工作区 `clippy -D warnings` 及全仓测试、macOS release `inflow-cli` 与 `inflow.app` `.dmg` 构建均通过。

- 2026-12-13（`EmbedHandler` 任务代数守卫）：`EmbedHandler` 的提交事务守卫补充校验 `current.attempts() == expected_attempts`，阻止租约到期被新 attempt 接管后的旧 `embed_document` 执行者写入过期分块或条目向量，并补充 `tests/embed_handler.rs` 租约接管回归用例。涉及 `crates/inflow-rag/src/embed_handler.rs`、`crates/inflow-rag/tests/embed_handler.rs`；验证：`cargo test -p inflow-rag` **256 passed / 0 failed**。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-rag` 改为 `inflow-rag`（包名、lib 名 `inflow_rag`、目录名与全部引用）。涉及 `crates/inflow-rag/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-09（必交工具选择与输出预算）：新增默认兼容的 `ChatProvider::chat_with_required_tool`；OpenAI 兼容/OpenCode Go 指定函数 tool_choice，并为必交工具使用至少 4096 tokens、保留更高配置，解决真实 428 文件目录在 1024/max 下 invalid_tool_arguments 截断。普通 chat/Agent auto 和预算不变。provider 错误 details 增加固定 reason，传输为 transport/http_status，响应与工具解析分类均不含正文；folder 日志白名单透传。验证：OpenAI 定向 9 passed、pipeline **171 passed**、workspace **127 suites / 2099 passed / 0 failed / 5 ignored**；真实目录副本保存配置仍 1024/max 时自动提升成功。

- 2026-12-09：模型提供商新增 `reasoning_effort`（`auto|low|medium|high|max`，默认 `auto`），覆盖 v2 持久化、派生 llm、merge/v1 迁移与旧客户端保存继承；OpenAI 兼容/OpenCode Go 发送顶层 `reasoning_effort`，Ollama 发送顶层 `think`，`auto` 不写键，连接测试同步使用草稿档位。涉及 `crates/inflow-rag/src/{settings,chat}/**`、`crates/inflow-rag/tests/{settings,chat,chat_stream}.rs`、`crates/inflow-core/src/{dto,wire,desktop,rag,pipeline_model}.rs` 与 3 个生成类型；验证：`cargo test -p inflow-rag --locked` **252 passed / 0 failed / 0 ignored**，`cargo test -p inflow-core --test rag --locked` **19 passed**，core export **2 passed**、wire contract **6 passed**；真实 OpenCode Go/DeepSeek `high` 档位 CLI/MCP 叙事/文件夹工具分析与 LLM 问答通过（零重试）；`max` 普通/多条目叙事工具和文件夹五工序成功，但 MCP 笔记持续 provider error。

- 2026-12-04（M5 T5.3a）：`rag_settings` 新增 `memory_demand_boost`（`[0,1]`，默认 0 = 关闭）与 `memory_demand_limit`（`[1,20]`，默认 5），版本仍为 2；非有限值/越界按字段名报 `validation_error`，`from_dict` / merge / `to_dict` 同步。加权算法位于 `inflow-core`（`apply_memory_demand_boost`），本 crate 的检索器与 `RerankConfig` 未改。涉及 `crates/inflow-rag/src/settings/**`、`crates/inflow-rag/tests/settings.rs`；验证：`cargo test -p inflow-rag` **245 passed**、`--test settings` **60 passed**、clippy `-D warnings` 与 fmt 通过。

- 2026-12-04（M4 T4.3b）：混合检索新增可配置的融合后重排——`RerankConfig { recency_half_life_days, label_boost, vector_min_similarity }`（默认全 0 = 关闭）与 `HybridSearcher::with_config_and_rerank`；`RagSettings` 新增同名三个键（版本仍 2，缺键取默认，`from_dict` / merge 接受，越界拒绝）；core 的 `search_hybrid_value` / `ask_value` 抽出 `hybrid_searcher()` 统一接线。默认配置下分数与排序逐位不变。涉及 `crates/inflow-rag/src/{hybrid.rs,settings/**}`、`crates/inflow-rag/tests/{hybrid,settings}.rs`、`crates/inflow-core/src/rag.rs`、`crates/inflow-core/tests/rag.rs`；验证：`cargo test -p inflow-rag` **240 passed**、`cargo test -p inflow-core --test rag` **17 passed**、clippy `-D warnings` 与 fmt 通过。

- 2026-12-03：核心新增 `semantic_entity_search`，复用当前 embedding provider 读取流水线实体向量（分类/标签/叙事）；查询向量使用 `embed_query`（BGE query 前缀），结果附 usage count 与叙事标题/摘要；未知 kind/空查询/provider 不可用分别报错。涉及 `crates/inflow-core/src/rag.rs`、`crates/inflow-core/tests/rag.rs`；验证：定向 **1 passed**、workspace **1710 passed / 0 failed**。

- 2026-12-03：内置 ONNX 向量模型新增 GPU 支持：`embedding.device`（`auto`/`cpu`，默认 auto）、Windows DirectML 执行提供器（`fastembed/directml` + `ort/directml`）、会话创建与推理双重 CPU 回退、`DeviceReport`/`EmbeddingPage.runtime` 设备状态、provider 缓存键含设备、CLI `--embedding-device`、安装包 DirectML 1.15+ staging。涉及 `crates/inflow-rag/src/{builtin/provider.rs,contracts.rs,settings/**,embeddings.rs,lib.rs}`、`crates/inflow-rag/tests/{settings.rs,remote_embeddings.rs,gpu_embedding.rs}`、`crates/inflow-core/src/{dto.rs,rag.rs,export.rs}`、`crates/inflow-cli/src/cli/{args.rs,index_rag.rs}`、`desktop/src/**`、`desktop/src-tauri/{build.rs,tauri.conf.json}`、`scripts/prepare-tauri-bundle.ps1`；验证：真实 DirectML bge-m3 int8 **8.5–8.8 ms/text**、`scripts\check.cmd` **1695 passed / 0 failed**、桌面 Rust **20 passed**、前端 **246 passed** + typecheck。

- 2026-12-02：新增 `builtin_onnx` 内置 ONNX 向量模型（bge-small-zh-v1.5 / bge-m3 / all-MiniLM-L6-v2）：冻结目录（维度、pooling、前缀、许可、5 文件 SHA-256、三源 URL）、fastembed 用户自定义模型加载、进程级会话缓存、`build_embedding_provider_with_models`、设置强制目录维度/清空远端字段、远端 `Embedder::is_remote`。涉及 `crates/inflow-rag/src/{builtin/**,settings/{types,catalog,validation}.rs,embeddings.rs,lib.rs,hybrid.rs}`、`tests/{settings.rs,builtin_spike.rs}`；验证：`cargo test -p inflow-rag --lib` **27 passed**、`--test settings` **49 passed**、真实 bge-small int8 加载/嵌入 0.15 s。
- 2026-12-02：架构优化 Phase 2：`settings/store.rs` 的私有 `read_metadata` 与保存 SQL 收敛到 `inflow_storage::db::{read_metadata,write_metadata,storage_error}`；v1→v2 迁移、decode 与 validation 语义不变。涉及 `crates/inflow-rag/src/settings/store.rs`；验证：`cargo test -p inflow-rag` **217 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-12-01：架构优化 Phase 1：`settings.rs` 2374 行拆为 `settings/**`（types/validation/store/catalog/secrets），`chat.rs` 1933 行拆为 `chat/**`（openai/ollama/stream/discover）；`lib.rs` 与公开签名不变，v1→v2 迁移与密钥来源判定未改。涉及 `crates/inflow-rag/src/{settings,chat}`；验证：`cargo test -p inflow-rag` **217 passed / 0 failed**、`scripts\check.cmd` 全绿（workspace **1658 passed / 0 failed**）。
- 2026-11-29：M8 T1 更新桌面接入状态（M7 已交付模型设置/whisper 模型 command；真实远端模型与 GUI 大模型下载仍未验证）；涉及 `docs/modules/rust-rag.md`；验证：全仓门禁见 round17。

- 2026-11-29：M4 T6–T8 交付回答/引用/云策略、core 双 handler 与模型密钥生命周期；主代理修复 provider detail 路径回显、回答上限集中化与派生 embed 优先级。验证：answer **25 passed**、inflow-rag **217 passed**、全仓 **950 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**、旧 RAG+模型规格 **216 passed**；真实端点与桌面 GUI 未验证。
- 2026-11-29：M4 T5 交付 OpenAI/Ollama chat、SSE/NDJSON、工具调用/取消、稳定会话头、模型发现/连接测试；验证：定向 **42 passed**、inflow-rag **192 passed**、全仓 **910 passed**；真实端点未验证。
- 2026-11-29：M4 T4 交付可替换 HTTP、Rustls ring、流式行读取/取消/限流/脱敏及 OpenAI/Ollama embedding；主代理修复 Debug 模型路径泄露并核对旧 timeout 语义。验证：定向 **38 passed**、inflow-rag **142 passed**、全仓 **860 passed**；真实端点未验证。
- 2026-11-29：M4 T3 交付 rag_settings v2、多提供商、迁移/合并与秘密状态边界；主代理修复模型名/active_provider 的路径回显并补回归。验证：settings 顺序/并行各 **48 passed**、inflow-rag **101 passed**、全仓 **819 passed**，rustfmt/clippy 通过；HTTP/core/真实端点未验证。
- 2026-11-29：M4 T2 交付 HybridSearcher、RRF/降级与上下文；主代理审查并补齐 expected/pending 状态契约及 storage 只读进度。验证：hybrid 并行/顺序各 **19 passed**、inflow-rag **53 passed**、全仓 **770 passed**，rustfmt/clippy 通过。
- 2026-11-29：M4 T1 交付本地 hashing、真实 EmbedHandler 与 guarded storage 增量写入；主代理集中 embedding 数值上限并审查取消/revision/代际安全。验证：inflow-rag **34 passed**、inflow-storage **153 passed**、全仓 **748 passed**，rustfmt/clippy 通过；远端与 core 集成未验证。
- 2026-12-10（多模态图片开关与消息编码）：`LlmProvider` / `LlmSettings`（`settings/types.rs` / `validation.rs` / `store.rs` / `catalog.rs`）新增 `vision_enabled: bool`（缺省 `true`，兼容旧版本 JSON 与 v1 迁移）；`ChatProvider` 新增 `supports_vision()`（读取 `ChatConfig::vision_enabled()`）与 `is_remote()`（`OpenAICompatibleChat` 恒为 `true`，`OllamaChat` 经 `is_loopback_http_url` 识别回环本地端点并返回 `false`）；`encode_messages_openai` 与 `encode_messages_ollama` 扩展支持多模态 `image_url` data URI 与 Ollama `images` base64 数组，不改变纯文本路径。验证：`cargo test -p inflow-rag` 通过。
- 2026-11-29：M4 T0 建立 crate 与公共契约骨架，验证：`scripts\check.cmd -Package inflow-rag` → **2 passed**，全仓 `scripts\check.cmd` → **713 passed**；仅契约交付，算法未开始。
