# 模块：领域模型（domain）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-workspace.md`](rust-workspace.md)、[`rust-storage.md`](rust-storage.md)。**

> 代码位置：`src/infoworld/domain/`
> 相关设计：[总体设计](../information-butler-design.md) §6.3 核心逻辑模型、§6.4 一致性与生命周期、§13 安全与密码保险库；[IPC 契约](../ipc-contract.md) §5 方法白名单、§6 桌面 DTO 映射；[RAG 设计](../rag-agent-mcp-design.md) §2 数据模型、§4.1 `domain/retrieval.py`；[Agent 历史设计](../agent-history-design.md) §2 数据模型（v4 表结构落在存储层）

## 职责与边界

- 定义全部入口共享的不可变实体与值对象：`Item`、`Source`、`Asset`、`Document`、`DocumentChunk`、`Revision`、`ItemDetail`、`SearchResult`（`models.py`）。
- 定义持久化枚举与宽容解析：`InfoEnum.parse` 接受大小写/空白差异的字符串，非法值统一抛 `ValidationError`（`enums.py`）。
- 定义结构化错误层级（稳定 `code` + 结构化 `details`），供 CLI、IPC、MCP、UI 映射为机器可读响应（`errors.py`）。
- 提供零依赖校验工具：标题/标签/类别/MIME/URL 规范化，UUID/SHA-256/对象键校验，UTC 时间与 ISO-8601 往返，JSON 映射校验（`validation.py`）。
- 定义两条检索通道共享的 `SearchFilters`、`ChunkSearchHit`、`VectorHit`，并在构造期拒绝 `security_level=secret`（`retrieval.py`）。
- 不负责：SQL 与持久化、事务与索引代际、业务编排、解析与分块、错误到响应码的映射。领域包只依赖标准库和包内模块，不 import `storage/`、`services/`。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/domain/__init__.py` | 汇总导出枚举、错误、实体与校验函数；未导出 `DocumentChunk` 与 `domain/retrieval.py` 的三个值对象 |
| `src/infoworld/domain/enums.py` | `InfoEnum(StrEnum)` 基类与 6 个领域枚举（存储方式、条目类型、安全级别、云策略、来源类型、操作者） |
| `src/infoworld/domain/errors.py` | `InfoWorldError` 基类与 10 个具体错误类型，含 `to_dict()` |
| `src/infoworld/domain/models.py` | 8 个 `frozen=True, slots=True` 的实体/聚合/结果模型，构造即校验与规范化 |
| `src/infoworld/domain/retrieval.py` | 检索过滤条件与 chunk 级命中值对象；标签/类别/时间范围校验 |
| `src/infoworld/domain/validation.py` | 无依赖校验常量与函数：时间、UUID、哈希、对象键、标题、标签、类别、URL、MIME、JSON |
| `src/infoworld/domain/memory.py` | 持久记忆的固定枚举、算法版本常量、`subject_json/subject_hash` 规范化、`iwmem1.` ref、`coverage()` |

## 当前实现

### 枚举与解析

- `InfoEnum.parse(cls, value, *, field=None)`：已是该枚举实例时直接返回；字符串先 `strip().lower()` 再构造；失败抛 `ValidationError`，`details["allowed"]` 列出全部合法值。
- 枚举与取值：`StorageMode`（`inline|managed|reference`）、`ItemType`（`note|document|webpage|image|audio|video|file|other`）、`ItemFormat`（`pdf|word|excel|ppt|html|markdown|json|text|image|audio|video`）、`SecurityLevel`（`normal|private|secret`）、`CloudPolicy`（`local_only|cloud_allowed`）、`SourceKind`（`text|file|url`）、`ActorKind`（`user|rule|parser|model|agent|system`）。

### 不可变实体（`models.py`）

- 所有模型为 `@dataclass(frozen=True, slots=True)`，`__post_init__` 用 `object.__setattr__` 完成规范化；集合字段存 `tuple`，映射字段存 `MappingProxyType`。
- `Item`：默认 `primary_type=NOTE`、`security_level=NORMAL`、`cloud_policy=LOCAL_ONLY`、`current_revision=1`，时间默认 `utc_now()`；校验 UUID、标题、正 revision、`updated_at >= created_at`、类别 ≤32 字符、标签去重后 ≤12 个且每个 ≤32 字符、`format` 必须是 `ItemFormat` 成员或 `None`。
- `Source`：`uri` 必须非空（去空白）；`metadata` 经 `coerce_mapping` 变成只读副本。
- `Asset`：`managed` 必须有 `object_key`、`reference` 必须没有；`object_key` 必须形如 `ab/cd/<sha256>` 且最后一段等于 `sha256`；`size_bytes >= 0`；MIME 去参数后小写。
- `Document`：`revision >= 1`，`parser_id`/`parser_version` 非空，`content_hash` 为 64 位小写 hex，`source_locator` 可空。
- `Revision`：`patch` 为只读映射，`actor` 默认 `ActorKind.USER`。
- `DocumentChunk`：`generation >= 1`、`ordinal >= 0`、`char_end >= char_start`、内容非空、`heading` 可空。
- `ItemDetail`：聚合 `item` 与 sources/assets/documents/revisions 元组；`__getattr__` 把未知属性代理到 `item`；`latest_document` 返回 revision 最大的文档，桌面 DTO 用它取"最新 `Document.canonical_text` → `content`"（`docs/ipc-contract.md` §6，实现见 `src/infoworld/api/serialization.py`）。
- `SearchResult`：文档级命中，`score` 转 `float` 且必须有限，`primary_type` 默认 `NOTE`。

### 检索值对象（`retrieval.py`）

- `SearchFilters`：`item_type`、`category`（≤120 字符）、`tags`（去重、≤8 个、每个 ≤64 字符）、`updated_after`、`updated_before`（UTC，且后者不早于前者）、`security_level`；`security_level=SECRET` 直接抛 `ValidationError("secret items are not available to retrieval")`。提供 `is_empty()` 与 `to_dict()`。
- `ChunkSearchHit`：全文通道的 chunk 级命中，含 `content`、`snippet`、`source_locator`、`cloud_policy`、`security_level`、`bm25_rank`；`updated_at` 归一为 UTC。
- `VectorHit`：向量通道命中，字段同上但用 `similarity`。

### 持久记忆值对象（`memory.py`）

- 枚举：`MemoryEventType`（`search|ask|capture|open|update|export`）、`MemoryIntent`（9 值）、`MemorySubjectType`（11 值，其中 9 个可作为显式过滤条件）、`MemoryKind`（`preference|demand|note`）、`MemoryStatus`（`candidate|active|rejected|archived`）、`MemoryEvidenceType`（`event|message|item|user_confirmation`）、`MemoryEvidenceState`（`supported|stale|missing|quarantined`）、`MemorySnapshotKind`、`MemoryGranularity`、`MemorySnapshotState`、`MemoryAudience`、`MemoryReadMode`、`MemoryUnitState`（6 值）、`MemoryExpectation`、`MemoryCapability`（5 值）、`MemoryCompositionDimension`（9 值）、`MemoryOutboxStatus`、`MemoryBackfillStatus`、`MemoryWindowCoverage`、`MemoryCoverageState`、`MemoryFeedbackAction`（`confirm|reject|pin|unpin`）。
- 算法版本常量：`EVENT/DEMAND/COMPOSITION/COMPLETENESS/SNAPSHOT/ENTRY/SUPPRESSION/CONTEXT_ALGORITHM_VERSION`（`*-v1`），随每个派生结果持久化。
- 规范化：`canonical_json`（排序、紧凑、`allow_nan=False`）、`sha256_hex`、`normalize_subject_filters`（只接受 9 个具体元数据类型、去重排序、≤8 项、值 ≤200 字符、拒绝控制字符）、`derive_subject`（有过滤器取最具体类型作为主 subject，检索类无过滤器为 `unknown`，其余为 `global`）、`classify_intent`（确定性映射，可显式覆盖）、`entry_content_hash`（覆盖 kind/title/content/intent/subject，不含计数/证据/pin/确认）。
- `iwmem1.` ref：`encode_ref/decode_ref` 绑定 `(entry_id, revision, content_hash, algorithm_version)`，base64url 编码；结构非法/版本不支持抛 `memory_invalid_ref`。
- `coverage(state, unknown_count, stale, reasons)`：只允许稳定 code + 计数，禁止路径/query/正文。
- 领域包不依赖 SQLite；`format_utc`/`normalize_primary_type` 为小的兼容助手。

### 校验工具（`validation.py`）

- 常量：`MAX_TITLE_LENGTH=500`、`MAX_URL_LENGTH=4096`、`MAX_TAGS=12`、`MAX_TAG_LENGTH=32`、`MAX_CATEGORY_LENGTH=32`。
- 时间：`ensure_utc` 拒绝 naive 并统一转 UTC；`format_timestamp` 输出微秒精度 ISO-8601；`parse_timestamp` 在类型/格式/缺失时区错误时抛 `StorageError`。
- 标识：`coerce_uuid` 校验并小写化；`is_uuid()` 仅判形；`coerce_sha256` 要求 64 位 hex；`coerce_object_key` 要求 `^[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}$`。
- 文本：`normalize_title` 折叠空白并限长；`normalize_tags` 去 `#` 前缀、按 `casefold` 去重、限数量与长度；`normalize_category` 空串归 `None`；`normalize_format` 空值/空白归 `None`，其余经 `ItemFormat.parse` 校验并返回小写枚举值；`derive_title` 取首个非空行、去掉 Markdown 标题标记、超长截断加 `…`、全空回退 `Untitled note`。
- `normalize_http_url` 只接受 `http`/`https`，拒绝内嵌凭据、空白/控制字符、无主机、非法端口与超长 URL；`normalize_mime_type` 去掉参数并校验 `type/subtype` 形状。
- `coerce_mapping` 返回 `MappingProxyType`；`ensure_json_mapping` 额外用 `json.dumps(..., allow_nan=False)` 验证可序列化并返回普通 `dict`。

