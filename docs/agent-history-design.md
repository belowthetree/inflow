# Agent 历史会话设计

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-agent.md、modules/rust-core.md。

> 目标：在“新对话”旁提供“历史会话”入口；点击展开最近会话列表，选择后加载该会话的消息并继续在同一会话中提问。
> 历史保存在本地核心 SQLite（不离开本机），不进入模型上下文检索，也不进入普通条目搜索。

## 1. 交互

- Agent 头部按钮顺序：`历史会话`、`新对话`。
- 点击「历史会话」展开下拉列表（最近 30 个，按更新时间倒序）：标题（首条问题截断）、更新时间、消息数；空列表显示“还没有历史会话”。
- 点击某个会话：`agentCancel` 任何正在生成的运行，加载该会话消息到消息区，当前会话 id 切换为该会话；后续提问继续追加到该会话。
- 会话列表打开时完成一次生成，列表自动刷新；加载历史会话时隐藏“停止生成”。
- 「新对话」清空消息并生成新的会话 id；下一次提问创建新的历史记录。
- 历史加载失败显示错误与重试；不伪造空会话。
- 文案不再声称“聊天历史不保存”，改为“历史会话保存在本机核心”。

## 2. 数据模型（schema v4）

新增两张表（`storage/database.py` 的 `_SCHEMA_V4_TABLES`，`SCHEMA_VERSION = 4`；v0/v1/v2/v3 迁移路径都追加 V4；版本 3 走新的 v3→v4 分支）：

```sql
CREATE TABLE agent_sessions (
  session_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE agent_messages (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES agent_sessions(session_id) ON DELETE CASCADE,
  sequence INTEGER NOT NULL,
  role TEXT NOT NULL,             -- user | agent
  content TEXT NOT NULL,
  status TEXT,                    -- agent only: answered/no_answer/.../cancelled/llm_unavailable
  mode TEXT,
  steps INTEGER,
  citations TEXT NOT NULL DEFAULT '[]',  -- JSON array, 核心 citation 结构
  created_at TEXT NOT NULL,
  UNIQUE(session_id, sequence)
);
CREATE INDEX idx_agent_sessions_updated ON agent_sessions(updated_at DESC);
CREATE INDEX idx_agent_messages_session ON agent_messages(session_id, sequence);
```

规则：

- 标题取首条用户问题，裁剪到 60 字符；空问题不落库。
- 会话 id 必须匹配 `^[A-Za-z0-9._:-]{1,200}$`（Agent 会话 id 由前端生成 `session-<uuid>` 或核心生成 `agent-<uuid>`）。
- 用户消息在 `agent_start` 中同步写入；Agent 消息在运行完成/取消/失败时写入（失败写 `status=llm_unavailable`、空内容）。
- `citations` 使用核心现有 citation 字典（snake_case），由 Rust 转为 camelCase。
- 同一会话的消息按 `sequence` 递增；`updated_at` 每次追加后更新。
- 历史写入失败不应让已经开始的 Agent 运行崩溃：完成时的写入是 best-effort；`agent_start` 的用户消息写入失败可直接报错。
- 不实现删除/重命名本轮（后续可加）；标题重命名留待后续。

## 3. RPC 契约

### `list_agent_sessions`

```json
{"limit": 30, "offset": 0}
```

`limit` 1–100（默认 30），`offset` ≥0。返回：

```json
{
  "sessions": [
    {
      "session_id": "agent-...",
      "title": "总结周报",
      "created_at": "2026-11-27T12:00:00.000000+00:00",
      "updated_at": "2026-11-27T12:01:10.000000+00:00",
      "message_count": 4
    }
  ],
  "total": 12
}
```

按 `updated_at DESC, session_id DESC` 排序。

### `get_agent_session`

```json
{"session_id": "agent-..."}
```

返回：

```json
{
  "session_id": "agent-...",
  "title": "总结周报",
  "created_at": "...",
  "updated_at": "...",
  "messages": [
    {
      "id": "uuid",
      "role": "user",
      "content": "总结周报",
      "status": null,
      "mode": null,
      "steps": null,
      "citations": [],
      "created_at": "..."
    },
    {
      "id": "uuid",
      "role": "agent",
      "content": "根据……",
      "status": "answered",
      "mode": "llm",
      "steps": 2,
      "citations": [{ "index": 1, "item_id": "...", "document_id": "...", "chunk_id": "...", "title": "...", "source_locator": null, "snippet": "..." }],
      "created_at": "..."
    }
  ]
}
```

- 未知会话返回错误码 `agent_session_not_found`。
- 只读；不改变 `updated_at`。

## 4. Python

