// Deterministic OpenAI-compatible chat server for the WebView E2E harness (T0.3).
//
// The real desktop app is driven through CDP; the classification and narrative
// pipeline stages ask a model for JSON, and those calls must be reproducible.
// This server answers by *prompt content*, never by time or randomness:
//
//   * the `semantic_classification` system prompt yields
//     `{category, tags, rationale}` derived from keywords in the untrusted title
//     and body (`classifyText`, shared with `run.mjs` so expectations and the
//     real answer cannot drift apart);
//   * the `narrative_update` system prompt yields one `submit_narratives` tool
//     call (a real OpenAI `tool_calls` entry whose `arguments` string is the
//     narrative JSON) that references exactly the item ids in the request
//     payload; the same JSON also travels as `content` only so the harness can
//     record what it observed;
//   * anything else (an Agent turn) gets a fixed JSON note.
//
// It speaks the two wire shapes the Rust clients use: a plain
// `POST /v1/chat/completions` JSON reply and the `stream: true` SSE variant
// (`data: {...}` deltas terminated by `data: [DONE]`). `GET /v1/models` and
// `GET /healthz` exist so the harness can assert that the model was actually
// used, and diagnose a malformed request without guessing.
//
// `node fake-provider.mjs --port 0` prints one JSON line with the assigned port
// and then serves until SIGINT/SIGTERM; `run.mjs` imports `startFakeProvider`
// instead and keeps everything in one process.

import { createServer } from "node:http";
import { pathToFileURL } from "node:url";

/// Keyword buckets. Order matters: the first bucket with a hit wins, so a title
/// that mixes words is still deterministic.
const BUCKETS = [
  {
    category: "工作项目",
    purposeKey: "work_project",
    keywords: ["工作", "项目", "发布", "需求", "会议", "排期"],
    tags: ["工作", "项目"],
  },
  {
    category: "学习笔记",
    purposeKey: "study_notes",
    keywords: ["学习", "课程", "笔记", "教材", "练习"],
    tags: ["学习", "笔记"],
  },
  {
    category: "生活记录",
    purposeKey: "life_log",
    keywords: ["生活", "日常", "旅行", "买菜", "清单", "周末"],
    tags: ["生活", "日常"],
  },
];

const FALLBACK = {
  category: "未分类",
  purposeKey: "misc",
  tags: ["杂项"],
};

/// Deterministic category + tags for one text.
export function classifyText(text) {
  const haystack = typeof text === "string" ? text : "";
  for (const bucket of BUCKETS) {
    if (bucket.keywords.some((keyword) => haystack.includes(keyword))) {
      return {
        category: bucket.category,
        purposeKey: bucket.purposeKey,
        tags: [...bucket.tags],
      };
    }
  }
  return { category: FALLBACK.category, purposeKey: FALLBACK.purposeKey, tags: [...FALLBACK.tags] };
}

/// The trailing JSON payload of a pipeline prompt.
///
/// Both stage prompts embed `{"untrusted_data": …}` as the last line, so the
/// first occurrence of the envelope key starts the payload.
function extractPayload(text) {
  const start = text.indexOf('{"untrusted_data"');
  if (start < 0) {
    return null;
  }
  try {
    return JSON.parse(text.slice(start));
  } catch {
    return null;
  }
}

function systemText(messages) {
  return messages
    .filter((message) => message.role === "system")
    .map((message) => (typeof message.content === "string" ? message.content : ""))
    .join("\n");
}

function lastUserText(messages) {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message.role === "user") {
      return typeof message.content === "string" ? message.content : "";
    }
  }
  return "";
}

/// The classification reply for one request.
function classificationReply(messages) {
  const payload = extractPayload(lastUserText(messages));
  const data = payload && payload.untrusted_data ? payload.untrusted_data : {};
  const title = typeof data.title === "string" ? data.title : "";
  const body = typeof data.body === "string" ? data.body : "";
  const classified = classifyText(`${title}\n${body}`);
  return {
    category: classified.category,
    tags: classified.tags,
    rationale: `${classified.category}：标题或正文命中确定性关键词。`,
  };
}