### 结构化错误（`errors.py`）

- `InfoWorldError(message, *, code=None, details=None)`：保存 `message`/`code`/`details`，`str()` 返回 `code: message`，`to_dict()` 返回 `{code, message, details}`。
- 具体类型与默认码：`ValidationError`（`validation_error`，额外带 `field`）、`InvalidUrlError`（`invalid_url`）、`InvalidQueryError`（`invalid_query`）、`ItemNotFoundError`（`item_not_found`，`details.item_id`）、`UnsupportedOperationError`（`unsupported_operation`）、`SecurityViolationError`（`security_violation`）、`ServiceClosedError`（`service_closed`）、`StorageError`（`storage_error`）、`SchemaError`（`schema_error`）、`ObjectStoreError`（`object_store_error`）。
- 持久记忆错误（均继承 `MemoryError`）：`memory_not_found`、`memory_snapshot_not_found`、`memory_invalid_ref`、`memory_cursor_expired`、`memory_scope_changed`、`memory_revision_conflict`、`memory_source_changed`、`memory_confirmation_required`、`memory_disabled`、`memory_suppressed`、`memory_action_conflict`、`memory_suppression_key_missing`；查询类非法输入复用 `ValidationError(code="memory_invalid_query")`（`src/infoworld/domain/errors.py`）。

