# InfoWorld 本地核心 IPC 契约 v1

> 目的：让 Python 常驻核心、CLI 与 Tauri/Rust 桌面端使用同一传输和应用接口。  
> 范围：Windows 命名管道、JSON-RPC 2.0、短连接请求/响应。本文不涉及 MCP 协议。

## 1. 进程与生命周期

- `infoworld core serve --data-dir <DIR>` 以前台方式运行常驻核心，由桌面端或用户启动。
- 同一规范化数据目录只允许一个核心实例；第二个实例启动必须失败，不得各自运行 Worker。
- 核心启动顺序：取得单实例锁 → 初始化 ApplicationAPI → 启动 IPC 监听 → 原子写入连接文件 → 启动 Worker 调度。
- 核心停止顺序：停止接收新请求 → 停止调度并接受当前阶段完成 → 关闭 ApplicationAPI → 删除自己持有的连接文件 → 释放实例锁。
- `infoworld core status` 只查询，不隐式启动核心；`core stop` 是管理操作，必须携带有效令牌和确认参数。
- 普通 CLI 和 MCP 在连接文件存在时必须通过 IPC 复用核心；核心不可达应明确报错，不得回退为第二数据库写入者。只有连接文件不存在时才保留首轮的进程内 ApplicationAPI 模式。
- 常驻核心运行时，`infoworld process` 只报告由核心自动管理，不要求开放内部 `process_jobs` 方法。
- 桌面端可使用固定、受控的 sidecar 可执行文件启动核心，不得执行用户提供的 Shell 字符串。开发模式下可用环境变量指定核心可执行文件。

## 2. 命名与连接发现

默认管道名：

```text
\\.\pipe\infoworld-<fingerprint>
```

`fingerprint` 为规范化、解析后的绝对数据目录字符串（Windows 比较前统一大小写与分隔符）的 SHA-256 前 16 位小写十六进制。

连接文件：

```text
<data_dir>/runtime/core.json
```

内容示例：

```json
{
  "protocol_version": 1,
  "pipe_name": "\\\\.\\pipe\\infoworld-0123456789abcdef",
  "token": "<至少32字节随机值，URL安全编码>",
  "pid": 12345,
  "started_at": "2026-11-26T12:00:00.000000+00:00"
}
```

要求：

- 令牌使用密码学安全随机数生成，不得写入日志、命令行或错误详情。
- 连接文件通过临时文件 + 原子替换写入。核心启动时必须把运行目录的 Windows 文件权限显式限制为“当前用户 + SYSTEM 完全控制”，并停止继承父目录权限；无法强化时拒绝发布令牌并拒绝启动，不得把令牌写入公共共享目录。
- 客户端验证 `protocol_version`、管道名形态和令牌长度；服务端每个请求都验证令牌，使用恒定时间比较。
- 核心退出时只能删除与自己的令牌和 PID 相符的连接文件，避免误删新实例文件。
- 运行目录 ACL 强化已内置在核心启动流程；安装包 sidecar 签名仍是发布前事项，不能用“仅本机”替代请求鉴权。

## 3. 帧格式

每个连接只处理一次请求和一次响应，随后双方关闭：

```text
4 字节无符号大端长度 N + N 字节 UTF-8 JSON
```

- 单帧最大 8 MiB；长度为零、超限、读取超时、JSON 非对象均拒绝。
- 服务端应限制并发连接和读取超时，避免慢连接耗尽 Worker。
- 不使用 Python pickle、Rust 特有序列化或换行分隔 JSON。
- 大正文后续应增加分页；v1 不允许通过提升帧上限规避上下文和内存限制。

## 4. JSON-RPC 请求与响应

请求：

```json
{
  "jsonrpc": "2.0",
  "id": "01J...",
  "method": "search",
  "params": {"query": "项目", "limit": 20},
  "infoworld_token": "<token>"
}
```

成功：

```json
{
  "jsonrpc": "2.0",
  "id": "01J...",
  "result": {"query": "项目", "results": [], "count": 0}
}
```

失败：

```json
{
  "jsonrpc": "2.0",
  "id": "01J...",
  "error": {
    "code": -32000,
    "message": "application error",
    "data": {
      "code": "invalid_query",
      "message": "query must contain at least one word character",
      "details": {"field": "query"},
      "operation": "search"
    }
  }
}
```

规则：

- `jsonrpc` 必须为 `2.0`，`id` 为字符串或非布尔整数，`method` 为白名单字符串，`params` 缺省为 `{}`。
- 服务端原样回显合法 ID；解析失败时 ID 为 `null`。
- 令牌错误返回 `-32001`/`unauthorized`，不得透露正确令牌或连接文件内容。
- 方法不存在返回 `-32601`；参数错误优先保留领域稳定错误码。
- 未预期异常返回 `internal_error`，不得包含 traceback、SQL、绝对路径或环境变量。

