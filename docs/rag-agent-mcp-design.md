# 迭代 3 设计：本地 RAG、混合召回、Agent 工具编排与 MCP 扩展

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-rag.md、modules/rust-agent.md、modules/rust-cli.md。

> 对应总设计：`docs/information-butler-design.md` 第 8、11 章。
> 本文固定迭代 3 第一切片的模块边界与接口，供并行实现使用。

## 1. 切片目标

在不引入任何外部服务的前提下，让本地核心具备：

1. **向量检索**：可插拔 Embedding（默认离线本地哈希实现；可选 OpenAI 兼容 / Ollama HTTP 实现），向量与索引代际绑定，逐文档增量构建、可整库重建、可回滚。
2. **混合召回**：FTS5 BM25 与向量近邻并行召回，用 RRF 融合；统一过滤器（类型、类别、标签、时间、安全级别）；同一文档只保留最佳块；无向量时自动降级并在结果中如实标注。
3. **RAG 回答**：无 LLM 时给出**抽取式**回答（只引用检索到的原句，不编造）；配置本地/云端 LLM 时给出带编号引用的生成式回答，引用必须能在上下文中校验；证据不足返回 `no_answer`。
4. **Agent 工具编排**：工具注册表 + 风险分级 + 权限/确认策略 + 审计；支持 LLM 工具调用循环与无 LLM 的确定性计划两条路径；写工具使用 `expected_revision` 乐观并发。
5. **MCP 扩展**：`info_search` 升级为混合召回；新增 `info_ask`、`info_job_status`、`info_update`；按 scope 与显式开关授权，默认只读。
6. **CLI / IPC / ApplicationAPI**：新增 `ask`、`search --mode`、`reindex --vectors`、`rag status|settings`，并让常驻核心的远程客户端复用同一契约。

不在本切片：桌面 Ask/Agent 界面、联网抓取、保险库、关系表、多视图、rerank 模型、中文 RAG 自动评测集（提供最小回归样例）。

## 2. 数据模型（Schema v3）

```sql
CREATE TABLE embedding_generations (
    generation INTEGER PRIMARY KEY,
    index_generation INTEGER NOT NULL,     -- 绑定的 chunks.generation
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    dimensions INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('building','ready','failed')),
    chunk_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    completed_at TEXT,
    CHECK (generation >= 1), CHECK (index_generation >= 1), CHECK (dimensions > 0)
);
CREATE TABLE chunk_embeddings (
    chunk_id TEXT NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL REFERENCES embedding_generations(generation) ON DELETE CASCADE,
    item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    dimensions INTEGER NOT NULL,
    vector BLOB NOT NULL,                  -- float32 little-endian，已 L2 归一化
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (chunk_id, generation),
    CHECK (dimensions > 0)
);
CREATE TABLE agent_audit (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    tool TEXT NOT NULL,
    risk TEXT NOT NULL,
    scopes_json TEXT NOT NULL,
    arguments_json TEXT NOT NULL,
    outcome TEXT NOT NULL,                 -- ok | denied | error | needs_confirmation
    error_code TEXT,
    confirmed INTEGER NOT NULL DEFAULT 0,
    actor TEXT NOT NULL,
    created_at TEXT NOT NULL
);
```

约束：

- 向量只属于 `ready` 的 embedding generation；查询只读活动代际，并同时要求 `index_generation = active chunks generation`。
- 文档重新分块时旧块删除，`chunk_embeddings` 通过外键级联清理，相关分块在下一轮 embed 任务重建。
- 向量以 BLOB 保存、Python 内解码；默认暴力余弦，规模上限约数万块，超出后替换为 ANN 实现。
- `agent_audit` 只记录工具名、风险、参数摘要（截断、脱敏）与结果码，不记录正文或秘密。

## 3. 模块边界