## 不变量与安全约束

- 实体构造即校验，非法数据无法进入仓储；实例不可变，避免上游任务就地改写已提交数据。
- 所有时间必须 timezone-aware 并归一为 UTC；落库固定用 `format_timestamp`，读取统一走 `parse_timestamp`，失败按存储损坏报错。
- UUID 规范为小写字符串；领域层不限制 UUID 版本。
- `Asset` 的 `storage_mode` 与 `object_key` 必须一致，且 `object_key` 以 `sha256` 结尾，保证对象库键与内容哈希不可分离。
- 标签与类别在领域层收敛（去重 + 长度/数量上限），下游 SQL 只消费已校验值。
- `security_level=secret` 不能作为检索过滤条件；领域层不提供读取秘密的模型或方法（秘密不进入检索/RAG，见设计 §13.1）。
- 错误必须带稳定 `code` 与结构化 `details`，调用方不得解析 message 文本。
- 领域包不得反向依赖 `storage/`、`services/`、`api/`（当前仅用标准库与包内模块）。
- 记忆值对象只做规范化与哈希：`subject` 只能来自既有元数据，自由文本与模型推断不得成为稳定 subject；`coverage` 只含稳定 code 与计数。

## 已知限制

- 设计 §6.3 的 `RELATION`、`STRUCTURED_PAYLOAD`、`SAVED_VIEW`、`CLASSIFICATION` 在领域层没有对应类型；当前分类只落在 `Item.category` / `Item.tags` / `Item.format`（存储层 v2 的 `category`/`tags_json` 与 v6 的 `format` 列）。来源：`docs/information-butler-design.md` §6.3。
  - 与设计差异：关系的 `origin/confidence/status`、结构化载荷的 `schema_version`、保存视图均未实现。
