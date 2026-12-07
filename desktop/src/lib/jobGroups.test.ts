import { describe, expect, it } from "vitest";
import type { BackgroundJob } from "../bridge/types";
import {
  buildJobGroups,
  buildTypeChips,
  chipStatus,
  compareJobsByUpdatedAt,
  groupStatus,
  groupTitle,
  jobTypeChipLabel,
  jobTypeLabel,
} from "./jobGroups";

const ITEM_ID = "22222222-2222-2222-2222-222222222222";
const OTHER_ITEM_ID = "33333333-3333-3333-3333-333333333333";

function job(overrides: Partial<BackgroundJob> = {}): BackgroundJob {
  return {
    id: "job-1",
    itemId: ITEM_ID,
    itemTitle: "季度报告.docx",
    type: "parse_document",
    status: "running",
    progress: 70,
    attempts: 1,
    maxAttempts: 3,
    errorCode: null,
    errorMessage: null,
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:01.000000+00:00",
    startedAt: "2026-11-26T12:00:00.500000+00:00",
    finishedAt: null,
    nextAttemptAt: null,
    ...overrides,
  };
}

describe("compareJobsByUpdatedAt", () => {
  it("按 updatedAt 倒序，同时间按 id 倒序", () => {
    const older = job({
      id: "job-a",
      updatedAt: "2026-11-26T12:00:01.000000+00:00",
    });
    const newer = job({
      id: "job-b",
      updatedAt: "2026-11-26T12:00:02.000000+00:00",
    });
    expect([older, newer].sort(compareJobsByUpdatedAt)).toEqual([
      newer,
      older,
    ]);

    const sameTimeA = job({
      id: "job-a",
      updatedAt: "2026-11-26T12:00:03.000000+00:00",
    });
    const sameTimeB = job({
      id: "job-b",
      updatedAt: "2026-11-26T12:00:03.000000+00:00",
    });
    expect([sameTimeA, sameTimeB].sort(compareJobsByUpdatedAt)).toEqual([
      sameTimeB,
      sameTimeA,
    ]);
  });
});

describe("chipStatus", () => {
  it("failed 优先，其次进行中、已完成、已取消", () => {
    expect(chipStatus(job({ status: "failed" }))).toBe("failed");
    expect(chipStatus(job({ status: "running" }))).toBe("active");
    expect(chipStatus(job({ status: "queued" }))).toBe("active");
    expect(chipStatus(job({ status: "retry_wait" }))).toBe("active");
    expect(chipStatus(job({ status: "succeeded" }))).toBe("succeeded");
    expect(chipStatus(job({ status: "cancelled" }))).toBe("cancelled");
  });
});

describe("buildTypeChips", () => {
  it("按类型折叠计数，固定顺序优先，未知类型按字母排序", () => {
    const chips = buildTypeChips([
      job({ id: "job-1", type: "process_pipeline", status: "running" }),
      job({ id: "job-2", type: "parse_document", status: "succeeded" }),
      job({ id: "job-3", type: "parse_document", status: "failed" }),
      job({ id: "job-4", type: "embed_document", status: "succeeded" }),
      job({ id: "job-5", type: "memory_verify", status: "succeeded" }),
      job({ id: "job-6", type: "agent_turn", status: "succeeded" }),
      job({ id: "job-7", type: "", status: "succeeded" }),
    ]);

    expect(chips.map((chip) => [chip.type, chip.label, chip.count])).toEqual([
      ["parse_document", "解析", 2],
      ["embed_document", "嵌入", 1],
      ["process_pipeline", "流水线", 1],
      ["agent_turn", "agent_turn", 1],
      ["memory_verify", "记忆维护", 1],
      ["other", "其他", 1],
    ]);
  });

  it("同一类型取最高徽标状态", () => {
    const chips = buildTypeChips([
      job({ id: "job-1", type: "parse_document", status: "succeeded" }),
      job({ id: "job-2", type: "parse_document", status: "cancelled" }),
      job({ id: "job-3", type: "parse_document", status: "queued" }),
    ]);
    expect(chips).toHaveLength(1);
    // active(3) > succeeded(2) > cancelled(1)
    expect(chips[0]?.status).toBe("active");
  });

  it("空任务列表得到空徽标", () => {
    expect(buildTypeChips([])).toEqual([]);
  });
});