```text
src/infoworld/
  domain/retrieval.py        # SearchFilters / ChunkSearchHit / VectorHit
  rag/
    http.py                  # 可替换的 post_json 传输层（测试 monkeypatch）
    embeddings.py            # EmbeddingProvider 协议 + 本地哈希/OpenAI 兼容/Ollama
    settings.py              # RAG 设置持久化（app_metadata；密钥只存环境变量名）
    chat.py                  # ChatProvider 协议 + OpenAI 兼容/Ollama + 可用性
    hybrid.py                # FTS+向量候选、RRF 融合、去重、上下文构建（子任务 A）
    answer.py                # 抽取式 / LLM 回答、引用校验、无答案语义
  storage/
    vectors.py               # VectorRepository + VectorIndexManager
    repositories.py          # SearchRepository.search_chunks（新增）
  agent/
    __init__.py
    types.py                 # ToolSpec / ToolContext / AgentPolicy / ToolResult（子任务 B）
    registry.py              # 工具注册、参数校验、权限/风险/确认、审计（子任务 B）
    audit.py                 # agent_audit 仓储（子任务 B）
    engine.py                # 通用工具调用循环 + 确定性计划（子任务 B）
  agent/tools.py             # 真实 RAG/信息库工具绑定（主代理，依赖服务层）
  services/info_service.py   # update_item / search_hybrid / ask / rag_* 集成
  api/application.py         # 对外 JSON 契约 + 白名单
  mcp_server.py              # MCP 工具与 scope
  cli.py                     # ask / search --mode / reindex --vectors / rag
  ipc/protocol.py            # 远程核心方法表
```

## 4. 固定接口

### 4.1 `domain/retrieval.py`

```python
@dataclass(frozen=True, slots=True)
class SearchFilters:
    item_type: ItemType | None = None
    category: str | None = None
    tags: tuple[str, ...] = ()
    updated_after: datetime | None = None
    updated_before: datetime | None = None
    security_level: SecurityLevel | None = None   # 不接受 secret

@dataclass(frozen=True, slots=True)
class ChunkSearchHit:
    chunk_id: str; item_id: str; document_id: str; title: str
    primary_type: str; category: str | None; tags: tuple[str, ...]
    content: str; snippet: str; updated_at: datetime
    source_locator: str | None; cloud_policy: str; security_level: str
    bm25_rank: float          # 越小越相关；LIKE 回退为 0.0

@dataclass(frozen=True, slots=True)
class VectorHit:
    chunk_id: str; item_id: str; document_id: str; title: str
    primary_type: str; category: str | None; tags: tuple[str, ...]
    content: str; updated_at: datetime
    source_locator: str | None; cloud_policy: str; security_level: str
    similarity: float         # 余弦相似度，-1..1
```

### 4.2 `storage/vectors.py`

```python
@dataclass(frozen=True, slots=True)
class EmbeddingIndexStatus:
    generation: int; index_generation: int; provider_id: str; model: str
    dimensions: int; status: str; chunk_count: int
    def to_dict() -> dict[str, Any]

class VectorRepository:
    def add_many(conn, generation: int, rows: Sequence[tuple[str, str, str, tuple[float, ...]]]) -> int
        # (chunk_id, item_id, content_hash, vector)
    def delete_for_item(conn, item_id: str, *, generation: int | None = None) -> int
    def count_for_generation(conn, generation: int) -> int
    def search(conn, query_vector: Sequence[float], *, generation: int, index_generation: int,
               limit: int, filters: SearchFilters | None = None) -> list[VectorHit]

class VectorIndexManager:
    def __init__(self, database, *, embedder: EmbeddingProvider | None = None, batch_size: int = 32)
    @property embedder
    def status(self) -> EmbeddingIndexStatus          # generation 0 + status "empty" 表示未构建
    def is_usable(self) -> bool                       # ready + 配置/代际匹配
    def ensure_current(self) -> EmbeddingIndexStatus  # 配置或分块代际变化时同步重建
    def rebuild(self) -> EmbeddingIndexStatus         # 影子构建 + 原子切换 + 保留上一代
    def index_document(self, document_id: str) -> int  # 可增量：缺代际时先 ensure_current
    def pending_item_ids(self, *, limit: int = 100) -> list[str]
```

### 4.3 `rag/hybrid.py`（子任务 A）

