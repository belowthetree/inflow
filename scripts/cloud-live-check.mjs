#!/usr/bin/env node
/**
 * Real-cloud CLI + MCP stdio acceptance run.
 *
 * The setup example copies non-secret provider configuration from a scratch
 * clone and creates a fresh vault containing only the synthetic fixture below.
 * This script never opens or modifies the real source vault. All model work is
 * performed by the real `infoworld process` CLI; MCP verifies settings/details,
 * captures one note, and performs an explicit LLM answer.
 *
 * The persisted report contains identifiers, statuses and counts only—not API
 * keys, source paths, item contents, prompts or model answers.
 */

import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import readline from "node:readline";
import { pathToFileURL } from "node:url";

function parseArgs(argv) {
  const result = {};
  for (let index = 0; index < argv.length; index += 2) {
    const key = argv[index];
    const value = argv[index + 1];
    if (!key?.startsWith("--") || !value) {
      throw new Error(
        "usage: node scripts/cloud-live-check.mjs --binary <infoworld> --setup <cloud_live_setup> --source-data-dir <DIR> --work-dir <NEW DIR> [--reasoning-effort <auto|low|medium|high|max>]",
      );
    }
    result[key.slice(2)] = value;
  }
  for (const key of ["binary", "setup", "source-data-dir", "work-dir"]) {
    if (!result[key]) throw new Error(`missing --${key}`);
  }
  return result;
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function writeJson(file, value) {
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function safeStage(stage) {
  return {
    stageId: stage.stageId ?? stage.stage_id,
    stageName: stage.stageName ?? stage.stage_name,
    status: stage.status,
    decision: stage.decision ?? null,
  };
}

const REQUIRED_STAGE_IDS = [
  "semantic_classification",
  "relation_build",
  "narrative_update",
  "semantic_index",
  "folder_synthesis",
];

function latestAttemptStages(pipeline, label) {
  assert(
    Array.isArray(pipeline?.stages),
    `${label} job details are missing or were truncated by the MCP output budget`,
  );
  const latest = new Map();
  for (const stage of pipeline.stages) {
    const id = stage.stageId ?? stage.stage_id;
    const previous = latest.get(id);
    if (!previous || stage.attempt > previous.attempt) latest.set(id, stage);
  }
  assert(latest.size === 5, `${label} latest attempts do not cover exactly five stages`);
  for (const id of REQUIRED_STAGE_IDS) {
    assert(latest.has(id), `${label} latest attempts omit ${id}`);
  }
  return [...latest.values()];
}

class McpClient {
  constructor(binary, vault, stderrFile) {
    this.child = spawn(
      binary,
      [
        "--data-dir",
        vault,
        "--json",
        "mcp",
        "serve",
        "--stdio",
        "--allow-write",
        "--allow-ask",
        "--allow-llm",
        "--max-output-chars",
        "200000",
      ],
      { stdio: ["pipe", "pipe", "pipe"] },
    );
    this.nextId = 1;
    this.pending = new Map();
    this.frames = [];
    this.stderr = fs.createWriteStream(stderrFile, { flags: "a" });
    this.child.stderr.pipe(this.stderr);
    this.reader = readline.createInterface({ input: this.child.stdout });
    this.reader.on("line", (line) => {
      const frame = JSON.parse(line);
      this.frames.push(frame);
      const pending = this.pending.get(frame.id);
      if (pending) {
        this.pending.delete(frame.id);
        clearTimeout(pending.timer);
        pending.resolve(frame);
      }
    });
    this.child.on("exit", (code) => {
      for (const pending of this.pending.values()) {
        clearTimeout(pending.timer);
        pending.reject(new Error(`MCP server exited before replying (code ${code})`));
      }
      this.pending.clear();
    });
  }

  async request(method, params, timeoutMs = 600_000) {
    const id = this.nextId++;
    const response = new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP request timed out: ${method}`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
    });
    this.child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    const frame = await response;
    if (frame.error) throw new Error(`MCP ${method} returned a JSON-RPC error`);
    return frame.result;
  }

  async initialize() {
    const result = await this.request("initialize", {
      protocolVersion: "2025-11-25",
      capabilities: {},
      clientInfo: { name: "infoworld-cloud-live-check", version: "1.0.0" },
    });
    this.child.stdin.write(
      `${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`,
    );
    return result;
  }

  async tool(name, args) {
    let result;
    try {
      result = await this.request("tools/call", { name, arguments: args });
    } catch (error) {
      throw new Error(`${name}: ${error instanceof Error ? error.message : String(error)}`);
    }
    assert(result.isError === false, `${name} returned isError=true`);
    const payload = result.structuredContent;
    assert(payload && typeof payload === "object", `${name} returned no structuredContent`);
    assert(payload.ok === true, `${name} failed with ${payload.error?.code ?? "unknown error"}`);
    return payload;
  }

  async close() {
    this.reader.close();
    this.child.stdin.end();
    await Promise.race([
      new Promise((resolve) => this.child.once("exit", resolve)),
      new Promise((_, reject) =>
        setTimeout(() => reject(new Error("MCP server did not exit after stdin EOF")), 15_000),
      ),
    ]);
    this.stderr.end();
    assert(this.child.exitCode === 0, `MCP server exit code was ${this.child.exitCode}`);
    assert(
      this.frames.every((frame) => frame.jsonrpc === "2.0"),
      "MCP stdout contained a non-JSON-RPC frame",
    );
  }
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const binary = path.resolve(args.binary);
  const setup = path.resolve(args.setup);
  const source = path.resolve(args["source-data-dir"]);
  const work = path.resolve(args["work-dir"]);
  const sourceClone = path.join(work, "source-clone");
  const vault = path.join(work, "vault");
  const fixture = path.join(work, "fixture", "NorthstarMetrics");
  const logs = path.join(work, "logs");
  const reportPath = path.join(work, "report.json");
  const report = { ok: false, cli: {}, mcp: {} };
  let mcp = null;

  function cleanupSourceClone() {
    const resolved = path.resolve(sourceClone);
    if (
      path.dirname(resolved) === work &&
      path.basename(resolved) === "source-clone" &&
      fs.existsSync(resolved)
    ) {
      fs.rmSync(resolved, { recursive: true, force: false });
    }
  }

  function runProcess(executable, executableArgs, label, timeout = 600_000) {
    const result = spawnSync(executable, executableArgs, {
      encoding: "utf8",
      timeout,
      maxBuffer: 32 * 1024 * 1024,
      windowsHide: true,
    });
    fs.writeFileSync(path.join(logs, `${label}.stdout.log`), result.stdout ?? "", "utf8");
    fs.writeFileSync(path.join(logs, `${label}.stderr.log`), result.stderr ?? "", "utf8");
    if (result.error) throw result.error;
    assert(result.status === 0, `${label} exited with code ${result.status}`);
    return result.stdout;
  }

  function cli(cliArgs, label, timeout) {
    const stdout = runProcess(
      binary,
      ["--data-dir", vault, "--json", ...cliArgs],
      label,
      timeout,
    );
    const payload = JSON.parse(stdout);
    assert(payload.ok === true, `${label} returned ${payload.error?.code ?? "an error"}`);
    return payload.data;
  }

  async function drainQueue(prefix, itemIds) {
    const deadline = Date.now() + 600_000;
    const manualRetries = new Map();
    let total = 0;
    let pass = 0;
    while (Date.now() < deadline) {
      pass += 1;
      const data = cli(["process"], `${prefix}-process-${pass}`);
      total += data.count;

      const jobs = [];
      for (const itemId of itemIds) {
        const page = cli([
          "jobs",
          "--item-id",
          itemId,
          "--limit",
          "20",
        ], `${prefix}-jobs-${pass}-${itemId}`);
        jobs.push(...page.jobs);
      }
      for (const job of jobs.filter((candidate) => candidate.status === "failed")) {
        const count = manualRetries.get(job.id) ?? 0;
        assert(
          ["invalid_json", "validation_error", "llm_provider_error"].includes(job.error_code) && count < 2,
          `${prefix} has an unrecoverable failed job (${job.error_code ?? "unknown"})`,
        );
        cli(["retry", job.id], `${prefix}-retry-${pass}-${job.id}`);
        manualRetries.set(job.id, count + 1);
      }
      if (jobs.length > 0 && jobs.every((job) => job.status === "succeeded")) {
        assert(total > 0, `${prefix} processed no jobs`);
        return {
          total,
          manualRetries: [...manualRetries.values()].reduce((sum, count) => sum + count, 0),
        };
      }
      const retryDelay = Math.min(
        ...jobs
          .filter((job) => job.status === "retry_wait" && job.next_attempt_at)
          .map((job) => Math.max(0, Date.parse(job.next_attempt_at) - Date.now())),
      );
      const delay = Number.isFinite(retryDelay) ? Math.min(Math.max(retryDelay, 250), 5_000) : 500;
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
    throw new Error(`${prefix} did not drain within the retry deadline`);
  }

  try {
    fs.mkdirSync(work, { recursive: false });
    fs.mkdirSync(logs, { recursive: true });
    fs.mkdirSync(path.join(fixture, "src"), { recursive: true });
    fs.mkdirSync(path.join(fixture, "docs"), { recursive: true });
    fs.writeFileSync(
      path.join(fixture, "README.md"),
      "# Northstar Metrics\n\nNorthstar 是本地优先的指标采集项目。收集器每 30 秒读取服务延迟，SQLite 保存原始样本，每日汇总任务计算 P95 并在连续三次超阈值时创建告警。docs/architecture.md 描述数据流，src/main.rs 是调度入口。\n",
      "utf8",
    );
    fs.writeFileSync(
      path.join(fixture, "src", "main.rs"),
      "fn main() { schedule_collector(30); schedule_daily_p95_rollup(); }\n",
      "utf8",
    );
    fs.writeFileSync(
      path.join(fixture, "docs", "architecture.md"),
      "# 架构\n\n采集器 → SQLite 原始样本 → 每日 P95 汇总 → 连续三次超阈值告警。\n",
      "utf8",
    );

    const setupArgs = [
      "--source-data-dir",
      source,
      "--source-clone-dir",
      sourceClone,
      "--target-data-dir",
      vault,
      "--folder",
      fixture,
    ];
    if (args["reasoning-effort"]) {
      setupArgs.push("--reasoning-effort", args["reasoning-effort"]);
    }
    const setupOutput = runProcess(setup, setupArgs, "setup");
    const prepared = JSON.parse(setupOutput.trim().split(/\r?\n/).at(-1));
    assert(prepared.ok === true, "setup did not succeed");
    cleanupSourceClone();
    report.provider = {
      providerId: prepared.providerId,
      model: prepared.model,
      pipelineModelSelected: prepared.pipelineModelSelected,
      sourceReasoningEffort: prepared.sourceReasoningEffort,
      reasoningEffort: prepared.reasoningEffort,
    };

    const cliNote = cli([
      "add-text",
      "Aster 项目通过本地事件采集与每日汇总生成延迟告警。事件先进入 SQLite， rollup 任务计算 P95，连续三次超阈值后创建告警。CLI-MCP-CLOUD-CHECK-20261209。",
      "--title",
      "CLI 云端验证笔记 Aster",
      "--cloud-policy",
      "cloud_allowed",
    ], "cli-add-text");
    report.cli.noteItemId = cliNote.item_id;
    const cliDrain = await drainQueue("cli", [prepared.folderItemId, cliNote.item_id]);
    report.cli.processedJobs = cliDrain.total;
    report.cli.manualRetries = cliDrain.manualRetries;

    const folderJobs = cli([
      "jobs",
      "--item-id",
      prepared.folderItemId,
      "--limit",
      "20",
    ], "cli-folder-jobs");
    const folderPipeline = folderJobs.jobs.find((job) => job.type === "process_pipeline");
    assert(folderPipeline, "CLI folder pipeline job is missing");
    assert(folderPipeline.status === "succeeded", "CLI folder pipeline did not succeed");
    report.cli.folderItemId = prepared.folderItemId;
    report.cli.folderPipelineJobId = folderPipeline.id;

    const folderItem = cli(["show", prepared.folderItemId], "cli-folder-show");
    const folderOverview = folderItem.folderSummary?.overview ?? folderItem.summary;
    assert(folderOverview?.trim(), "folder synthesis left an empty CLI folder overview");
    report.cli.folderSummaryChars = [...folderOverview].length;

    const rag = cli(["rag", "settings"], "cli-rag-settings");
    assert(
      rag.llm.reasoning_effort === prepared.reasoningEffort,
      "persisted reasoning_effort does not match the isolated test selection",
    );
    report.cli.reasoningEffort = rag.llm.reasoning_effort;

    const cliAnswer = cli([
      "ask",
      "Aster 项目如何生成延迟告警？",
      "--mode",
      "llm",
      "--limit",
      "5",
    ], "cli-ask");
    assert(cliAnswer.mode === "llm", "CLI ask did not use LLM mode");
    assert(cliAnswer.status === "answered", "CLI LLM ask was not answered");
    assert(cliAnswer.answer?.trim(), "CLI LLM answer was empty");
    assert(cliAnswer.citations?.length > 0, "CLI LLM answer had no evidence citations");
    report.cli.ask = {
      status: cliAnswer.status,
      mode: cliAnswer.mode,
      answerChars: [...cliAnswer.answer].length,
      citations: cliAnswer.citations?.length ?? 0,
    };

    mcp = new McpClient(binary, vault, path.join(logs, "mcp.stderr.log"));
    const initialized = await mcp.initialize();
    assert(initialized.serverInfo?.name, "MCP initialize returned no serverInfo");
    const listed = await mcp.request("tools/list", {});
    const toolNames = new Set(listed.tools.map((tool) => tool.name));
    for (const required of [
      "info_capture",
      "info_ask",
      "info_job_details",
      "info_pipeline_settings_get",
    ]) {
      assert(toolNames.has(required), `MCP did not expose authorized ${required}`);
    }
    report.mcp.toolCount = toolNames.size;

    const settings = await mcp.tool("info_pipeline_settings_get", {});
    assert(settings.definitions.length === 5, "MCP did not return five stage definitions");
    assert(
      settings.definitions.some((definition) => definition.id === "folder_synthesis"),
      "MCP definitions omit folder_synthesis",
    );

    const folderDetails = await mcp.tool("info_job_details", {
      job_id: folderPipeline.id,
    });
    const folderStages = latestAttemptStages(folderDetails.pipeline, "folder");
    const synthesis = folderStages.find((stage) => stage.stageId === "folder_synthesis");
    assert(synthesis?.status === "succeeded", "real-cloud submit_folder_analysis did not succeed");
    assert(
      synthesis.stageName === "文件夹语义解读",
      "folder_synthesis formal Chinese stageName is missing",
    );
    report.mcp.folderStages = folderStages.map(safeStage);

    const mcpNote = await mcp.tool("info_capture", {
      text: "Aster MCP 验证：本地事件进入 SQLite，每日汇总计算 P95，连续三次超阈值产生延迟告警。MCP-CLOUD-CHECK-20261209。",
      title: "MCP 云端验证笔记 Aster",
      cloud_policy: "cloud_allowed",
    });
    report.mcp.noteItemId = mcpNote.item_id;
    const mcpDrain = await drainQueue("mcp-note", [mcpNote.item_id]);
    report.mcp.processedJobs = mcpDrain.total;
    report.mcp.manualRetries = mcpDrain.manualRetries;

    const noteJobs = await mcp.tool("info_job_status", { item_id: mcpNote.item_id });
    const notePipeline = noteJobs.jobs.find((job) => job.type === "process_pipeline");
    assert(notePipeline?.status === "succeeded", "MCP-captured note pipeline did not succeed");
    const noteDetails = await mcp.tool("info_job_details", { job_id: notePipeline.id });
    const noteStages = latestAttemptStages(noteDetails.pipeline, "MCP note");
    report.mcp.noteStageRows = noteDetails.pipeline.stages.length;
    const classification = noteStages.find(
      (stage) => stage.stageId === "semantic_classification",
    );
    assert(
      classification?.status === "succeeded",
      "MCP-captured note semantic classification did not succeed",
    );
    report.mcp.noteStages = noteStages.map(safeStage);

    const search = await mcp.tool("info_search", {
      query: "Aster",
      mode: "hybrid",
      limit: 5,
    });
    assert(Array.isArray(search.results), "MCP info_search returned no results array");
    assert(search.results.length > 0, "MCP info_search returned no Aster evidence");
    report.mcp.searchHits = search.results.length;
    const entities = await mcp.tool("info_entity_search", {
      query: "Aster",
      kind: "category",
      limit: 5,
    });
    assert(entities.kind === "category" && Array.isArray(entities.hits), "MCP entity search shape is invalid");
    report.mcp.entityHits = entities.hits.length;

    const mcpAnswer = await mcp.tool("info_ask", {
      question: "Aster 项目如何产生延迟告警？",
      mode: "llm",
      limit: 5,
    });
    assert(mcpAnswer.mode === "llm", "MCP info_ask did not use LLM mode");
    assert(mcpAnswer.status === "answered", "MCP LLM info_ask was not answered");
    assert(mcpAnswer.answer?.trim(), "MCP LLM answer was empty");
    assert(mcpAnswer.citations?.length > 0, "MCP LLM answer had no evidence citations");
    report.mcp.ask = {
      status: mcpAnswer.status,
      mode: mcpAnswer.mode,
      answerChars: [...mcpAnswer.answer].length,
      citations: mcpAnswer.citations?.length ?? 0,
    };

    await mcp.close();
    mcp = null;
    report.ok = true;
    writeJson(reportPath, report);
    console.log(JSON.stringify({
      ok: true,
      reportPath,
      providerId: report.provider.providerId,
      model: report.provider.model,
      reasoningEffort: report.provider.reasoningEffort,
      folderSynthesis: synthesis.status,
      cliAsk: report.cli.ask.status,
      mcpAsk: report.mcp.ask.status,
    }));
  } catch (error) {
    report.error = error instanceof Error ? error.message : String(error);
    writeJson(reportPath, report);
    if (mcp) {
      mcp.child.kill();
      mcp.stderr.end();
    }
    throw error;
  } finally {
    cleanupSourceClone();
  }
}

const invokedDirectly =
  process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;
if (invokedDirectly) {
  main().catch((error) => {
    console.error(`cloud-live-check: ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  });
}

export { McpClient, latestAttemptStages, safeStage, assert, writeJson };
