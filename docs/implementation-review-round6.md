# 第六轮审查：本地 RAG、混合召回、Agent 工具编排与 MCP 扩展

> 范围：迭代 3 第一切片（向量检索、FTS+向量混合召回、离线/LLM RAG 回答、Agent 工具编排、MCP/API/CLI/IPC 入口）。
> 设计契约：`docs/rag-agent-mcp-design.md`（含 §6 实现落地记录）。
> 结论：核心、入口与测试已完成；默认配置下离线可用。桌面 Ask/Agent 界面、Reranker、ANN、中文 RAG 自动评测集和真实远端模型联网验收不在本切片。

## 1. 本轮交付

### 1.1 向量检索与索引代际

- schema v3：`embedding_generations`、`chunk_embeddings`、`agent_audit`；v1/v2 数据库打开时自动迁移，`PRAGMA user_version = 3`。
- `storage/vectors.py`：向量仓储（float32 BLOB、L2 归一化、精确余弦）、`VectorIndexManager`（状态、影子重建、原子切换、上一代保留、逐条目增量嵌入、pending 补齐、失败降级并记录 `last_error`）。
- `rag/embeddings.py`：`EmbeddingProvider` 协议 + 默认离线 `local_hashing`（`hashing-v2`，词元 + CJK 单字/二元组特征，384 维）+ `openai_compatible` / `ollama` HTTP 适配（仅标准库、无网络默认调用）。
- 默认本地 Embedding 在写入提交后同步更新；远端 provider 通过持久化 `embed_document` 任务异步更新，失败可重试且不影响解析任务。
- 模型/维度/分块代际任一变化都会创建新向量代际；旧代际保留一代用于回滚。

### 1.2 混合召回

- `rag/hybrid.py`：FTS5 BM25 与向量近邻并行召回、RRF 融合、文档级去重、`mode=hybrid|fts|vector`、`SearchFilters`（类型/类别/标签/时间/安全级别）预过滤、`degraded`/`degraded_reason` 显式降级、`collect_context` 预算化引用构建。
- 稳定降级原因：`mode_fts`、`vector_disabled`、`embedding_provider_unavailable`、`vector_index_unavailable`、`vector_index_incomplete`、`vector_search_error`。
- 中文问句无分词场景：抽取式回答增加 CJK 单字/二元组匹配；向量特征加入单字以降低哈希碰撞导致的漏召回。

### 1.3 RAG 回答

- `rag/answer.py`：离线抽取式回答（只引用原句、编号引用、`no_answer` 不编造）；可选 OpenAI 兼容/Ollama 生成式回答（仅依据上下文、引用编号校验、无效引用剥离并记录、证据不足哨兵）；远端模型发送前按条目 `cloud_policy` 过滤，`local_only` 不外发。
- `rag/chat.py`：ChatProvider 协议与两个 HTTP 适配，可替换传输层使测试完全离线。
- `rag/settings.py`：RAG 设置持久化（app_metadata），严格校验，API Key 只存环境变量名，任何入口拒绝 `api_key` 明文字段。

### 1.4 Agent 工具编排

- `agent/types.py` / `registry.py` / `audit.py` / `engine.py`：工具注册、JSON-Schema 子集参数校验、scope/写权限/高风险确认、输出限流、审计、有界工具调用循环、`INSUFFICIENT_EVIDENCE` 无答案语义。
- `agent/tools.py`：真实工具绑定 `info_search` / `info_get` / `info_ask` / `info_job_status`（只读）与 `info_capture` / `info_update`（写，需显式允许；update 为 high_write，需确认）。
- `agent/service.py`：`AgentService` 无模型时执行确定性 `info_search → info_ask` 计划，有模型时执行工具调用循环；所有调用经过注册表与审计。
- 写工具使用 `expected_revision` 乐观并发；冲突不写库。

### 1.5 服务与入口

- `InfoService`：`update_item`、`search_hybrid`、`ask`、`agent_ask`、`agent_audit`、`rag_status`、`rag_settings`、`update_rag_settings`、`rebuild_vector_index`、`vector_index_status`、`index_pending_vectors`；`update_item` 在同一事务内写修订、规范文档副本与分块，保持 `documents.revision = items.current_revision` 的检索不变量。
- `ApplicationAPI` 与 IPC 方法表、`RemoteApplicationAPI` 同步新增；`docs/ipc-contract.md` 已更新。
- CLI：`search --mode`、`ask`、`agent ask|audit`、`index vectors|pending`、`rag status|settings|configure`。
- MCP：`info_search` 升级为混合召回；新增 `info_ask`、`info_job_status`、`info_update`；`McpPolicy` 新增 `allow_ask`、`allow_llm`（默认关闭），写权限仍默认关闭；MCP 输出保持有界（搜索返回紧凑命中，正文通过 `info_get`）。

## 2. 数据库迁移

- `SCHEMA_VERSION = 3`；v1→v3、v2→v3 均单事务执行。
- 向量与分块/条目通过外键级联清理；旧代际裁剪保留一代。
- `agent_audit` 不存正文/秘密；参数截断 200 字符并按 `api_key`/`token`/`password`/`secret` 键名脱敏。

