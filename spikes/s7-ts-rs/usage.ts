/**
 * S7 使用侧验证：只用 `generated/` 里的类型写前端代码，不再手写任何 DTO。
 *
 * 这里刻意覆盖了：
 * - 结构体字面量（camelCase 字段、`Option` → `| null`、`DateTime<Utc>` → `string`）；
 * - 每个 string enum 的全部变体；
 * - tag 枚举的 5 个变体（含没有 payload 的 unit 变体），并用 `never` 做穷尽性检查；
 * - `Option<Box<ItemNode>>` 的可空自引用；
 * - `serde_json::Value` 对应的 `JsonValue` 递归联合；
 * - `u64`/`i64` 在 JSON 里必须是 `number`（`bigint` 写法会直接编译失败）。
 *
 * 文件末尾还有两行故意写错的代码，默认注释掉；取消注释后 `tsc --noEmit` 会恰好
 * 报 2 个错误（原文见 README），证明这套类型真的在约束调用方。
 */

import type {
  AgentEvent,
  ApiError,
  CloudPolicy,
  CommandResult,
  ItemNode,
  ItemSummary,
  ItemType,
  JsonValue,
  NumericBoundary,
  SecurityLevel,
  ToolStatus,
} from "./generated/index";

// ---------------------------------------------------------------------------
// 1. 结构体：字段名由 Rust 的 `#[serde(rename_all = "camelCase")]` 决定，
//    前端不需要任何映射函数。
// ---------------------------------------------------------------------------

const summary: ItemSummary = {
  id: "item-1",
  title: "示例笔记",
  itemType: "note",
  format: "markdown",
  tags: ["alpha", "beta"],
  category: null,
  securityLevel: "normal",
  cloudPolicy: "local_only",
  createdAt: "2026-01-02T03:04:05Z",
  updatedAt: "2026-01-03T04:05:06.789Z",
  // 生成的类型是 `revision: number`（Rust `i64` + `#[ts(type = "number")]`）。
  // 如果弱化成默认的 `bigint`，这里必须写 `7n`，而 JSON.parse 永远给不出 bigint。
  revision: 7,
};

// 同一个契约的两个方向都能赋值：结构类型 + 生成的别名不会互相打架。
const summaryAgain: ItemSummary = { ...summary };
const summaries: ItemSummary[] = [summary, summaryAgain];

// ---------------------------------------------------------------------------
// 2. 每个 string enum 的全部变体。
// ---------------------------------------------------------------------------

const itemTypes: ItemType[] = [
  "note",
  "document",
  "webpage",
  "image",
  "audio",
  "video",
  "file",
  "other",
];

const securityLevels: SecurityLevel[] = ["normal", "private", "secret"];
const cloudPolicies: CloudPolicy[] = ["local_only", "redacted", "cloud"];
const toolStatuses: ToolStatus[] = ["running", "ok", "failed"];

// ---------------------------------------------------------------------------
// 3. tag 枚举：`type` 是 snake_case 判别式，payload 字段是 camelCase。
//    无 payload 的 `cancelled` 变体只剩判别式。
// ---------------------------------------------------------------------------

const events: AgentEvent[] = [
  { type: "start", runId: "run-1" },
  { type: "delta", text: "正在检索…" },
  { type: "tool", name: "search", status: "ok" },
  { type: "done", answer: "共 3 条结果" },
  { type: "cancelled" },
];

// 穷尽性检查：漏掉任何一个变体，`never` 赋值就会失败。
function renderEvent(event: AgentEvent): string {
  switch (event.type) {
    case "start":
      return `start ${event.runId}`;
    case "delta":
      return event.text;
    case "tool":
      return `${event.name} (${event.status})`;
    case "done":
      return event.answer;
    case "cancelled":
      return "cancelled";
    default: {
      const unreachable: never = event;
      return unreachable;
    }
  }
}

// ---------------------------------------------------------------------------
// 4. `Option<Box<ItemNode>>`：可空自引用，递归三层也能通过类型检查。
// ---------------------------------------------------------------------------

const rootNode: ItemNode = { item: summary, parent: null };
const childNode: ItemNode = {
  item: { ...summary, id: "item-2", revision: 8 },
  parent: rootNode,
};
const grandChildNode: ItemNode = { item: summary, parent: childNode };

// ---------------------------------------------------------------------------
// 5. `serde_json::Value` → 生成出来的递归 `JsonValue`（不是 `any`）。
//    取用它时必须自己收窄类型，这正是我们要的行为。
// ---------------------------------------------------------------------------

const details: JsonValue = {
  retryAfterSeconds: 5,
  hints: ["slow-down", "retry"],
  nested: { ok: false, at: null },
};

function readRetryAfter(value: JsonValue): number {
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    const candidate = value["retryAfterSeconds"];
    if (typeof candidate === "number") {
      return candidate;
    }
  }
  return 0;
}

const apiError: ApiError = {
  code: "validation_error",
  message: "标题不能为空",
  details,
};

// ---------------------------------------------------------------------------
// 6. 64 位整数边界：生成的四个字段都是 `number`。
// ---------------------------------------------------------------------------

const boundary: NumericBoundary = {
  totalBytes: 1_048_576,
  revision: 42,
  score: 0.98,
  sampledCount: 1_234,
};

// ---------------------------------------------------------------------------
// 7. 命令信封：`Result<T, ApiError>` 不用手写，ts-rs 生成泛型 `CommandResult<T>`，
//    判别式收窄照常工作。
// ---------------------------------------------------------------------------

const okResult: CommandResult<ItemSummary> = { status: "ok", data: summary };
const errResult: CommandResult<ItemSummary> = {
  status: "err",
  error: apiError,
};

function unwrap(result: CommandResult<ItemSummary>): ItemSummary {
  if (result.status === "ok") {
    return result.data;
  }
  throw new Error(`${result.error.code}: ${result.error.message}`);
}

// 拼成一个可见的导出，避免"没用到的变量"噪音；也顺带证明这些值可以自由流转。
export const fixtures = {
  summary,
  summaries,
  itemTypes,
  securityLevels,
  cloudPolicies,
  toolStatuses,
  events,
  rendered: events.map(renderEvent),
  nodes: [rootNode, childNode, grandChildNode],
  retryAfter: readRetryAfter(details),
  apiError,
  boundary,
  unwrapped: [okResult, errResult].map(unwrap),
};

// ===========================================================================
// 证据区：下面两行**故意写错**，当前已注释；取消注释后 `tsc --noEmit` 恰好报 2 个
// 错误（README 里贴了原始输出），说明生成的类型确实在约束调用方，而不是文档。
//
// 1) "folder" 不在 ItemType 的 8 个字面量里：
// const wrongType: ItemType = "folder";
//
// 2) tag 枚举的 delta 变体缺必填的 payload 字段 text：
// const wrongEvent: AgentEvent = { type: "delta" };
// ===========================================================================