## 5. 方法白名单

### 核心方法

| 方法 | 参数 | 结果 |
| --- | --- | --- |
| `ping` | `{}` | `{"pong": true, "protocol_version": 1}` |
| `core.status` | `{}` | 协议版本、PID、运行时间、调度状态和队列计数 |
| `core.shutdown` | `{"confirm": true}` | `{"stopping": true}`，发送响应后停止 |

### 应用方法

直接映射现有 `ApplicationAPI`，参数和结果保持蛇形命名：

- `capture_text`
- `capture_file`（桌面只允许用户通过原生拖放或文件选择器显式选中的单个绝对文件路径；Rust 侧校验路径必须是已存在的普通文件，不接受目录、通配符或从不可信文本拼接出的路径）
- `capture_url`
- `update_item`（`{"item_id", "expected_revision", "title"?, "summary"?, "category"?, "tags"?}`；只改白名单元数据，版本冲突返回 `revision_conflict` 且不写库）
- `get`
- `list`
- `list_details`
- `search`
- `search_details`
- `search_hybrid`（FTS5 + 向量 RRF 融合；参数 `query`、`limit`、`mode=hybrid|fts|vector`、`item_type`、`category`、`tags`、`updated_after`、`updated_before`、`security_level`；结果含 `hits`、`channels`、`degraded`、`degraded_reason`、`vector` 状态）
- `ask`（RAG 回答；参数 `question`、`limit`、`mode=auto|extractive|llm` 及同一套过滤器；返回 `status=answered|no_answer`、`answer`、`citations`、`evidence`、`grounded`、`degraded`）
- `agent_ask`（工具编排 Agent；参数 `question`、`limit`、`mode=auto|llm|deterministic`、`session_id`；返回 `mode`、`status`、`answer`、`citations`、`steps`、`tool_trace`）
- `agent_audit`（工具调用审计；参数 `session_id`、`limit`；返回 `entries`，参数已截断并按密钥名脱敏）
- `agent_start`（流式 Agent；参数 `question`、`session_id`?、`mode`?、`limit`?；立即返回 `{"run_id", "session_id"}`，模型工作在后台线程执行）
- `agent_events`（`{"run_id", "cursor"}`；返回 `{"run_id", "cursor", "events", "done", "result"}`；`events` 为 `{"type":"text","text"}` 或 `{"type":"tool","phase":"start|end","name","ok"}`，`done=true` 时 `result` 为现有 `agent_ask` 结果；未知/过期返回 `agent_run_not_found`）
- `agent_cancel`（`{"run_id"}`；返回 `{"cancelled": bool}`；已结束返回 false）
- `list_agent_sessions`（`{"limit"?, "offset"?}`；返回 `{"sessions": [{session_id, title, created_at, updated_at, message_count}], "total"}`，按当地时间倒序；历史由 `agent_start` 自动写入）
- `get_agent_session`（`{"session_id"}`；返回 `{session_id, title, created_at, updated_at, messages}`，消息含 `role/content/status/mode/steps/citations/created_at`；未知会话返回 `agent_session_not_found`）
- `get_job`
- `list_jobs`（每条任务附带 `item_title` / `item_type`，由核心批量补齐，桌面端一次请求即可渲染任务中心）
- `job_counts`（各状态精确计数，供标题栏徽标使用）
- `cancel_job`
- `retry_job`
- `process_jobs`（默认不从普通桌面请求开放，由核心内部调度调用）
- `index_status`（活动索引代际、分块版本与计数）
- `rebuild_index`（从全部规范文本重建分块索引；随后更新向量索引状态）
- `rag_status`（Embedding / Chat 提供方、向量代际、分块索引与降级原因）
- `get_rag_settings` / `update_rag_settings`（`{"settings": {...}}`；API Key 只保存环境变量名，绝不保存明文）
- `get_model_settings`（返回 `{"active_provider", "available", "providers": [...]}`；每个提供商含 `id/label/kind/model/enabled_models/base_url/api_key_env/api_key_configured/api_key_source/available`，不含密钥）
- `save_model_providers`（`{"settings": {"providers": [...], "active_provider": "..."}}`；校验整表后原子持久化，删除的提供商同时清除其独立密钥，返回与 `get_model_settings` 相同）
- `update_model_provider_key`（`{"settings": {"provider_id", "api_key"?, "clear_api_key"?}}`；只写密钥，返回完整模型设置）
- `list_models`（`{"settings": {provider_id?, provider?, base_url?, api_key_env?, api_key?}}`；按草稿配置只读查询提供商模型列表，不持久化；返回 `{"provider", "models"}`，草稿密钥只进入请求头）
- `test_model`（`{"settings": {provider_id?, provider?, model?, base_url?, api_key_env?, api_key?}}`；发送一次极小聊天请求验证密钥、套餐与模型；返回 `{"provider", "model", "reply"}`，失败时返回提供商的真实错误信息，密钥已脱敏）
- `rebuild_vector_index` / `vector_index_status` / `index_pending_vectors`（向量索引重建、状态与增量补齐）
- `get_parsing_settings`（OCR/ASR 引擎与路径）
- `update_parsing_settings`（`{"settings": {...}}`，部分字段合并并校验）
- `parsing_status`（当前 OCR/ASR 引擎可用性与检测详情）

