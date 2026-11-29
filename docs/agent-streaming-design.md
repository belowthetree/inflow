# Agent 流式回答设计

> **实现现状（M8，2026-11-29）：本文写于 Python 核心时期，是与当时实现对齐的设计/契约；Python 实现已删除，当前为 Rust 实现。** 对应现状见 modules/rust-agent.md、modules/desktop-ui.md。

> 目标：Agent 的模型回复逐段出现，工具调用状态可见，可中途停止。
> 不改造命名管道“一请求一响应”的传输契约，改用短轮询读取运行增量。

## 1. 交互

1. 用户发送问题：前端调用 `agent_start`，立即得到 `run_id`，插入用户消息和一条空的 Agent 流式消息。
2. 前端每 ~120ms 调用 `agent_events(run_id, cursor)`，把新的 `text` 事件追加到该消息，把 `tool` 事件显示为活动状态（如“正在检索本地信息…”）。
3. `done=true` 时用 `result` 补齐引用、步数、模式与最终状态；若累计文本为空则使用 `result.answer`。
4. 流式期间输入区显示“停止生成”；点击调用 `agent_cancel`，前端立即停止轮询，保留已收到的文本并标注“已停止生成”。
5. 新对话/卸载时停止轮询并取消未完成的运行；错误时保留已有文本并显示错误卡片，可重试。
6. 浏览器 Mock 用内存运行与定时器模拟同样的增量协议；不改动真实桥接契约。

## 2. RPC 契约

保持核心 snake_case；Rust 转 camelCase。

### `agent_start`

```json
{"question": "总结周报", "session_id": "session-1", "mode": "auto"}
```

返回：

```json
{"run_id": "run-<uuid>", "session_id": "session-1"}
```

- `question` 必填非空；`mode` 为 `auto | llm | deterministic`（默认 auto）；`session_id` 可省略，核心生成 `agent-<uuid>`。
- 立即返回，Agent 在后台线程执行；同一会话允许新运行，旧运行由前端取消/忽略。
- 运行注册表上限 32 个，完成/取消后保留 5 分钟；超限或过期返回 `agent_run_not_found`。
- 服务关闭时取消所有运行。

### `agent_events`

```json
{"run_id": "run-<uuid>", "cursor": 0}
```

返回：

```json
{
  "run_id": "run-<uuid>",
  "cursor": 3,
  "events": [
    {"type": "tool", "phase": "start", "name": "info_search"},
    {"type": "tool", "phase": "end", "name": "info_search", "ok": true},
    {"type": "text", "text": "根据检索结果……"}
  ],
  "done": false,
  "result": null
}
```

- `cursor` 是已读取事件数；调用方原样回传。事件按产生顺序返回，不重复。
- `done=true` 时 `result` 为现有 Agent 结果：

```json
{
  "session_id": "session-1",
  "mode": "llm",
  "status": "answered | no_answer | max_steps | llm_unavailable | empty_reply | cancelled",
  "answer": "最终文本或 null",
  "steps": 2,
  "citations": [ ... ],
  "tool_trace": [ ... ]
}
```

- 未知/过期 run 返回错误码 `agent_run_not_found`。
- `agent_events` 只读、短耗时（不等待模型）。

### `agent_cancel`

```json
{"run_id": "run-<uuid>"}
```

返回 `{"cancelled": true}`；运行已结束时返回 `{"cancelled": false}`。

## 3. Python

### 3.1 流式传输（`rag/http.py`、`rag/chat.py`）

- `http.post_stream(url, payload, headers, timeout, cancel)`：POST 后逐行读取响应体（SSE/NDJSON），检查取消标志，限制总字节数，沿用现有错误清洗。
- `OpenAICompatibleChat.chat_stream(messages, tools=None, on_text=None, cancel=None) -> ChatReply`：
  - 请求体 `stream: true`，`Accept: text/event-stream`；
  - 解析 `data:` 行；`choices[0].delta.content` 逐段回调；
  - `delta.tool_calls` 按 `index` 累积 id/name/arguments 片段，结束时组装为 `ToolCall`；
  - 同一请求继续携带 `x-opencode-session` 与 `User-Agent`。
- `OllamaChat.chat_stream`：请求体 `stream: true`，逐行解析 `{"message":{"content"},"done"}`，累积 `message.tool_calls`。
- 取消：读取循环检测 `cancel()`；已收到的文本通过 `ChatCancelled(partial_text)` 传出。
- 非流式 `chat()` 保持不变；测试与旧调用方不受影响。

### 3.2 引擎（`agent/engine.py`）

- `run(..., on_event=None, cancel=None)`：
  - LLM 路径优先 `chat_stream`（存在时），`on_text` → `{"type":"text","text":...}`；否则退回 `chat()` 并整段发一次 text 事件；
  - 工具调用前后发 `{"type":"tool","phase":"start|end","name","ok"}`；
  - 每步开始检查 `cancel()`；`ChatCancelled` 或取消 → `status="cancelled"`，`answer` 为已流出的文本（无则 None）；
  - 现有错误/空回复/步数上限语义不变；异常文本仍不进入 API。
