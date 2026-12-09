import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { TaskCenter } from "./TaskCenter";
import type {
  BackgroundJob,
  JobCounts,
  JobDetails,
  NarrativeSummary,
  PipelineRunDetails,
  PipelineStageRunDetails,
} from "../bridge/types";
import { testPipelineSettingsView } from "../test/bridgeStub";

const ITEM_ID = "22222222-2222-2222-2222-222222222222";
const OTHER_ITEM_ID = "33333333-3333-3333-3333-333333333333";
const THIRD_ITEM_ID = "44444444-4444-4444-4444-444444444444";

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

const emptyCounts: JobCounts = {
  queued: 0,
  running: 1,
  retry_wait: 0,
  succeeded: 0,
  failed: 0,
  cancelled: 0,
};

const zeroCounts: JobCounts = {
  queued: 0,
  running: 0,
  retry_wait: 0,
  succeeded: 0,
  failed: 0,
  cancelled: 0,
};

function stageRun(
  overrides: Partial<PipelineStageRunDetails> = {},
): PipelineStageRunDetails {
  return {
    id: "stage-run-1",
    stageId: "semantic_classification",
    stageName: "Agent 语义分类",
    attempt: 1,
    ordinal: 10,
    status: "succeeded",
    decision: "continue",
    result: { category: "技术/数据库", tags: ["SQLite", "索引"] },
    errorCode: null,
    errorMessage: null,
    startedAt: "2026-11-26T12:00:00.100000+00:00",
    finishedAt: "2026-11-26T12:00:00.220000+00:00",
    durationMs: 120,
    ...overrides,
  };
}

function pipelineRun(
  overrides: Partial<PipelineRunDetails> = {},
): PipelineRunDetails {
  return {
    jobId: "job-1",
    itemId: ITEM_ID,
    inputRevision: 3,
    status: "failed",
    currentStage: "relation_build",
    outcome: "failed",
    settings: testPipelineSettingsView().settings,
    errorCode: "pipeline_stage_failed",
    errorMessage: "关联构建失败",
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:02.000000+00:00",
    startedAt: "2026-11-26T12:00:00.000000+00:00",
    finishedAt: "2026-11-26T12:00:02.000000+00:00",
    stages: [
      stageRun(),
      stageRun({
        id: "stage-run-2",
        stageId: "relation_build",
        stageName: "动态关联",
        ordinal: 20,
        status: "failed",
        decision: null,
        result: {},
        errorCode: "model_unavailable",
        errorMessage: "模型不可用",
        durationMs: 250,
      }),
      stageRun({
        id: "stage-run-3",
        stageId: "narrative_update",
        stageName: "叙事更新",
        ordinal: 30,
        status: "skipped",
        decision: "skip",
        result: { reason: "upstream_failed" },
        durationMs: 0,
      }),
    ],
    logs: [
      {
        id: 1,
        stageRunId: "stage-run-1",
        stageId: "semantic_classification",
        attempt: 1,
        level: "info",
        event: "stage_completed",
        message: "已识别分类",
        data: { tags: 2 },
        createdAt: "2026-11-26T12:00:00.220000+00:00",
      },
      {
        id: 2,
        stageRunId: "stage-run-2",
        stageId: "relation_build",
        attempt: 1,
        level: "error",
        event: "stage_failed",
        message: "模型不可用",
        data: { retryable: true },
        createdAt: "2026-11-26T12:00:01.000000+00:00",
      },
      {
        id: 3,
        stageRunId: null,
        stageId: null,
        attempt: 1,
        level: "warning",
        event: "run_started",
        message: "开始执行流水线",
        data: { stages: 3 },
        createdAt: "2026-11-26T12:00:00.000000+00:00",
      },
    ],
    ...overrides,
  };
}

/**
 * 任务详情夹具。
 *
 * 缺省来源是**终态**任务：详情模态窗会对进行中的任务每 1.5 秒静默重读
 * （`useJobDetailsCache`），用终态夹具才能让「读取次数」类断言不受轮询影响；
 * 需要进行中行为的用例显式传入 `queued` / `running` 来源。
 */
function jobDetails(
  overrides: Partial<JobDetails> = {},
  source: BackgroundJob = job({ status: "succeeded" }),
): JobDetails {
  return { job: source, pipeline: null, ...overrides };
}

function narrative(
  overrides: Partial<NarrativeSummary> = {},
): NarrativeSummary {
  return {
    id: "narrative-1",
    title: "季度报告与预算",
    purposeKey: "quarterly_review",
    purpose: "用于季度复盘与预算讨论。",
    summary: "叙事正文摘要不应出现在任务详情里。",
    status: "active",
    origin: "pipeline",
    algorithmVersion: 1,
    revision: 1,
    itemIds: [ITEM_ID, OTHER_ITEM_ID],
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:01.000000+00:00",
    ...overrides,
  };
}

function centerProps(
  overrides: Partial<Parameters<typeof TaskCenter>[0]> = {},
) {
  return {
    open: true,
    jobs: [job()],
    counts: emptyCounts,
    state: "ready" as const,
    error: null,
    onClose: vi.fn(),
    onRefresh: vi.fn(),
    onRetry: vi.fn().mockResolvedValue(undefined),
    onCancel: vi.fn().mockResolvedValue(undefined),
    onDelete: vi.fn().mockResolvedValue(undefined),
    onClear: vi.fn().mockResolvedValue(undefined),
    onOpenItem: vi.fn(),
    onLoadDetails: vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails()),
    onLoadNarratives: vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockResolvedValue([]),
    ...overrides,
  };
}