```python
@dataclass(frozen=True, slots=True)
class HybridHit:
    item_id: str; document_id: str; chunk_id: str; title: str
    primary_type: str; category: str | None; tags: tuple[str, ...]
    snippet: str; score: float; updated_at: datetime
    source_locator: str | None; cloud_policy: str; security_level: str
    fts_rank: int | None; vector_rank: int | None; vector_similarity: float | None

@dataclass(frozen=True, slots=True)
class Citation:
    index: int; item_id: str; document_id: str; chunk_id: str
    title: str; source_locator: str | None; snippet: str

@dataclass(frozen=True, slots=True)
class HybridSearchResult:
    query: str; mode: str; hits: tuple[HybridHit, ...]
    degraded: bool; degraded_reason: str | None
    vector: dict[str, Any]                     # EmbeddingIndexStatus.to_dict() 或 {status:"disabled"}
    channels: dict[str, int]                   # {"fts": n, "vector": n}
    def to_dict() -> dict[str, Any]

class HybridSearcher:
    def __init__(self, database, *, embedder: EmbeddingProvider | None = None,
                 vector_manager: VectorIndexManager | None = None)
    def search(self, query: str, *, limit: int = 10, mode: str = "hybrid",
               filters: SearchFilters | None = None,
               candidate_limit: int | None = None) -> HybridSearchResult
    def collect_context(self, hits: Sequence[HybridHit], *, max_chars: int = 6000,
                        max_chunks_per_item: int = 2) -> tuple[Citation, ...]
```

RRF：`score = Σ 1/(k + rank)`，`k=60`，各通道 rank 从 1 开始。融合后按 `score desc, updated_at desc, chunk_id asc` 排序；同一 `document_id` 只保留最佳一条（`collect_context` 可放宽到每文档多块）。无向量时 `degraded=True` 且 `degraded_reason` 取 `vector_index_unavailable` / `embedding_provider_unavailable` / `mode_fts`。

### 4.4 `rag/chat.py`（子任务 B 依赖）

```python
@dataclass(frozen=True, slots=True)
class ToolCall:
    id: str; name: str; arguments: dict[str, Any]

@dataclass(frozen=True, slots=True)
class ChatReply:
    text: str | None; tool_calls: tuple[ToolCall, ...] = ()

class ChatProvider(Protocol):
    provider_id: str; model: str; supports_tools: bool
    def available(self) -> bool
    def chat(self, messages: Sequence[Mapping[str, Any]], *,
             tools: Sequence[Mapping[str, Any]] | None = None) -> ChatReply
```

2026-12-09 Rust 契约补充：`ChatProvider::chat_with_required_tool(messages, tool)` 用于分类/叙事/文件夹的唯一提交工具，默认回退到 `chat(..., Some([tool]))`；OpenAI 兼容实现发送指定函数的 `tool_choice`，并为此类请求提供至少 4096 completion tokens（保留更高配置），防止 arguments 截断。Agent 仍使用普通 `chat` 的 auto tool choice 和原预算。安全诊断只增加数字 HTTP status 与白名单 reason，不记录响应正文。

### 4.5 `agent/*`（子任务 B）

```python
Risk = Literal["read", "low_write", "high_write"]

@dataclass(frozen=True, slots=True)
class ToolSpec:
    name: str; description: str; risk: str
    scopes: frozenset[str]; parameters: dict[str, Any]     # JSON Schema (object)
    handler: Callable[[Mapping[str, Any], "ToolContext"], dict[str, Any]]

@dataclass(frozen=True, slots=True)
class AgentPolicy:
    allowed_scopes: frozenset[str] = frozenset({"info:read"})
    allow_writes: bool = False
    require_confirmation: frozenset[str] = frozenset({"high_write"})
    max_steps: int = 8
    max_tool_output_chars: int = 12_000

@dataclass(frozen=True, slots=True)
class ToolContext:
    session_id: str
    actor: str = "agent"
    confirmed_tools: frozenset[str] = frozenset()

class ToolRegistry:
    def register(self, spec: ToolSpec) -> None
    def get(self, name: str) -> ToolSpec | None
    def names(self) -> tuple[str, ...]
    def invoke(self, name: str, arguments: Mapping[str, Any], *,
               context: ToolContext, policy: AgentPolicy) -> dict[str, Any]
        # 成功 {"ok": True, ...}；失败复用 {"ok": False, "error": {code,...}}

class AgentAuditStore:
    def __init__(self, database)
    def record(self, *, session_id, tool, risk, scopes, arguments, outcome,
               error_code=None, confirmed=False, actor="agent", now=None) -> None
    def list(self, *, session_id: str | None = None, limit: int = 50) -> list[dict]

class AgentEngine:
    def __init__(self, registry: ToolRegistry, *, audit: AgentAuditStore | None = None)
    def run(self, question: str, *, provider: ChatProvider | None,
            policy: AgentPolicy, session_id: str,
            system_prompt: str | None = None,
            max_steps: int | None = None) -> AgentRunResult
```

