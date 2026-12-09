#!/usr/bin/env node
/**
 * Resume MCP verification from a completed synthetic cloud vault.
 *
 * Real narrative generation is nondeterministic. When a later rerun exhausts
 * its retries, this tool can reuse an earlier run whose CLI and MCP pipeline
 * stages all succeeded, re-check those durable details, and execute only the
 * remaining search/entity/LLM-answer assertions. The resulting report explicitly
 * names its base report instead of pretending the two runs were one execution.
 */

import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import {
  McpClient,
  latestAttemptStages,
  safeStage,
  assert,
  writeJson,
} from "./cloud-live-check.mjs";

function argsOf(argv) {
  const args = {};
  for (let index = 0; index < argv.length; index += 2) {
    args[argv[index]?.replace(/^--/, "")] = argv[index + 1];
  }
  for (const key of ["binary", "vault", "base-report", "report"]) {
    if (!args[key]) throw new Error(`missing --${key}`);
  }
  return args;
}

async function run() {
  const args = argsOf(process.argv.slice(2));
  const binary = path.resolve(args.binary);
  const vault = path.resolve(args.vault);
  const baseReportPath = path.resolve(args["base-report"]);
  const reportPath = path.resolve(args.report);
  const stderrPath = `${reportPath}.mcp.stderr.log`;
  const base = JSON.parse(fs.readFileSync(baseReportPath, "utf8"));
  const result = {
    ok: false,
    provider: base.provider,
    cli: base.cli,
    mcp: { ...base.mcp },
    verification: {
      resumed: true,
      baseReport: path.basename(baseReportPath),
      note: "CLI and pipeline evidence comes from the named completed run; MCP details were re-read and search/entity/LLM-answer checks ran in this process.",
    },
  };
  let client = null;
  try {
    assert(base.cli?.ask?.mode === "llm", "base CLI ask was not LLM mode");
    assert(base.cli.ask.status === "answered", "base CLI LLM ask was not answered");
    assert(base.cli.folderSummaryChars > 0, "base CLI folder overview was empty");
    assert(base.cli.folderPipelineJobId, "base report has no folder pipeline job id");
    assert(base.mcp?.noteItemId, "base report has no MCP note item id");

    client = new McpClient(binary, vault, stderrPath);
    await client.initialize();
    const listed = await client.request("tools/list", {});
    const names = new Set(listed.tools.map((tool) => tool.name));
    for (const name of ["info_ask", "info_search", "info_entity_search", "info_job_details"]) {
      assert(names.has(name), `MCP tools/list omitted ${name}`);
    }
    result.mcp.toolCount = names.size;

    const settings = await client.tool("info_pipeline_settings_get", {});
    assert(settings.definitions.length === 5, "MCP settings do not declare five stages");

    const folderDetails = await client.tool("info_job_details", {
      job_id: base.cli.folderPipelineJobId,
    });
    const folderStages = latestAttemptStages(folderDetails.pipeline, "resumed folder");
    const synthesis = folderStages.find((stage) => stage.stageId === "folder_synthesis");
    assert(synthesis?.status === "succeeded", "resumed folder synthesis did not succeed");
    assert(synthesis.stageName === "文件夹语义解读", "formal stageName is missing");
    result.mcp.folderStages = folderStages.map(safeStage);

    const jobs = await client.tool("info_job_status", { item_id: base.mcp.noteItemId });
    const pipeline = jobs.jobs.find((job) => job.type === "process_pipeline");
    assert(pipeline?.status === "succeeded", "resumed MCP note pipeline did not succeed");
    const noteDetails = await client.tool("info_job_details", { job_id: pipeline.id });
    const noteStages = latestAttemptStages(noteDetails.pipeline, "resumed MCP note");
    const classification = noteStages.find((stage) => stage.stageId === "semantic_classification");
    assert(classification?.status === "succeeded", "resumed note classification did not succeed");
    result.mcp.noteStageRows = noteDetails.pipeline.stages.length;
    result.mcp.noteStages = noteStages.map(safeStage);

    const search = await client.tool("info_search", {
      query: "Aster",
      mode: "hybrid",
      limit: 5,
    });
    assert(Array.isArray(search.results) && search.results.length > 0, "MCP search found no Aster evidence");
    result.mcp.searchHits = search.results.length;

    const entities = await client.tool("info_entity_search", {
      query: "Aster",
      kind: "category",
      limit: 5,
    });
    assert(entities.kind === "category" && Array.isArray(entities.hits), "MCP entity result shape is invalid");
    result.mcp.entityHits = entities.hits.length;

    const answer = await client.tool("info_ask", {
      question: "Aster 项目如何产生延迟告警？",
      mode: "llm",
      limit: 5,
    });
    assert(answer.mode === "llm", "MCP info_ask did not use LLM mode");
    assert(answer.status === "answered", "MCP LLM info_ask was not answered");
    assert(answer.answer?.trim(), "MCP LLM answer was empty");
    assert(answer.citations?.length > 0, "MCP LLM answer had no citations");
    result.mcp.ask = {
      status: answer.status,
      mode: answer.mode,
      answerChars: [...answer.answer].length,
      citations: answer.citations.length,
    };

    await client.close();
    client = null;
    const stderr = fs.existsSync(stderrPath) ? fs.readFileSync(stderrPath, "utf8") : "";
    assert(!stderr.includes("panicked"), "MCP stderr contains a runtime panic");
    result.mcp.stderrClean = true;
    result.ok = true;
    writeJson(reportPath, result);
    console.log(JSON.stringify({
      ok: true,
      reportPath,
      folderSynthesis: synthesis.status,
      mcpAsk: answer.status,
      citations: answer.citations.length,
    }));
  } catch (error) {
    result.error = error instanceof Error ? error.message : String(error);
    writeJson(reportPath, result);
    if (client) {
      client.child.kill();
      client.stderr.end();
    }
    throw error;
  }
}

run().catch((error) => {
  console.error(`cloud-live-mcp-verify: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