- `RUN_STATUSES` 增加 `cancelled`。
- 确定性路径：先发一次 `tool` 事件，完成后把最终回答作为一个 text 事件发出。

### 3.3 服务与运行注册表

- 新模块 `agent/runs.py`（或 `services` 内部）：线程安全的运行表：
  `run_id → {events: list, done, result, cancelled: Event, thread, created_at}`；
  `append_events(run_id, events)`、`read(run_id, cursor)`、`finish(run_id, result)`、`cancel(run_id)`、`cleanup()`。
- `InfoService.start_agent_run(question, session_id=None, mode="auto", limit=8)`：
  - 与 `agent_ask` 相同的参数校验；生成 run id；后台 daemon 线程调用 `AgentService.run_stream(...)`；
  - 线程内 `on_event` 追加事件；完成时写入 result；未捕获异常结束为 `llm_unavailable`（不含异常文本）。
- `InfoService.read_agent_run(run_id, cursor)` / `cancel_agent_run(run_id)`。
- `close()` 时取消并等待运行线程短暂结束。
- `ApplicationAPI` / `ipc/application.py` / `ipc/protocol.py` 增加三个方法白名单与参数限制。
- CLI/MCP 不新增流式入口；`agent_ask` 保留。

## 4. Rust（`desktop/src-tauri`）

DTO（Tauri 边界 camelCase）：

```text
AgentStartInput { question, sessionId?, mode? }
AgentRunStarted { runId, sessionId }
AgentEvent { type, text?, phase?, name?, ok? }
AgentRunPage { runId, cursor: u64, events: Vec<AgentEvent>, done: bool, result: Option<AgentAskResult> }
AgentCancelResult { cancelled: bool }
```

命令：`agent_start(input)`、`agent_events(run_id, cursor)`、`agent_cancel(run_id)`。
- `agent_start` 用默认 IPC 超时（立即返回）；`agent_events`/`agent_cancel` 默认超时。
- 事件映射容忍缺失字段（text/tool 各自的字段可选），但拒绝未知 `type`？未知类型原样透传，前端忽略。
- `result` 复用现有 `AgentAskResult` 映射；`cancelled` 状态原样传递。

## 5. React

- 类型：`AgentStartInput/AgentRunStarted/AgentStreamEvent/AgentRunPage/AgentCancelResult`；`AgentAskResult.status` 增加 `"cancelled"`。
- `DesktopBridge`：`agentStart`、`agentEvents`、`agentCancel`；`agentAsk` 保留。
- `TauriDesktopBridge` 调同名命令；`MockDesktopBridge` 用内存 run + 定时器生成 text/tool 事件，`agentEvents` 返回派发后的增量，`agentCancel` 停止定时器。
- `AgentPanel`：
  - `streamingRef`/`runRef`/`cursorRef`；轮询循环用 `setTimeout` 串行，组件卸载或新对话时清理；
  - 流式消息字段：`streaming: boolean`、`activity?: string`；`content` 为累计文本；
  - 停止按钮在输入区发送按钮旁；点击后 `agentCancel`、停止轮询、消息标记停止；
  - 最终结果：优先累计文本，其次 `result.answer`；补齐 citations/steps/mode/status；
  - 失败：停止轮询、保留文本、错误卡片与重试。
- 样式：流式光标 `.agent-stream-cursor`（闪烁）、工具活动行 `.agent-stream-activity`、停止按钮 `.agent-stop-button`。

## 6. 验收

- Python：SSE/NDJSON 解析、工具调用累积、取消、运行注册表、RPC 轮询/取消/未知 run、线程安全与关闭清理。
- Rust：DTO/命令与超时、事件/结果映射、取消。
- React：增量渲染、工具状态、停止、完成/引用、错误重试、Mock 流式、会话隔离。
- 全量：pytest、Vitest、tsc、Vite build、cargo fmt/check/test。

## 7. 实现说明

- `agent_ask` 保留；引擎在有 `chat_stream` 的提供商上优先流式（真实 OpenAI 兼容/Ollama 会走 SSE/NDJSON），无流式能力的测试 fake 继续走 `chat()` 并整段发一次文本事件。
- 取消是协作式的：在每次 `readline()` 之前与工具执行前后检查取消标志；若提供商长时间不发送数据，`agent_cancel` 立即返回但 `done` 可能延后到 socket 超时/下一次读取。
- 运行注册表最多 32 个运行、完成/取消后保留 5 分钟；超限先淘汰最旧的已完成运行，再必要时淘汰活动运行。事件 2000 条、累计文本 100k 字符、结果 512 KiB 为内存上限。
- 未知/过期运行在 `agent_events` 与 `agent_cancel` 都返回 `agent_run_not_found`。
- 确定性计划按“每个工具 start/end 事件 + 最终回答一条 text 事件”发出，与流式 UI 的渲染路径一致。
- 前端每 ~120ms 轮询一次；停止时立即停止轮询并保留已收到的文本，最终结果到达后也不覆盖用户已看到的停止状态。