`AgentRunResult`：`status`（`answered|no_answer|max_steps|policy_denied|llm_unavailable`）、`answer`、`tool_trace`（name/arguments summary/ok/error_code）、`messages`（可审计的最终消息）、`steps`。

权限语义：工具未注册 → `tool_not_found`；scope 不在策略 → `scope_not_allowed`；`allow_writes=False` 时任何 `*_write` 风险 → `write_not_allowed`；命中确认要求且未确认 → `confirmation_required`；策略拒绝写入审计并返回给模型作为工具结果，**不抛异常**，模型不得把拒绝改写为成功。参数校验失败 → `invalid_arguments`。

### 4.6 服务层与入口（主代理）

- `InfoService.update_item(item_id, *, expected_revision, title=..., summary=..., category=..., tags=..., actor=...)`：只改白名单元数据；`items.current_revision += 1`，写 `revisions.patch_json`（`{"operation":"update_item","fields":{...},"actor":...}`），刷新 FTS/chunks 标题，返回新 Item。版本冲突 → `revision_conflict`（details `expected_revision`, `current_revision`）。
- `InfoService.search_hybrid(...)` / `ask(...)` / `rag_status()` / `update_rag_settings()` / `rebuild_vector_index()` / `vector_index_status()`。
- `ApplicationAPI` 同名方法 + `_PUBLIC_OPERATIONS`、`ipc/protocol.py` 方法表、`RemoteApplicationAPI`。
- MCP：`info_search` 增加 `mode`/`category`/`tags`；`info_ask`（scope `info:read` + `allow_ask` 显式开关）；`info_job_status`；`info_update`（scope `info:write`，需 `expected_revision`）。
- CLI：`ask`、`search --mode`、`reindex --vectors`、`rag status|settings`。

## 5. 验收（本切片）

- 离线（无网络、无模型）时：`add-text` → `process` → `ask` 返回带引用的抽取式回答；无相关证据时 `status=no_answer`，不产生编造文本。
- 混合召回在 FTS 与向量各自能命中的样例上都能返回结果；关闭/清空向量索引后结果标注 `degraded` 而不是“没有信息”。
- LLM 模式用假 ChatProvider 验证工具调用循环、引用校验、策略拒绝与审计；真实网络调用不在测试中执行。
- 写工具：`expected_revision` 不匹配返回 `revision_conflict`，不写库；MCP 默认无写权限。
- 全量 `pytest -q` 通过；既有 362 项测试不回归。

## 6. 实现落地记录（2026-11-27）

本节记录实际交付与上文契约的差异，避免后来者把计划当现状。

### 6.1 数据库（schema v3）

- 新增 `embedding_generations`、`chunk_embeddings`、`agent_audit`；v1/v2 数据库在打开时自动迁移。
- `chunk_embeddings` 以 float32 BLOB 保存已 L2 归一化向量，主键 `(chunk_id, generation)`；外键级联保证重新分块或删除条目时向量不悬空。
- `agent_audit` 只记录工具名、风险、scope、截断脱敏后的参数、结果码与确认状态。
- 任务类型新增 `embed_document`。默认本地哈希 Embedding 在写入提交后同步生成（离线、低成本）；远端 provider 通过持久化 embed 任务异步生成，失败可重试且不影响解析任务。

### 6.2 向量与召回

- `EmbeddingIndexStatus` 在契约字段外增加 `expected_chunk_count`、`pending_chunks`、`usable`、`provider_available`、`last_error`；`degraded_reason` 使用稳定取值：`mode_fts`、`vector_disabled`、`embedding_provider_unavailable`、`vector_index_unavailable`、`vector_index_incomplete`、`vector_search_error`。
- 默认 provider 为 `local_hashing`（模型名 `hashing-v2-<dims>`，默认 384 维）：词元 + CJK 单字 + CJK 二元组的特征哈希，不是语义模型；可通过 `rag configure` 切换 `openai_compatible` / `ollama`。模型修改会创建新向量代际并保留上一代用于回滚。
- `HybridHit` 额外带 `content`（完整分块文本）供问答构建上下文；外部 API/MCP 输出由各入口自行限流（MCP 只返回紧凑命中，正文通过 `info_get` 读取）。
- RRF 在**文档级**融合：同一 `document_id` 只保留一个代表块，`score = Σ 1/(k+rank)`；`channels` 报告过滤后的候选池大小。