/// The narrative reply for one request.
///
/// The stage contract is strict: every referenced id must appear in the input,
/// a multi-item component needs at least two ids, and a standalone component
/// needs exactly its own target id.
function narrativeReply(messages) {
  const payload = extractPayload(lastUserText(messages));
  const data = payload && payload.untrusted_data ? payload.untrusted_data : {};
  const items = Array.isArray(data.items) ? data.items : [];
  const target = typeof data.target_item_id === "string" ? data.target_item_id : "";
  const ids = [];
  for (const item of items) {
    if (item && typeof item.item_id === "string" && !ids.includes(item.item_id)) {
      ids.push(item.item_id);
    }
  }
  const referenced = ids.length > 1 ? ids.slice(0, 12) : [target || ids[0] || target].filter(Boolean);
  if (referenced.length === 0) {
    return { narratives: [] };
  }
  const first = items.find((item) => item && item.item_id === referenced[0]) ?? items[0] ?? {};
  const category = typeof first.category === "string" && first.category.trim() ? first.category : FALLBACK.category;
  const classified = classifyText(`${first.title ?? ""}\n${first.body_excerpt ?? ""}`);
  const titles = items
    .filter((item) => item && typeof item.title === "string")
    .map((item) => item.title)
    .slice(0, 2);
  const title = titles.length > 0 ? `${category}：${titles.join(" / ")}` : category;
  return {
    narratives: [
      {
        purpose_key: referenced.length > 1 ? classified.purposeKey : `${classified.purposeKey}_single`,
        title,
        purpose: "把同一主题下分散记录的条目串起来，方便按用途回看。",
        summary: `共 ${referenced.length} 条关联信息，分类为${category}。`,
        item_ids: referenced,
      },
    ],
  };
}

/// The reply for one chat request.
///
/// The narrative stage is tool-only: its reply carries a real OpenAI
/// `submit_narratives` tool call. The same JSON text is also returned as
/// `content` so `run.mjs` can keep recording the narrative it observed without
/// a second parser; the Rust stage ignores the content and reads the call's
/// `arguments`, exactly like a real provider that emits both.
function digestReply(messages) {
  let payload = null;
  try {
    payload = JSON.parse(lastUserText(messages));
  } catch {
    payload = null;
  }
  const items =
    payload && payload.untrusted_data && Array.isArray(payload.untrusted_data.items)
      ? payload.untrusted_data.items
      : [];
  const lines = ["## E2E Subscription Briefing", ""];
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i] ?? {};
    const idx = typeof item.index === "number" ? item.index : i + 1;
    const title = typeof item.title === "string" && item.title.trim() ? item.title.trim() : `Item ${idx}`;
    lines.push(`- Covered update: ${title} [${idx}]`);
  }
  return lines.join("\n");
}

function replyFor(messages) {
  const system = systemText(messages);
  if (system.includes("semantic classification stage")) {
    return { kind: "classification", text: JSON.stringify(classificationReply(messages)) };
  }
  if (system.includes("narrative stage")) {
    const text = JSON.stringify(narrativeReply(messages));
    return {
      kind: "narrative",
      text,
      toolCalls: [
        {
          id: "call_e2e_submit_narratives",
          type: "function",
          function: { name: "submit_narratives", arguments: text },
        },
      ],
    };
  }
  if (system.includes("Markdown briefing covering the items in `untrusted_data.items`")) {
    return { kind: "other", text: digestReply(messages) };
  }
  return { kind: "other", text: JSON.stringify({ message: "e2e fake provider" }) };
}

function readBody(request) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
    request.on("error", reject);
  });
}

function json(res, status, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    "content-type": "application/json; charset=utf-8",
    "content-length": Buffer.byteLength(body),
  });
  res.end(body);
}

function sseChunk(text) {
  return `data: ${JSON.stringify({ choices: [{ delta: { content: text }, index: 0 }] })}\n\n`;
}