`list_details` 与 `list` 参数相同，返回 `{"items": [<详情负载>...], "count", "limit", "offset"}`；`search_details` 与 `search` 参数相同，返回 `{"query", "items": [<详情负载>...], "count"}`，`items` 保持搜索排名。详情负载与 `get` 的返回结构一致，因此列表、搜索与详情共用同一 DTO，不再需要逐条 `get`。

`search_hybrid` 默认启用向量通道；向量模型不可用或索引未生成时必须返回 `degraded=true` 和稳定原因（`vector_disabled`、`embedding_provider_unavailable`、`vector_index_unavailable`、`vector_index_incomplete`、`mode_fts`），不得把"向量未生成"等同于"没有相关信息"。`ask` 在证据不足时返回 `status=no_answer`，不编造回答。

桌面端只应使用 `capture_text`、`capture_file`（仅限用户显式选中的单个绝对路径）、`capture_url`、`get`、`list_details`、`search_details`、`get_job`、`list_jobs`、`job_counts`、`cancel_job`、`retry_job`、`index_status`、`get_parsing_settings`、`update_parsing_settings`、`parsing_status`、`get_model_settings`、`save_model_providers`、`update_model_provider_key`、`list_models`、`test_model`、`get_storage_settings`、`update_storage_settings`、`agent_ask`、`agent_start`、`agent_events`、`agent_cancel`、`list_agent_sessions`、`get_agent_session` 及核心方法。传输白名单与桌面使用白名单是两个层次，未来权限升级不能默认扩大桌面能力。

## 6. 桌面 DTO 映射

Rust 桥接负责把核心蛇形字段转换成 `desktop/src/bridge/types.ts` 的驼峰字段：

- `primary_type` → `primaryType`
- `security_level` → `securityLevel`
- `current_revision` → `revision`
- `created_at` / `updated_at` → `createdAt` / `updatedAt`
- 最新 `Document.canonical_text` → `content`；无文档时使用空字符串并保留条目
- `Asset.storage_mode` → `saveMode`；无资产文本为 `inline`
- 第一个 `Source` → `source`；`uri` → `location`
- `category` / `tags` 原样映射核心的本地分类结果；未分类时为 `null` / `[]`
- `jobs` 的 `item_id` / `item_title` / `max_attempts` / `error_code` / `error_message` 映射为 `itemId` / `itemTitle` / `maxAttempts` / `errorCode` / `errorMessage`
- 文本收入的 `jobId=null`；文件收入使用核心返回的真实 `job_id`，正文在后台解析完成后才可读取。
- 文件收入的 `content` 在解析完成前为空字符串，`source.kind=file`，`saveMode=managed`；解析失败时条目、原始文件和来源仍保留，任务记录稳定错误码。
- 搜索详情按分块命中排序；同一文档的多个命中块只保留最佳一条，避免桌面列表重复。

空查询使用 `list_details`，非空查询使用 `search_details`；两者都在一次请求内返回条目及其来源、资产和文档，桌面端不再逐条 `get`。`get` 仍用于刷新单条详情和收入后的完整详情。核心内部使用批量查询组装这些负载：一个页面固定消耗常数次 SQL 查询，而不是每个条目一次。

## 7. 安全与可靠性验收

- 错误令牌、错误协议版本、未知方法、畸形帧和超长帧均被拒绝。
- 两个核心实例不能共用同一数据目录同时运行 Worker。
- 运行目录只允许当前用户与 SYSTEM 访问；其他本地账户无法读取连接文件，核心也无法在无法强化权限的目录中发布令牌。
- 收入请求返回后，后台调度可在不调用 `process_jobs` 的情况下推进任务。
- 核心停止后不再接受新连接；重新启动不重复生成已提交文档。
- 桌面端不包含固定令牌，不读取 SQLite，不直接调用 Python Repository。
- 文件收入只接受用户显式选择的单个绝对路径；目录、通配符和远程路径被拒绝。
- 测试使用临时目录和随机管道名，不连接真实用户核心，不打印令牌。