- `storage/database.py`：v4 迁移；测试覆盖新库、v1/v2/v3 升级。
- 新 repository（`storage/repositories.py` 或 `agent/history.py`）：
  - `ensure_session(conn, session_id, title, now)`
  - `append_message(conn, session_id, role, content, *, status, mode, steps, citations, now) -> dict`
  - `list_sessions(conn, limit, offset) -> (list[dict], total)`
  - `get_session(conn, session_id) -> dict | None`
  - 标题裁剪、citation JSON 编解码、sequence 计算在同一事务内完成。
- `InfoService`：
  - `agent_start`：校验后 `ensure_session` + 追加用户消息（在启动后台线程前）。
  - 后台 worker 完成时：best-effort 追加 Agent 消息（content=`result.answer or ""`，status/mode/steps/citations），并更新会话时间；不得覆盖/丢结果。
  - `list_agent_sessions(limit=30, offset=0)`、`get_agent_session(session_id)`。
- `ApplicationAPI`、`ipc/application.py`、`ipc/protocol.py`：两个方法白名单与参数限制。
- 测试：迁移、repository 顺序/计数/未知会话、CJK 标题裁剪、用户+Agent 落库（成功/取消/llm_unavailable）、列表排序与分页、RPC 白名单/参数、命名管道往返。

## 5. Rust

DTO（Tauri 边界 camelCase）：

```text
AgentSessionSummary { sessionId, title, createdAt, updatedAt, messageCount }
AgentSessionList { sessions: Vec<AgentSessionSummary>, total: u64 }
AgentSessionMessage { id, role, content, status: Option<String>, mode: Option<String>, steps: Option<u64>, citations: Vec<AgentCitation>, createdAt }
AgentSessionDetail { sessionId, title, createdAt, updatedAt, messages: Vec<AgentSessionMessage> }
```

命令：`list_agent_sessions(limit: Option<u32>, offset: Option<u32>)`、`get_agent_session(session_id: String)`。
- 默认 limit 30；offset 默认 0；空 session_id 本地拒绝。
- `citations` 复用 `map_agent_citation`。
- 注册命令；DTO 测试覆盖列表/详情映射、空消息、未知/缺字段错误。

## 6. React

- 类型与桥接：
  `AgentSessionSummary/AgentSessionList/AgentSessionMessage/AgentSessionDetail`；
  `listAgentSessions({limit?, offset?})`、`getAgentSession(sessionId)`。
- `MockDesktopBridge`：内存会话表；`agentStart` 保证会话+用户消息；完成时追加 Agent 消息（只追加一次）；取消时追加 `cancelled` 消息；列表按更新时间倒序；详情未知报 `not_found`。
- `AgentPanel`：
  - 头部操作区：`历史会话`（`aria-expanded`）与 `新对话`。
  - 状态：`historyOpen`、`historyState`、`sessions`、`historyError`、`loadedSessionId`。
  - 打开时加载；点击外部/Escape 关闭；列表项显示标题、时间、消息数；当前会话高亮。
  - 选择会话：取消活动运行、`getAgentSession`、映射为 `AgentMessage[]`（user/agent、citations camelCase、status/mode/steps、unavailable），设置 `sessionRef`，关闭列表。
  - 运行完成时如果列表打开则刷新；`新对话`清空并关闭列表。
  - 生成期间打开列表不阻塞；选择会话则先停止生成。
- 样式：头部操作按钮组、下拉卡片、列表行（标题省略号、时间/计数、hover/active）、空/加载/错误态。
- 测试：打开/关闭、空状态、加载列表、切换会话、继续提问复用会话 id、新对话重置、加载失败、Mock 会话持久化。

## 7. 验收

- Python：迁移、落库、列表/详情、RPC、管道；旧测试全部通过。
- Rust：DTO/命令映射。
- React：历史按钮与列表、切换会话、续聊、新对话、Mock、错误态。
- 全量：pytest、Vitest、tsc、Vite build、cargo fmt/check/test。

## 8. 实现说明

- SQLite schema v4；新库与 v1/v2/v3 升级路径都创建历史表，旧数据保留。
- `agent_start` 在启动后台线程前事务性写入会话与用户消息；会话 id 需匹配文档规则。
- 运行完成/取消/失败时先把 Agent 消息写入历史，再置 `done`，因此 `done=true` 时列表与详情已经可读；完成时落库失败只丢 Agent 行，不影响结果返回。
- `agent_ask`（非流式）不写历史；只有流式运行（UI 使用的入口）会落库。
- 历史由本机核心保存，不进入普通条目检索、向量索引或模型上下文；引用仍指向本地条目。
- Tauri 边界把 `agent_session_not_found` / `agent_run_not_found` 映射为 `not_found`，界面显示核心返回的消息。