/// Send a streamed reply: three content deltas, a stop choice, then `[DONE]`.
function stream(res, text) {
  res.writeHead(200, {
    "content-type": "text/event-stream; charset=utf-8",
    "cache-control": "no-cache",
    connection: "keep-alive",
  });
  const size = Math.max(1, Math.ceil(text.length / 3));
  for (let offset = 0; offset < text.length; offset += size) {
    res.write(sseChunk(text.slice(offset, offset + size)));
  }
  res.write(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: "stop", index: 0 }] })}\n\n`);
  res.write("data: [DONE]\n\n");
  res.end();
}

/// Start the server on `127.0.0.1:port` (0 = an ephemeral port).
///
/// Resolves with `{ port, baseUrl, stats, close }`; `stats` records every model
/// call so the harness can prove the pipeline really asked for a classification
/// instead of falling back to the local rule-based one.
export function startFakeProvider({ port = 0 } = {}) {
  const stats = {
    requests: 0,
    classifications: [],
    narratives: [],
    other: [],
    errors: [],
  };

  const server = createServer((request, response) => {
    void (async () => {
      try {
        const url = new URL(request.url ?? "/", "http://127.0.0.1");
        if (request.method === "GET" && url.pathname === "/healthz") {
          json(response, 200, { ok: true, stats });
          return;
        }
        if (request.method === "GET" && url.pathname === "/v1/models") {
          json(response, 200, {
            object: "list",
            data: [{ id: "e2e-fake-classifier", object: "model", owned_by: "inflow-e2e" }],
          });
          return;
        }
        if (request.method !== "POST" || url.pathname !== "/v1/chat/completions") {
          json(response, 404, { error: { message: `no route for ${request.method} ${url.pathname}` } });
          return;
        }

        const raw = await readBody(request);
        let body;
        try {
          body = JSON.parse(raw);
        } catch (error) {
          stats.errors.push(`invalid request JSON: ${String(error)}`);
          json(response, 400, { error: { message: "invalid JSON body" } });
          return;
        }
        const messages = Array.isArray(body.messages) ? body.messages : [];
        const reply = replyFor(messages);
        stats.requests += 1;
        if (reply.kind === "classification") {
          stats.classifications.push(JSON.parse(reply.text));
        } else if (reply.kind === "narrative") {
          stats.narratives.push(JSON.parse(reply.text));
        } else {
          stats.other.push(reply.text);
        }

        if (body.stream === true) {
          // Only text routes are streamed; the tool-based stages always use the
          // buffered call.
          stream(response, reply.text);
          return;
        }
        json(response, 200, {
          id: `chatcmpl-e2e-${stats.requests}`,
          object: "chat.completion",
          created: 0,
          model: typeof body.model === "string" ? body.model : "e2e-fake-classifier",
          choices: [
            {
              index: 0,
              message: {
                role: "assistant",
                content: reply.text,
                ...(reply.toolCalls ? { tool_calls: reply.toolCalls } : {}),
              },
              finish_reason: reply.toolCalls ? "tool_calls" : "stop",
            },
          ],
          usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
        });
      } catch (error) {
        stats.errors.push(String(error));
        if (!response.headersSent) {
          json(response, 500, { error: { message: "fake provider failure" } });
        } else {
          response.end();
        }
      }
    })();
  });

  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, "127.0.0.1", () => {
      const address = server.address();
      const assigned = typeof address === "object" && address ? address.port : port;
      resolve({
        port: assigned,
        baseUrl: `http://127.0.0.1:${assigned}/v1`,
        stats,
        close: () =>
          new Promise((closed) => {
            server.close(() => closed());
            server.closeAllConnections?.();
          }),
      });
    });
  });
}

async function main() {
  const portArg = process.argv.indexOf("--port");
  const port = portArg >= 0 ? Number(process.argv[portArg + 1]) : 0;
  const provider = await startFakeProvider({ port });
  console.log(JSON.stringify({ port: provider.port, baseUrl: provider.baseUrl }));
  const stop = () => {
    void provider.close().then(() => process.exit(0));
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  void main();
}