describe("groupStatus", () => {
  it("按 running > queued > retry_wait > failed > cancelled > succeeded 取最高状态", () => {
    expect(
      groupStatus([
        job({ id: "job-1", status: "succeeded" }),
        job({ id: "job-2", status: "failed" }),
      ]),
    ).toBe("failed");
    expect(
      groupStatus([
        job({ id: "job-1", status: "retry_wait" }),
        job({ id: "job-2", status: "failed" }),
      ]),
    ).toBe("retry_wait");
    expect(
      groupStatus([
        job({ id: "job-1", status: "queued" }),
        job({ id: "job-2", status: "retry_wait" }),
      ]),
    ).toBe("queued");
    expect(
      groupStatus([
        job({ id: "job-1", status: "running" }),
        job({ id: "job-2", status: "queued" }),
      ]),
    ).toBe("running");
    expect(
      groupStatus([
        job({ id: "job-1", status: "cancelled" }),
        job({ id: "job-2", status: "succeeded" }),
      ]),
    ).toBe("cancelled");
    expect(groupStatus([job({ status: "succeeded" })])).toBe("succeeded");
  });
});

describe("groupTitle 与类型标签", () => {
  it("优先取 itemTitle，缺失时用最新任务的类型中文名，再退回“后台任务”", () => {
    expect(
      groupTitle([
        job({ id: "job-1", itemTitle: null, type: "embed_document" }),
        job({ id: "job-2", itemTitle: "季度报告.docx" }),
      ]),
    ).toBe("季度报告.docx");
    expect(
      groupTitle([job({ id: "job-1", itemTitle: "   ", type: "memory_verify" })]),
    ).toBe("记忆维护");
    expect(groupTitle([job({ id: "job-1", itemTitle: null, type: "" })])).toBe(
      "后台任务",
    );
  });

  it("未知任务类型原样展示 type", () => {
    expect(jobTypeLabel("parse_document")).toBe("解析文档");
    expect(jobTypeLabel("analyze_folder")).toBe("目录分析");
    expect(jobTypeLabel("agent_turn")).toBe("agent_turn");
    expect(jobTypeChipLabel("analyze_folder")).toBe("目录分析");
    expect(jobTypeChipLabel("process_pipeline")).toBe("流水线");
    expect(jobTypeChipLabel("agent_turn")).toBe("agent_turn");
  });
});