- 设计 §6.3 要求 `CHUNK.locator_json` 记录页码、标题路径、音视频时间区间、OCR 区域；代码只有 `Document.source_locator` 与 `DocumentChunk.heading/char_start/char_end`。来源：`docs/information-butler-design.md` §6.3。
  - 与设计差异：没有 `locator_json`，结构化定位信息无处存放。
- 设计 §6.3 建议使用可排序 UUID（如 UUIDv7）；领域层只校验任意 UUID，服务层用 `uuid.uuid4()` 生成（`src/infoworld/services/info_service.py` 的 `_new_id`），跨条目排序依赖 `created_at`。来源：`docs/information-butler-design.md` §6.3。
  - 与设计差异：ID 不是时间有序的 UUIDv7。
- 设计 §13.2 的 `vault.db` 加密保险库、秘密条目与解锁语义没有领域模型；`SecurityLevel.SECRET` 仅表示"不得进入检索"。来源：`docs/information-butler-design.md` §13.2。
  - 与设计差异：秘密只是排除标记，没有保险库值对象。
- `domain/__init__.py` 未导出 `DocumentChunk`、`SearchFilters`、`ChunkSearchHit`、`VectorHit`；下游需从 `infoworld.domain.models`、`infoworld.domain.retrieval` 直接导入。
- 标签上限两处不一致：条目标签 ≤12 个、每个 ≤32 字符（`validation.py`），检索过滤标签 ≤8 个、每个 ≤64 字符（`retrieval.py`）；是否有意为之未验证。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_core_models.py` | 枚举大小写/空白容错与非法值报错（含 `ItemFormat`）；`normalize_format` 接受枚举/文本并拒绝未知值；`Item` 的 UUID/时区规范化与 `format` 归一，以及 naive 时间、空标题、`current_revision=0` 被拒；`Source.metadata` 为只读副本；`Asset` 的 managed/reference 与 object_key 后缀约束；`Document`/`Revision` 校验与只读 `patch`；`SearchResult` 拒绝非有限分数；时间戳往返仍为 UTC；`derive_title` 的 Markdown 标题、回退与 500 字符截断；`normalize_http_url` 接受 http(s)/IPv6/中文域名并拒绝凭据、非 http(s)、坏端口、超长与非文本输入 |
| `tests/test_storage_search.py` | 空查询、纯符号查询、>32 词与 >128 字符词元抛 `InvalidQueryError`；`tokenize_search_query`/`build_fts_match` 把 `OR`、`--`、引号等操作符当字面量 |
| `tests/test_storage_vectors.py` | `SearchFilters(category=...)` 在向量通道生效；`security_level=secret` 的条目不出现在检索结果中 |
| `tests/test_memory_foundation.py` | `domain/memory.py` 的 subject 规范化/排序去重/拒绝 free text、`derive_subject` 规则、intent 映射、`entry_content_hash` 语义、`iwmem1.` ref 往返与篡改、`coverage` 校验、`canonical_json` 确定性 |

## 变更记录

- 2026-11-28：新增 `ItemFormat` 枚举与 `Item.format`（可空、归一化小写 token），`normalize_format` 校验；涉及 `src/infoworld/domain/{enums,models,validation}.py`、`src/infoworld/domain/__init__.py`、`tests/test_core_models.py`；验证：`pytest -q tests/test_core_models.py` → 通过（见本轮总体验证记录）。
- 2026-11-27：新增 `domain/memory.py`（持久记忆枚举、算法版本、subject/ref/coverage 规范化）与 12 个 `memory_*` 稳定错误；涉及 `src/infoworld/domain/{memory.py,errors.py}`、`tests/test_memory_foundation.py`；验证：`.\.venv\Scripts\python.exe -m pytest -q tests\test_memory_foundation.py` → 30 passed。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