function renderCenter(
  overrides: Partial<Parameters<typeof TaskCenter>[0]> = {},
) {
  const props = centerProps(overrides);
  render(<TaskCenter {...props} />);
  return props;
}

/** 三个同属一个条目的解析/嵌入/流水线任务，流水线任务最新。 */
function groupedJobs() {
  const parse = job({
    id: "job-parse",
    type: "parse_document",
    status: "succeeded",
    progress: 100,
    finishedAt: "2026-11-26T12:00:01.500000+00:00",
    updatedAt: "2026-11-26T12:00:01.000000+00:00",
  });
  const embed = job({
    id: "job-embed",
    type: "embed_document",
    status: "succeeded",
    progress: 100,
    updatedAt: "2026-11-26T12:00:02.000000+00:00",
  });
  const pipeline = job({
    id: "job-pipeline",
    type: "process_pipeline",
    status: "running",
    progress: 40,
    attempts: 2,
    updatedAt: "2026-11-26T12:00:03.000000+00:00",
  });
  return { parse, embed, pipeline };
}

describe("TaskCenter", () => {
  it("同一信息的解析、嵌入与流水线任务只渲染一张聚合卡片", () => {
    const { parse, embed, pipeline } = groupedJobs();
    renderCenter({
      jobs: [parse, embed, pipeline],
      counts: { ...emptyCounts, running: 1, succeeded: 2 },
    });

    expect(screen.getAllByTestId("task-row")).toHaveLength(1);
    const card = screen.getByTestId("task-row");
    expect(within(card).getByText("季度报告.docx")).toBeInTheDocument();
    // 聚合状态优先级：运行中优先于已完成；不使用单任务的“解析中”。
    expect(within(card).getByText("进行中")).toBeInTheDocument();
    expect(within(card).queryByText("解析中")).not.toBeInTheDocument();
    // 聚合进度 = (100 + 100 + 40) / 3 = 80。
    expect(within(card).getByText("80%")).toBeInTheDocument();
    expect(within(card).getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "80",
    );
    expect(within(card).getByText("3 个任务")).toBeInTheDocument();
    expect(within(card).getByText("尝试 2/3")).toBeInTheDocument();
    const chips = within(card).getByLabelText("任务类型");
    expect(
      Array.from(chips.children).map((chip) => chip.textContent),
    ).toEqual(["解析", "嵌入", "流水线"]);
    expect(within(card).getAllByRole("button", { name: "详情" })).toHaveLength(
      1,
    );
    expect(
      within(card).queryByRole("button", { name: "重试" }),
    ).not.toBeInTheDocument();

    // 顶部与“进行中”页签都按正在运行的任务计；排队/待重试只进上方统计。
    expect(screen.getByText("1 个任务正在后台处理")).toBeInTheDocument();
    const stats = screen.getByLabelText("任务统计（按任务计）");
    expect(stats).toHaveTextContent(/进行中\s*1/);
    expect(stats).toHaveTextContent(/完成\s*2/);
    expect(
      within(screen.getByRole("tab", { name: /进行中/ })).getByText("1"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(
        "同一条目的解析、嵌入与流水线任务已合并为一张卡片；上方统计按任务计。",
      ),
    ).toBeInTheDocument();
  });

  it("进行中页签显示正在运行的任务数，不是总数或分组数", () => {
    renderCenter({
      jobs: [
        job({ id: "job-run", status: "running" }),
        job({ id: "job-queued-1", status: "queued" }),
        job({ id: "job-queued-2", status: "queued" }),
      ],
      counts: { ...zeroCounts, queued: 2, running: 1 },
    });

    expect(screen.getByText("1 个任务正在后台处理")).toBeInTheDocument();
    const activeTab = screen.getByRole("tab", { name: /进行中/ });
    expect(within(activeTab).getByText("1")).toBeInTheDocument();
    expect(within(activeTab).queryByText("3")).not.toBeInTheDocument();
    expect(screen.getByLabelText("任务统计（按任务计）")).toHaveTextContent(
      /排队\s*2/,
    );
  });

  it("进行中聚合卡片显示进度、尝试次数与批量取消按钮", () => {
    const props = renderCenter();

    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();
    const card = screen.getByTestId("task-row");
    expect(within(card).getByText("季度报告.docx")).toBeInTheDocument();
    expect(within(card).getByText("进行中")).toBeInTheDocument();
    expect(within(card).getByText("1 个任务")).toBeInTheDocument();
    expect(within(card).getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "70",
    );
    expect(within(card).getByText("尝试 1/3")).toBeInTheDocument();
    expect(within(card).getByText(/更新于/)).toBeInTheDocument();

    const cancel = within(card).getByRole("button", { name: "取消" });
    expect(cancel).toHaveAttribute("title", "取消该信息 1 个进行中任务");
    expect(
      within(card).queryByRole("button", { name: "重试" }),
    ).not.toBeInTheDocument();
    expect(props.onCancel).not.toHaveBeenCalled();
  });

  it("失败聚合卡片显示错误摘要，并可重试该任务", async () => {
    const user = userEvent.setup();
    const failed = job({
      id: "job-failed",
      status: "failed",
      progress: 70,
      attempts: 3,
      errorCode: "unsupported_format",
      errorMessage: "no parser supports this input format",
      updatedAt: "2026-11-26T12:00:02.000000+00:00",
      finishedAt: "2026-11-26T12:00:02.000000+00:00",
    });
    const props = renderCenter({
      jobs: [failed],
      counts: { ...emptyCounts, running: 0, failed: 1 },
    });

    await user.click(screen.getByRole("tab", { name: /失败/ }));

    const card = screen.getByTestId("task-row");
    expect(within(card).getByText("失败")).toBeInTheDocument();
    expect(within(card).getByText("unsupported_format")).toBeInTheDocument();
    expect(
      within(card).getByText("no parser supports this input format"),
    ).toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "取消" }),
    ).not.toBeInTheDocument();

    await user.click(within(card).getByRole("button", { name: "重试" }));
    await waitFor(() =>
      expect(props.onRetry).toHaveBeenCalledWith("job-failed"),
    );
  });

  it("错误摘要取最新失败任务，并提示其余失败任务", async () => {
    const user = userEvent.setup();
    const older = job({
      id: "job-old-failed",
      type: "parse_document",
      status: "failed",
      errorCode: "parse_failed",
      errorMessage: "解析失败",
      updatedAt: "2026-11-26T12:00:01.000000+00:00",
    });
    const newer = job({
      id: "job-new-failed",
      type: "process_pipeline",
      status: "failed",
      errorCode: "pipeline_stage_failed",
      errorMessage: "流水线失败",
      updatedAt: "2026-11-26T12:00:02.000000+00:00",
    });
    const succeeded = job({
      id: "job-done",
      type: "embed_document",
      status: "succeeded",
      progress: 100,
      updatedAt: "2026-11-26T12:00:03.000000+00:00",
    });
    renderCenter({
      jobs: [older, newer, succeeded],
      counts: { ...emptyCounts, running: 0, failed: 2, succeeded: 1 },
    });

    await user.click(screen.getByRole("tab", { name: /失败/ }));

    const card = screen.getByTestId("task-row");
    // 有一个任务失败，组状态就是失败，即使最新任务已成功。
    expect(within(card).getByText("失败")).toBeInTheDocument();
    expect(within(card).getByText("pipeline_stage_failed")).toBeInTheDocument();
    expect(within(card).getByText("流水线失败")).toBeInTheDocument();
    expect(within(card).queryByText("parse_failed")).not.toBeInTheDocument();
    expect(
      within(card).getByText("等 2 个失败任务，详情查看全部"),
    ).toBeInTheDocument();
  });

  it("三个筛选按聚合组过滤，全部时展示所有信息", async () => {
    const user = userEvent.setup();
    const running = job();
    const failed = job({
      id: "job-failed",
      itemId: OTHER_ITEM_ID,
      itemTitle: "损坏文件.pdf",
      status: "failed",
      errorCode: "pdf_no_text",
    });
    const done = job({
      id: "job-done",
      itemId: THIRD_ITEM_ID,
      itemTitle: "已完成笔记.md",
      status: "succeeded",
      progress: 100,
    });
    renderCenter({
      jobs: [running, failed, done],
      counts: { ...emptyCounts, running: 1, failed: 1, succeeded: 1 },
    });

    expect(screen.getByText("季度报告.docx")).toBeInTheDocument();
    expect(screen.queryByText("损坏文件.pdf")).not.toBeInTheDocument();
    expect(screen.queryByText("已完成笔记.md")).not.toBeInTheDocument();
    expect(
      within(screen.getByRole("tab", { name: /失败/ })).getByText("1"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /失败/ }));
    expect(screen.getByText("损坏文件.pdf")).toBeInTheDocument();
    expect(screen.queryByText("季度报告.docx")).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "全部" }));
    expect(screen.getAllByTestId("task-row")).toHaveLength(3);
    expect(screen.getByText("季度报告.docx")).toBeInTheDocument();
    expect(screen.getByText("损坏文件.pdf")).toBeInTheDocument();
    const doneHeading = screen.getByRole("heading", {
      name: "已完成笔记.md",
      level: 3,
    });
    const doneCard = doneHeading.closest("article");
    expect(doneCard).not.toBeNull();
    expect(
      within(doneCard as HTMLElement).getByText("已完成"),
    ).toBeInTheDocument();
  });

  it("空列表按筛选给出行文提示", async () => {
    const user = userEvent.setup();
    renderCenter({ jobs: [], counts: { ...zeroCounts } });

    expect(
      screen.getByText(
        "当前没有进行中的信息处理任务。拖入文件后，解析进度会显示在这里。",
      ),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /失败/ }));
    expect(screen.getByText("没有失败或已取消的任务。")).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "全部" }));
    expect(screen.getByText("还没有后台任务。")).toBeInTheDocument();
  });

  it("查看条目回传聚合卡片的 item id", async () => {
    const user = userEvent.setup();
    const props = renderCenter({ jobs: [job()] });

    await user.click(screen.getByRole("button", { name: "查看条目" }));
    expect(props.onOpenItem).toHaveBeenCalledWith(ITEM_ID);
  });

  it("不同 item 与空 itemId 的任务各自成卡", async () => {
    const user = userEvent.setup();
    const first = job({ id: "job-a-parse", status: "running" });
    const firstEmbed = job({
      id: "job-a-embed",
      type: "embed_document",
      status: "queued",
      updatedAt: "2026-11-26T12:00:00.500000+00:00",
    });
    const second = job({
      id: "job-b",
      itemId: OTHER_ITEM_ID,
      itemTitle: "另一份报告.pdf",
      type: "process_pipeline",
      status: "succeeded",
      progress: 100,
    });
    const memory = job({
      id: "job-memory",
      itemId: "",
      itemTitle: null,
      type: "memory_verify",
      status: "succeeded",
      progress: 100,
    });
    renderCenter({
      jobs: [first, firstEmbed, second, memory],
      counts: { ...emptyCounts, running: 1, queued: 1, succeeded: 2 },
    });

    await user.click(screen.getByRole("tab", { name: "全部" }));

    expect(screen.getAllByTestId("task-row")).toHaveLength(3);
    expect(
      screen.getByRole("heading", { name: "季度报告.docx", level: 3 }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "另一份报告.pdf", level: 3 }),
    ).toBeInTheDocument();
    // 无 itemTitle 时用最新任务的类型中文名做标题。
    const memoryHeading = screen.getByRole("heading", {
      name: "记忆维护",
      level: 3,
    });
    const memoryCard = memoryHeading.closest("article");
    expect(memoryCard).not.toBeNull();
    expect(
      within(memoryCard as HTMLElement).queryByRole("button", {
        name: "查看条目",
      }),
    ).not.toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "详情" })).toHaveLength(3);
    expect(screen.getAllByRole("button", { name: "查看条目" })).toHaveLength(2);
  });

  it("批量取消只取消进行中任务，批量重试只重试失败或已取消任务", async () => {
    const user = userEvent.setup();
    const onCancel = vi
      .fn<(jobId: string) => Promise<void>>()
      .mockResolvedValue(undefined);
    const onRetry = vi
      .fn<(jobId: string) => Promise<void>>()
      .mockResolvedValue(undefined);
    const running = job({
      id: "job-run",
      type: "parse_document",
      status: "running",
      updatedAt: "2026-11-26T12:00:05.000000+00:00",
    });
    const queued = job({
      id: "job-queue",
      type: "embed_document",
      status: "queued",
      updatedAt: "2026-11-26T12:00:04.000000+00:00",
    });
    const waiting = job({
      id: "job-wait",
      type: "process_pipeline",
      status: "retry_wait",
      updatedAt: "2026-11-26T12:00:03.000000+00:00",
    });
    const failed = job({
      id: "job-failed",
      type: "parse_document",
      status: "failed",
      errorCode: "parse_failed",
      updatedAt: "2026-11-26T12:00:02.000000+00:00",
    });
    const cancelled = job({
      id: "job-cancelled",
      type: "embed_document",
      status: "cancelled",
      updatedAt: "2026-11-26T12:00:01.000000+00:00",
    });
    renderCenter({
      jobs: [running, queued, waiting, failed, cancelled],
      counts: {
        ...emptyCounts,
        running: 1,
        queued: 1,
        retry_wait: 1,
        failed: 1,
        cancelled: 1,
      },
      onCancel,
      onRetry,
    });

    const card = screen.getByTestId("task-row");
    expect(within(card).getByText("进行中")).toBeInTheDocument();
    const chips = within(card).getByLabelText("任务类型");
    expect(
      Array.from(chips.children).map((chip) => chip.textContent),
    ).toEqual(["解析×2", "嵌入×2", "流水线"]);

    const cancel = within(card).getByRole("button", { name: "取消" });
    expect(cancel).toHaveAttribute("title", "取消该信息 3 个进行中任务");
    await user.click(cancel);
    await waitFor(() => expect(onCancel).toHaveBeenCalledTimes(3));
    expect(onCancel.mock.calls.map(([jobId]) => jobId)).toEqual([
      "job-run",
      "job-queue",
      "job-wait",
    ]);
    expect(onRetry).not.toHaveBeenCalled();

    const retry = within(card).getByRole("button", { name: "重试" });
    await waitFor(() => expect(retry).toBeEnabled());
    await user.click(retry);
    await waitFor(() => expect(onRetry).toHaveBeenCalledTimes(2));
    expect(onRetry.mock.calls.map(([jobId]) => jobId)).toEqual([
      "job-failed",
      "job-cancelled",
    ]);
  });

  it("详情模态窗默认加载最新任务的流水线阶段与日志", async () => {
    const user = userEvent.setup();
    const { parse, embed, pipeline } = groupedJobs();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(
        jobDetails({ pipeline: pipelineRun({ jobId: pipeline.id }) }, pipeline),
      );
    const props = renderCenter({
      jobs: [parse, embed, pipeline],
      counts: { ...emptyCounts, running: 1, succeeded: 2 },
      onLoadDetails,
    });

    await user.click(screen.getByRole("button", { name: "详情" }));
    const dialog = await screen.findByRole("dialog", {
      name: /任务详情 · 季度报告.docx/,
    });
    expect(onLoadDetails).toHaveBeenCalledTimes(1);
    expect(onLoadDetails).toHaveBeenCalledWith("job-pipeline");
    expect(props.onRetry).not.toHaveBeenCalled();
    expect(props.onCancel).not.toHaveBeenCalled();
    expect(
      within(dialog).getByRole("button", { name: "关闭任务详情" }),
    ).toHaveFocus();

    const nav = within(dialog).getByRole("navigation", {
      name: "该信息的全部任务",
    });
    const jobButtons = within(nav).getAllByRole("button");
    expect(jobButtons).toHaveLength(3);
    expect(jobButtons[0]).toHaveTextContent("流水线处理");
    expect(jobButtons[0]).toHaveAttribute("aria-pressed", "true");
    expect(jobButtons[1]).toHaveTextContent("嵌入文档");
    expect(jobButtons[2]).toHaveTextContent("解析文档");

    const panel = await screen.findByTestId("job-details");
    expect(within(panel).getByText("pipeline_stage_failed")).toBeInTheDocument();
    // 阶段标题使用核心投影的正式中文名，内部 id 不进入界面。
    expect(
      within(panel).getByText("阶段 10 · Agent 语义分类"),
    ).toBeInTheDocument();
    expect(within(panel).getByText("阶段 20 · 动态关联")).toBeInTheDocument();
    expect(within(panel).getByText("阶段 30 · 叙事更新")).toBeInTheDocument();
    expect(
      screen.queryByText(/阶段 \d+ · semantic_classification/),
    ).not.toBeInTheDocument();
    // 任务类型与当前工序同样使用中文名。
    expect(within(panel).getByText("流水线处理")).toBeInTheDocument();
    expect(within(panel).getByText("动态关联")).toBeInTheDocument();
    expect(within(panel).getByText("continue")).toBeInTheDocument();
    expect(within(panel).getByText("250 ms")).toBeInTheDocument();
    expect(within(panel).getAllByText("rev 3")).toHaveLength(4);

    // 结果 JSON、阶段错误与日志都来自 getJobDetails，不伪造。
    expect(panel).toHaveTextContent("技术/数据库");
    expect(panel).toHaveTextContent('"tags"');
    expect(within(panel).getByText("model_unavailable")).toBeInTheDocument();
    expect(within(panel).getAllByText("模型不可用").length).toBeGreaterThan(0);
    expect(within(panel).getByText("stage_completed")).toBeInTheDocument();
    expect(within(panel).getByText("已识别分类")).toBeInTheDocument();
    expect(within(panel).getByText("run_started")).toBeInTheDocument();
    expect(within(panel).getByText("开始执行流水线")).toBeInTheDocument();
    expect(panel).toHaveTextContent('"retryable": true');
    expect(panel).toHaveTextContent('"stages": 3');
  });

  it("当前工序找不到阶段行时回退为未命名工序，不显示内部 id", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(
        jobDetails({
          job: job({ type: "process_pipeline", status: "failed" }),
          pipeline: pipelineRun({
            currentStage: "legacy_stage",
            stages: [stageRun()],
            logs: [],
          }),
        }),
      );
    renderCenter({ onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    const panel = await screen.findByTestId("job-details");

    expect(within(panel).getByText("未命名工序")).toBeInTheDocument();
    expect(panel).not.toHaveTextContent("legacy_stage");
  });

  it("文件夹工序显示正式中文名，没有当前工序时显示破折号", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(
        jobDetails({
          job: job({ type: "process_pipeline", status: "succeeded" }),
          pipeline: pipelineRun({
            currentStage: null,
            outcome: "succeeded",
            stages: [
              stageRun({
                stageId: "folder_synthesis",
                stageName: "文件夹语义解读",
                ordinal: 50,
              }),
            ],
            logs: [],
          }),
        }),
      );
    renderCenter({ onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    const panel = await screen.findByTestId("job-details");

    expect(
      within(panel).getByText("阶段 50 · 文件夹语义解读"),
    ).toBeInTheDocument();
    const currentStage = within(panel).getByText("当前工序");
    expect(currentStage.nextElementSibling).toHaveTextContent("—");
    expect(
      screen.queryByText(/阶段 \d+ · folder_synthesis/),
    ).not.toBeInTheDocument();
  });

  it("切换任务加载对应详情，已缓存的任务不重复请求", async () => {
    const user = userEvent.setup();
    const parse = job({
      id: "job-parse",
      type: "parse_document",
      status: "succeeded",
      progress: 100,
      updatedAt: "2026-11-26T12:00:01.000000+00:00",
    });
    const pipeline = job({
      id: "job-pipeline",
      type: "process_pipeline",
      status: "succeeded",
      progress: 100,
      updatedAt: "2026-11-26T12:00:02.000000+00:00",
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockImplementation(async (jobId) => {
        const source = jobId === "job-pipeline" ? pipeline : parse;
        const stageId =
          jobId === "job-pipeline" ? "pipeline-stage" : "parse-stage";
        const stageName =
          jobId === "job-pipeline" ? "流水线工序" : "解析工序";
        return jobDetails({
          job: source,
          pipeline: pipelineRun({
            jobId,
            stages: [stageRun({ id: `stage-${jobId}`, stageId, stageName })],
            logs: [],
          }),
        });
      });
    renderCenter({
      jobs: [parse, pipeline],
      counts: { ...emptyCounts, running: 0, succeeded: 2 },
      onLoadDetails,
    });

    await user.click(screen.getByRole("tab", { name: "全部" }));
    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("阶段 10 · 流水线工序"),
    ).toBeInTheDocument();

    const dialog = screen.getByRole("dialog", { name: /任务详情/ });
    await user.click(
      within(dialog).getByRole("button", { name: /解析文档/ }),
    );
    expect(await screen.findByText("阶段 10 · 解析工序")).toBeInTheDocument();
    expect(
      screen.queryByText("阶段 10 · 流水线工序"),
    ).not.toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenLastCalledWith("job-parse");
    expect(onLoadDetails).toHaveBeenCalledTimes(2);

    await user.click(
      within(dialog).getByRole("button", { name: /流水线处理/ }),
    );
    expect(
      await screen.findByText("阶段 10 · 流水线工序"),
    ).toBeInTheDocument();
    expect(screen.queryByText("阶段 10 · 解析工序")).not.toBeInTheDocument();
    // 命中缓存，不再请求。
    expect(onLoadDetails).toHaveBeenCalledTimes(2);
    expect(
      within(dialog).getByRole("button", { name: /解析文档/ }),
    ).toHaveAttribute("aria-pressed", "false");
    expect(
      within(dialog).getByRole("button", { name: /流水线处理/ }),
    ).toHaveAttribute("aria-pressed", "true");
  });

  it("非流水线任务在模态窗中如实说明 pipeline 为 null", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails());
    renderCenter({ onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("该任务不是流水线任务，没有工序记录。"),
    ).toBeInTheDocument();
    expect(screen.queryByText("流水线运行")).not.toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledWith("job-1");
  });

  it("排队中的流水线任务详情说明工序记录会在开始后出现", async () => {
    const user = userEvent.setup();
    const queued = job({
      id: "job-pipeline",
      type: "process_pipeline",
      status: "queued",
      progress: 0,
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({}, queued));
    renderCenter({
      jobs: [queued],
      counts: { ...zeroCounts, queued: 1 },
      onLoadDetails,
    });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("流水线任务尚未开始，工序记录会在开始后出现。"),
    ).toBeInTheDocument();
    // 不能把排队中的流水线任务误判成“不是流水线任务”。
    expect(
      screen.queryByText("该任务不是流水线任务，没有工序记录。"),
    ).not.toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledWith("job-pipeline");
  });

  it("运行中的流水线任务详情说明工序记录会在完成后出现", async () => {
    const user = userEvent.setup();
    const running = job({
      id: "job-pipeline",
      type: "process_pipeline",
      status: "running",
      progress: 40,
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({}, running));
    renderCenter({ jobs: [running], onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("流水线任务正在运行，工序记录会在完成后出现。"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText("该任务不是流水线任务，没有工序记录。"),
    ).not.toBeInTheDocument();
  });

  it("已结束的流水线任务没有工序记录时仍如实说明", async () => {
    const user = userEvent.setup();
    const succeeded = job({
      id: "job-pipeline",
      type: "process_pipeline",
      status: "succeeded",
      progress: 100,
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({}, succeeded));
    renderCenter({
      jobs: [succeeded],
      counts: { ...zeroCounts, succeeded: 1 },
      onLoadDetails,
    });

    await user.click(screen.getByRole("tab", { name: "全部" }));
    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("该任务不是流水线任务，没有工序记录。"),
    ).toBeInTheDocument();
  });

  it("详情读取失败显示错误，并可重试当前任务", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockRejectedValueOnce(new Error("核心读取任务详情失败"))
      .mockResolvedValueOnce(jobDetails({ pipeline: pipelineRun() }));
    renderCenter({ onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("核心读取任务详情失败"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "重试读取" }));
    expect(await screen.findByText("流水线运行")).toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledTimes(2);
    expect(onLoadDetails).toHaveBeenLastCalledWith("job-1");
  });

  it("Escape 先关闭详情模态窗，再次 Escape 才关闭任务中心", async () => {
    const user = userEvent.setup();
    const props = renderCenter();

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByRole("dialog", { name: /任务详情/ }),
    ).toBeInTheDocument();

    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("dialog", { name: /任务详情/ }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();
    expect(props.onClose).not.toHaveBeenCalled();
    // 关闭后焦点回到卡片的“详情”按钮。
    expect(screen.getByRole("button", { name: "详情" })).toHaveFocus();

    await user.keyboard("{Escape}");
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  it("点击模态窗遮罩只关闭模态窗，任务中心遮罩关闭整个中心", async () => {
    const user = userEvent.setup();
    const props = centerProps();
    const { container } = render(<TaskCenter {...props} />);

    await user.click(screen.getByRole("button", { name: "详情" }));
    const dialog = await screen.findByRole("dialog", { name: /任务详情/ });
    await user.click(within(dialog).getByText(/任务详情 ·/));
    expect(screen.getByRole("dialog", { name: /任务详情/ })).toBeInTheDocument();

    await user.click(screen.getByTestId("task-details-backdrop"));
    expect(
      screen.queryByRole("dialog", { name: /任务详情/ }),
    ).not.toBeInTheDocument();
    expect(props.onClose).not.toHaveBeenCalled();

    const backdrop = container.querySelector<HTMLElement>(
      ".task-center-backdrop",
    );
    expect(backdrop).not.toBeNull();
    await user.click(backdrop as HTMLElement);
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  it("任务列表轮询刷新不清掉模态窗与已加载详情", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({ pipeline: pipelineRun() }));
    const props = centerProps({ onLoadDetails });
    const { rerender } = render(<TaskCenter {...props} />);

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("阶段 10 · Agent 语义分类"),
    ).toBeInTheDocument();

    rerender(<TaskCenter {...props} jobs={[job({ progress: 88 })]} />);

    expect(screen.getByRole("dialog", { name: /任务详情/ })).toBeInTheDocument();
    expect(
      screen.getByText("阶段 10 · Agent 语义分类"),
    ).toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledTimes(1);
  });

  it("组从任务列表消失时关闭详情模态窗", async () => {
    const user = userEvent.setup();
    const props = centerProps();
    const { rerender } = render(<TaskCenter {...props} />);

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByRole("dialog", { name: /任务详情/ }),
    ).toBeInTheDocument();

    rerender(<TaskCenter {...props} jobs={[]} />);

    expect(
      screen.queryByRole("dialog", { name: /任务详情/ }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();
  });

  it("详情模态窗展示该条目的全部叙事摘要，不渲染正文", async () => {
    const user = userEvent.setup();
    let resolveNarratives!: (list: NarrativeSummary[]) => void;
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockImplementation(
        () =>
          new Promise<NarrativeSummary[]>((resolve) => {
            resolveNarratives = resolve;
          }),
      );
    renderCenter({ onLoadNarratives });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("正在读取该条目的叙事…"),
    ).toBeInTheDocument();
    expect(onLoadNarratives).toHaveBeenCalledTimes(1);
    expect(onLoadNarratives).toHaveBeenCalledWith(ITEM_ID);

    resolveNarratives([
      narrative(),
      narrative({
        id: "narrative-2",
        title: "项目风险清单",
        purpose: "跟踪风险与负责人。",
        status: "draft",
        itemIds: [ITEM_ID],
      }),
    ]);

    expect(
      await screen.findByRole("heading", { name: "叙事（2）" }),
    ).toBeInTheDocument();
    expect(screen.getByText("季度报告与预算")).toBeInTheDocument();
    expect(screen.getByText("用于季度复盘与预算讨论。")).toBeInTheDocument();
    expect(screen.getByText("2 个条目")).toBeInTheDocument();
    expect(screen.getByText("项目风险清单")).toBeInTheDocument();
    expect(screen.getByText("1 个条目")).toBeInTheDocument();
    expect(screen.getByText("active")).toBeInTheDocument();
    expect(screen.getByText("draft")).toBeInTheDocument();
    // 只展示摘要字段，叙事正文与摘要不进入任务详情。
    expect(
      screen.queryByText("叙事正文摘要不应出现在任务详情里。"),
    ).not.toBeInTheDocument();
  });

  it("条目没有叙事时说明需要允许云端、配置模型并重跑流水线", async () => {
    const user = userEvent.setup();
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockResolvedValue([]);
    renderCenter({ onLoadNarratives });

    await user.click(screen.getByRole("button", { name: "详情" }));

    expect(
      await screen.findByText(
        "该条目还没有叙事：需要允许云端、配置可用的流水线模型，并重跑流水线。",
      ),
    ).toBeInTheDocument();
    expect(onLoadNarratives).toHaveBeenCalledWith(ITEM_ID);
  });

  it("叙事读取失败显示错误，重试只重新读取叙事", async () => {
    const user = userEvent.setup();
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockRejectedValueOnce(new Error("核心读取叙事失败"))
      .mockResolvedValueOnce([narrative()]);
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({ pipeline: pipelineRun() }));
    renderCenter({ onLoadNarratives, onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(await screen.findByText("核心读取叙事失败")).toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "重试" }));

    expect(await screen.findByText("季度报告与预算")).toBeInTheDocument();
    expect(onLoadNarratives).toHaveBeenCalledTimes(2);
    expect(onLoadNarratives).toHaveBeenLastCalledWith(ITEM_ID);
    // 只重试叙事：任务详情没有被重新请求，原有详情仍在。
    expect(onLoadDetails).toHaveBeenCalledTimes(1);
    expect(screen.getByText("流水线运行")).toBeInTheDocument();
  });

  it("模态窗内切换任务不会重复请求同一 item 的叙事", async () => {
    const user = userEvent.setup();
    const { parse, pipeline } = groupedJobs();
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockResolvedValue([narrative()]);
    renderCenter({
      jobs: [parse, pipeline],
      counts: { ...emptyCounts, running: 1, succeeded: 1 },
      onLoadNarratives,
    });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(await screen.findByText("季度报告与预算")).toBeInTheDocument();

    const dialog = screen.getByRole("dialog", { name: /任务详情/ });
    await user.click(
      within(dialog).getByRole("button", { name: /解析文档/ }),
    );

    expect(onLoadNarratives).toHaveBeenCalledTimes(1);
    expect(screen.getByText("季度报告与预算")).toBeInTheDocument();
  });

  it("任务列表轮询刷新不清掉已加载的叙事", async () => {
    const user = userEvent.setup();
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockResolvedValue([narrative()]);
    const props = centerProps({ onLoadNarratives });
    const { rerender } = render(<TaskCenter {...props} />);

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(await screen.findByText("季度报告与预算")).toBeInTheDocument();

    rerender(<TaskCenter {...props} jobs={[job({ progress: 88 })]} />);

    expect(screen.getByRole("dialog", { name: /任务详情/ })).toBeInTheDocument();
    expect(screen.getByText("季度报告与预算")).toBeInTheDocument();
    expect(onLoadNarratives).toHaveBeenCalledTimes(1);
  });

  it("itemId 为空的记忆维护任务不请求叙事并说明不适用", async () => {
    const user = userEvent.setup();
    const memory = job({
      id: "job-memory",
      itemId: "",
      itemTitle: null,
      type: "memory_verify",
      status: "succeeded",
      progress: 100,
    });
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockResolvedValue([]);
    renderCenter({
      jobs: [memory],
      counts: { ...emptyCounts, running: 0, succeeded: 1 },
      onLoadNarratives,
    });

    await user.click(screen.getByRole("tab", { name: "全部" }));
    await user.click(screen.getByRole("button", { name: "详情" }));

    expect(
      await screen.findByText("该任务不属于信息条目，没有叙事。"),
    ).toBeInTheDocument();
    expect(onLoadNarratives).not.toHaveBeenCalled();
  });

  it("关闭模态窗后迟到的叙事响应被丢弃", async () => {
    const user = userEvent.setup();
    let resolveNarratives!: (list: NarrativeSummary[]) => void;
    const onLoadNarratives = vi
      .fn<(itemId: string) => Promise<NarrativeSummary[]>>()
      .mockImplementation(
        () =>
          new Promise<NarrativeSummary[]>((resolve) => {
            resolveNarratives = resolve;
          }),
      );
    renderCenter({ onLoadNarratives });

    await user.click(screen.getByRole("button", { name: "详情" }));
    await screen.findByText("正在读取该条目的叙事…");

    await user.click(screen.getByRole("button", { name: "关闭任务详情" }));
    resolveNarratives([narrative()]);

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: /任务详情/ }),
      ).not.toBeInTheDocument(),
    );
    expect(screen.queryByText("季度报告与预算")).not.toBeInTheDocument();
  });

  it("单个任务卡片删除需行内确认，支持取消与 Escape 退出且同一时刻只确认一张卡片", async () => {
    const user = userEvent.setup();
    const onDelete = vi
      .fn<(jobId: string) => Promise<void>>()
      .mockResolvedValue(undefined);
    const first = job({ id: "job-1", itemId: ITEM_ID, itemTitle: "文档一.pdf" });
    const second = job({
      id: "job-2",
      itemId: OTHER_ITEM_ID,
      itemTitle: "文档二.pdf",
    });

    renderCenter({
      jobs: [first, second],
      counts: { ...emptyCounts, running: 2 },
      onDelete,
    });

    const cards = screen.getAllByTestId("task-row");
    await user.click(within(cards[0]!).getByRole("button", { name: "删除" }));
    expect(within(cards[0]!).getByText("删除此任务？")).toBeInTheDocument();
    expect(
      within(cards[0]!).getByRole("button", { name: "确认删除" }),
    ).toBeInTheDocument();
    expect(onDelete).not.toHaveBeenCalled();

    // 切换到另一张卡片确认删除，第一张自动退出确认态。
    await user.click(within(cards[1]!).getByRole("button", { name: "删除" }));
    expect(within(cards[0]!).queryByText("删除此任务？")).not.toBeInTheDocument();
    expect(within(cards[1]!).getByText("删除此任务？")).toBeInTheDocument();

    // 按 Escape 仅取消卡片行内确认，任务中心保持打开。
    await user.keyboard("{Escape}");
    expect(within(cards[1]!).queryByText("删除此任务？")).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();

    // 再次点击删除并点取消，也不触发 onDelete。
    await user.click(within(cards[0]!).getByRole("button", { name: "删除" }));
    await user.click(within(cards[0]!).getByRole("button", { name: "取消" }));
    expect(within(cards[0]!).queryByText("删除此任务？")).not.toBeInTheDocument();
    expect(onDelete).not.toHaveBeenCalled();

    // 确认删除后按 id 调用 onDelete 并退出确认态。
    await user.click(within(cards[0]!).getByRole("button", { name: "删除" }));
    await user.click(within(cards[0]!).getByRole("button", { name: "确认删除" }));
    await waitFor(() => expect(onDelete).toHaveBeenCalledTimes(1));
    expect(onDelete).toHaveBeenCalledWith("job-1");
  });

  it("删除聚合多任务卡片按顺序删除组内全部任务，任一失败立即中止", async () => {
    const user = userEvent.setup();
    const { parse, embed, pipeline } = groupedJobs();
    const onDelete = vi
      .fn<(jobId: string) => Promise<void>>()
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("删除失败"));

    renderCenter({
      jobs: [parse, embed, pipeline],
      counts: { ...emptyCounts, running: 1, succeeded: 2 },
      onDelete,
    });

    const card = screen.getByTestId("task-row");
    await user.click(within(card).getByRole("button", { name: "删除" }));
    expect(within(card).getByText("删除这 3 个任务？")).toBeInTheDocument();

    await user.click(within(card).getByRole("button", { name: "确认删除" }));
    await waitFor(() => expect(onDelete).toHaveBeenCalledTimes(2));
    expect(onDelete.mock.calls.map(([jobId]) => jobId)).toEqual([
      "job-pipeline",
      "job-embed",
    ]);
    await waitFor(() =>
      expect(within(card).queryByText("删除这 3 个任务？")).not.toBeInTheDocument(),
    );
  });

  it("清空按钮在无任务时禁用，有任务或计数时可弹出确认窗并在确认后调用 onClear", async () => {
    const user = userEvent.setup();
    const onClear = vi.fn<() => Promise<void>>().mockResolvedValue(undefined);

    const { unmount } = render(
      <TaskCenter {...centerProps({ jobs: [], counts: { ...zeroCounts }, onClear })} />,
    );
    expect(screen.getByRole("button", { name: "清空" })).toBeDisabled();
    unmount();

    const props = renderCenter({
      jobs: [job({ status: "running" })],
      counts: { ...zeroCounts, running: 1 },
      onClear,
    });

    const clearBtn = screen.getByRole("button", { name: "清空" });
    expect(clearBtn).toBeEnabled();
    await user.click(clearBtn);

    const confirmDialog = screen.getByRole("dialog", { name: "清空全部任务？" });
    expect(confirmDialog).toBeInTheDocument();
    expect(
      within(confirmDialog).getByText(/当前仍有 1 个排队或进行中的任务/),
    ).toBeInTheDocument();
    expect(onClear).not.toHaveBeenCalled();

    // Escape 只关闭清空确认框，不关闭任务中心。
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("dialog", { name: "清空全部任务？" }),
    ).not.toBeInTheDocument();
    expect(props.onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();

    // 点击遮罩也不关闭任务中心，只关闭确认框。
    await user.click(clearBtn);
    await user.click(screen.getByTestId("task-clear-backdrop"));
    expect(
      screen.queryByRole("dialog", { name: "清空全部任务？" }),
    ).not.toBeInTheDocument();
    expect(props.onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();

    // 点击取消关闭确认框。
    await user.click(clearBtn);
    await user.click(
      within(screen.getByRole("dialog", { name: "清空全部任务？" })).getByRole(
        "button",
        { name: "取消" },
      ),
    );
    expect(onClear).not.toHaveBeenCalled();

    // 确认清空后调用 onClear 一次并关闭确认框。
    await user.click(clearBtn);
    await user.click(
      within(screen.getByRole("dialog", { name: "清空全部任务？" })).getByRole(
        "button",
        { name: "确认清空" },
      ),
    );
    await waitFor(() => expect(onClear).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "清空全部任务？" }),
      ).not.toBeInTheDocument(),
    );
  });
});