describe("buildJobGroups", () => {
  it("同一 itemId 的任务聚合成一组，空 itemId 每个 job 单独成组", () => {
    const parse = job({ id: "job-parse", type: "parse_document" });
    const embed = job({ id: "job-embed", type: "embed_document" });
    const memory = job({
      id: "job-memory",
      itemId: "",
      itemTitle: null,
      type: "memory_verify",
    });
    const second = job({ id: "job-b", itemId: OTHER_ITEM_ID, itemTitle: "另一份" });

    const groups = buildJobGroups([parse, embed, memory, second]);

    expect(groups).toHaveLength(3);
    // 三组 updatedAt 相同，因此按 key 升序：item:… 先于 job:…。
    expect(groups.map((group) => group.key)).toEqual([
      `item:${ITEM_ID}`,
      `item:${OTHER_ITEM_ID}`,
      "job:job-memory",
    ]);
    const itemGroup = groups[0];
    expect(itemGroup?.itemId).toBe(ITEM_ID);
    expect(itemGroup?.jobs.map((entry) => entry.id)).toEqual([
      "job-parse",
      "job-embed",
    ]);
  });

  it("聚合进度取四舍五入均值，尝试次数取组内最大值", () => {
    const [group] = buildJobGroups([
      job({ id: "job-1", type: "parse_document", progress: 100, attempts: 1 }),
      job({
        id: "job-2",
        type: "embed_document",
        progress: 100,
        attempts: 3,
        status: "queued",
      }),
      job({
        id: "job-3",
        type: "process_pipeline",
        progress: 40,
        attempts: 2,
        maxAttempts: 5,
        updatedAt: "2026-11-26T12:00:03.000000+00:00",
      }),
    ]);

    // (100 + 100 + 40) / 3 = 80
    expect(group?.progress).toBe(80);
    expect(group?.attempts).toBe(3);
    expect(group?.maxAttempts).toBe(5);
    expect(group?.jobs.map((entry) => entry.id)).toEqual([
      "job-3",
      "job-2",
      "job-1",
    ]);
    expect(group?.updatedAt).toBe("2026-11-26T12:00:03.000000+00:00");
    expect(group?.statusLabel).toBe("进行中");
  });

  it("组状态取优先级最高的任务，即使最新任务已成功", () => {
    const [group] = buildJobGroups([
      job({
        id: "job-failed",
        status: "failed",
        errorCode: "parse_failed",
        updatedAt: "2026-11-26T12:00:01.000000+00:00",
      }),
      job({
        id: "job-succeeded",
        type: "embed_document",
        status: "succeeded",
        progress: 100,
        updatedAt: "2026-11-26T12:00:02.000000+00:00",
      }),
    ]);

    expect(group?.status).toBe("failed");
    expect(group?.statusLabel).toBe("失败");
    expect(group?.failedCount).toBe(1);
  });

  it("错误摘要取组内最新的带 errorCode 任务，并统计失败数量", () => {
    const failedJob = job({
      id: "job-1",
      status: "failed",
      errorCode: "pdf_no_text",
      errorMessage: "没有文本层",
      updatedAt: "2026-11-26T12:00:05.000000+00:00",
    });
    const failedJob2 = job({
      id: "job-2",
      type: "process_pipeline",
      status: "failed",
      errorCode: "pipeline_stage_failed",
      errorMessage: "流水线失败",
      updatedAt: "2026-11-26T12:00:04.000000+00:00",
    });
    const [group] = buildJobGroups([failedJob, failedJob2]);

    expect(group?.errorJob?.id).toBe("job-1");
    expect(group?.failedCount).toBe(2);
  });

  it("activeJobs 与 retryJobs 分别只包含可取消、可重试的任务", () => {
    const running = job({ id: "job-run", status: "running" });
    const queued = job({ id: "job-queue", status: "queued" });
    const waiting = job({ id: "job-wait", status: "retry_wait" });
    const failed = job({ id: "job-failed", status: "failed" });
    const cancelled = job({ id: "job-cancelled", status: "cancelled" });
    const done = job({ id: "job-done", status: "succeeded", progress: 100 });

    const [group] = buildJobGroups([
      running,
      queued,
      waiting,
      failed,
      cancelled,
      done,
    ]);

    // 组内按 updatedAt 倒序、同时间按 id 倒序；activeJobs 沿用该顺序。
    expect(group?.activeJobs.map((entry) => entry.id)).toEqual([
      "job-wait",
      "job-run",
      "job-queue",
    ]);
    expect(group?.activeJobs.map((entry) => entry.status)).toEqual([
      "retry_wait",
      "running",
      "queued",
    ]);
    expect(group?.retryJobs.map((entry) => entry.id)).toEqual([
      "job-failed",
      "job-cancelled",
    ]);
  });

  it("组之间按 updatedAt 倒序，同时间按 key 升序", () => {
    const older = job({
      id: "job-older",
      itemId: OTHER_ITEM_ID,
      itemTitle: "旧条目",
      updatedAt: "2026-11-26T12:00:01.000000+00:00",
    });
    const newer = job({
      id: "job-newer",
      itemId: ITEM_ID,
      updatedAt: "2026-11-26T12:00:05.000000+00:00",
    });
    const groups = buildJobGroups([older, newer]);
    expect(groups.map((group) => group.key)).toEqual([
      `item:${ITEM_ID}`,
      `item:${OTHER_ITEM_ID}`,
    ]);

    const sameTimeFirst = job({
      id: "job-a",
      itemId: ITEM_ID,
      updatedAt: "2026-11-26T12:00:09.000000+00:00",
    });
    const sameTimeSecond = job({
      id: "job-b",
      itemId: OTHER_ITEM_ID,
      itemTitle: "另一份",
      updatedAt: "2026-11-26T12:00:09.000000+00:00",
    });
    expect(
      buildJobGroups([sameTimeSecond, sameTimeFirst]).map((group) => group.key),
    ).toEqual([`item:${ITEM_ID}`, `item:${OTHER_ITEM_ID}`]);
  });

  it("每组都带类型徽标；空任务列表得到空数组", () => {
    const groups = buildJobGroups([
      job({ id: "job-1", type: "parse_document" }),
      job({ id: "job-2", type: "embed_document", status: "succeeded" }),
    ]);
    expect(groups[0]?.chips.map((chip) => chip.label)).toEqual(["解析", "嵌入"]);
    expect(buildJobGroups([])).toEqual([]);
  });
});