### 6.3 回答与安全

- `AnswerService.ask` 返回 `status/mode/answer/citations/evidence/grounded/degraded/degraded_reason/model/context_chars/truncated/excluded_cloud_items/citation_warnings`。
- 抽取式回答按句切分并优先包含查询词（CJK 长问句自动使用单字/二元组匹配），每句附 `[n]`；证据不足返回 `no_answer`，不生成未出现的内容。
- LLM 模式：上下文块带 `item_id/chunk_id/locator`，要求“只依据上下文、引用编号、证据不足输出 `INSUFFICIENT_EVIDENCE`”；返回后校验引用编号，无效编号从回答中剥离并记录 `citation_warnings`；远端 provider 发送前逐条按 `cloud_policy` 过滤，`local_only` 条目被排除并计数。
- 设置中的 API Key 只保存环境变量名（`api_key_env`），任何入口都不接受 `api_key` 字段。

### 6.4 Agent

- 实际 `agent/` 包提供 `ToolSpec`/`AgentPolicy`/`ToolContext`/`ToolCallRecord`/`AgentRunResult`/`RunStatus`、`ToolRegistry`（含参数 JSON-Schema 子集校验、scope/写权限/确认、输出限流、审计）、`AgentAuditStore`、`AgentEngine`（有界工具调用循环）。
- `agent/tools.py` 把应用服务绑定为真实工具：`info_search`、`info_get`、`info_ask`、`info_job_status` 为只读；`info_capture`（low_write）与 `info_update`（high_write）仅在允许写入时注册。
- `agent/service.py` 的 `AgentService` 提供 `run(question, session_id, mode=auto|llm|deterministic, ...)`：有可用 ChatProvider 时走工具调用循环；否则执行确定性计划（`info_search` → `info_ask`），随后写入审计。`AgentRunResult` 不发出 `policy_denied`，拒绝以结构化工具结果回传给模型。
- 入口：`InfoService.agent_ask/agent_audit`、`ApplicationAPI`、IPC `agent_ask/agent_audit`、CLI `agent ask|audit`。MCP 不额外暴露 agent 循环，`info_ask` 本身受 ask/llm 能力开关约束。

### 6.5 入口与开关

- API/IPC 新方法：`update_item`、`search_hybrid`、`ask`、`agent_ask`、`agent_audit`、`rag_status`、`get_rag_settings`、`update_rag_settings`、`rebuild_vector_index`、`vector_index_status`、`index_pending_vectors`（当时登记在旧 IPC 契约，该契约已删除；当前桌面 command 见 [`desktop-contract.md`](desktop-contract.md)）。
- CLI：`search --mode`、`ask`、`agent ask`、`agent audit`、`index status|rebuild|vectors|pending`、`rag status|settings|configure`。
- MCP：`info_search`（hybrid）、`info_ask`、`info_job_status`、`info_update` 新增；策略新增 `allow_ask`、`allow_llm`，分别对应 `--allow-ask` / `--allow-llm` 与环境变量。默认无 ask、无 llm、无写权限。
- `InfoService.update_item` 在同一事务内写新修订、新规范文档（正文复制、标题刷新）与分块，保证 `documents.revision = items.current_revision` 的检索不变量；随后同步/异步更新向量。

### 6.6 未交付与后续

- 未实现：Reranker、ANN 索引、中文 RAG 自动评测集、桌面 Ask/Agent/模型设置页面与 Tauri DTO、关系/多视图、保险库。
- 真实 OpenAI 兼容/Ollama 端点未在测试中联网调用（测试通过可替换 HTTP 传输层注入假响应）；生产网络错误与超时行为需实机验收。
- 默认哈希 Embedding 适合离线演示与回归，不替代生产语义模型；评测集落地前不应以默认 provider 的召回质量对外承诺语义能力。