## 3. 验证结果

| 检查 | 结果 |
| --- | --- |
| `pytest -q` | **639 passed**（上一轮 362，新增 277） |
| `test_rag_embeddings.py` / `test_rag_settings.py` / `test_storage_vectors.py` | 36 / 49 / 12 通过 |
| `test_rag_hybrid.py` | 10 通过（连续 4 次一致） |
| `test_rag_answer.py` / `test_services_rag.py` | 11 / 7 通过 |
| `test_agent_registry.py` / `test_agent_engine.py` | 88 / 24 通过 |
| `test_agent_tools.py` / `test_agent_service.py` | 35 通过 |
| `test_rag_cli.py` + IPC/MCP 入口扩展 | CLI 4 项、IPC 1 项、MCP stdio 扩展断言均通过 |
| 离线端到端（手工） | `add-text` → `search`（hybrid/fts/vector）→ `ask`（抽取式、带引用）→ `rag status` → `index vectors/pending` 通过 |
| 常驻核心 IPC（手工） | `capture_text` → `search_hybrid` → `ask` → `rag_status` → `update_item`（含 `revision_conflict`）→ `agent_ask`（确定性计划）→ `agent_audit` 通过 |
| MCP 工具（手工） | 默认 `info_ask` 被拒（`ask_not_allowed`）；`allow_ask` 后返回带引用回答；`info_update` 写权限门控、版本冲突、成功修订均通过 |
| `python -m compileall src/infoworld` | 通过 |
| 桌面 / Rust | 本轮未改 desktop；沿用上一轮 `cargo check/test/build` 与 Vitest 结果，未重新运行 |

## 4. 安全回归要点

- secret 条目不可通过 `InfoService` 捕获，检索 SQL 统一排除 `security_level='secret'` 与已删除条目（FTS/向量共用 `sql_filters.py`）。
- MCP 默认只读、无 ask、无 llm、无写；`info_capture`/`info_update` 仅在 `--allow-write`；`info_ask` 仅在 `--allow-ask`，LLM 仅在 `--allow-llm`。
- Agent 工具策略：scope 不在策略 → `scope_not_allowed`；无写权限 → `write_not_allowed`；高风险未确认 → `confirmation_required`；拒绝只作为工具结果回传，不抛异常、不写库。
- 写操作乐观并发：`revision_conflict` 不写库，测试覆盖 MCP/API/服务三层。
- 远端 LLM 逐条检查 `cloud_policy`，`local_only` 内容不进入 prompt；无有效引用时 `grounded=false`；无效引用编号剥离并记录。
- 设置/状态/审计输出不包含 API Key 明文，仅 `api_key_env` 名称。

## 5. 已知限制与人工验收

- 默认 `local_hashing` 是词法近似信号，不保证语义召回质量；中文 RAG 评测集落地前不以默认配置承诺语义效果。
- 向量检索为暴力余弦扫描，未实现 ANN；Reranker 未实现。
- OpenAI 兼容/Ollama 的真实端点调用、超时、鉴权头与模型维度差异未实机验收；测试通过可替换传输层验证协议解析与错误分支。
- 远端 provider 首次构建向量代际可能同步阻塞设置更新/启动；尚未做后台进度展示。
- `InfoService.ensure_current()` 在 provider 未配置时只返回不可用状态，不记录 `last_error`（这是"未配置"而非"失败"）。
- Agent 写工具已具备策略/确认/审计，但 CLI `agent ask` 固定只读；桌面确认交互、批量写工具、关系/删除工具未实现。
- 桌面 Ask/Agent 页面、模型设置页、Tauri 新 DTO 未实现；本轮只交付后端与 CLI/MCP 入口。
- 中文 RAG 自动评测集、注入攻击回归语料、主题/时间感知查询理解未实现。

## 6. 涉及文件

- 后端：`src/infoworld/rag/**`（http/embeddings/settings/chat/hybrid/answer）、`src/infoworld/agent/**`（types/registry/audit/engine/tools/service）、`src/infoworld/storage/{database,vectors,repositories,sql_filters}.py`、`src/infoworld/domain/{retrieval,__init__}.py`、`src/infoworld/jobs/{models,worker}.py`、`src/infoworld/services/info_service.py`、`src/infoworld/api/application.py`、`src/infoworld/ipc/{protocol,application}.py`、`src/infoworld/mcp_server.py`、`src/infoworld/cli.py`。
- 测试：`tests/test_rag_embeddings.py`、`test_rag_settings.py`、`test_storage_vectors.py`、`test_rag_hybrid.py`、`test_rag_answer.py`、`test_services_rag.py`、`test_agent_registry.py`、`test_agent_engine.py`、`test_agent_tools.py`、`test_agent_service.py`、`test_rag_cli.py`，以及 `test_mcp_tools.py` / `test_mcp_stdio.py` / `test_ipc_pipe.py` / `test_api_application.py` / `test_integration_jobs.py` / `test_jobs_worker.py` / `test_parsing_documents.py` 的入口断言更新。
- 文档：`README.md`、`docs/rag-agent-mcp-design.md`、`docs/implementation-plan.md`、`docs/ipc-contract.md`、本文件。
