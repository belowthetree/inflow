import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { TaskCenter } from "./TaskCenter";
import type {
  BackgroundJob,
  JobCounts,
  JobDetails,
  PipelineRunDetails,
  PipelineStageRunDetails,
} from "../bridge/types";
import { testPipelineSettingsView } from "../test/bridgeStub";

function job(overrides: Partial<BackgroundJob> = {}): BackgroundJob {
  return {
    id: "job-1",
    itemId: "11111111-1111-1111-1111-111111111111",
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

function stageRun(
  overrides: Partial<PipelineStageRunDetails> = {},
): PipelineStageRunDetails {
  return {
    id: "stage-run-1",
    stageId: "semantic_classification",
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
    itemId: "11111111-1111-1111-1111-111111111111",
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

function jobDetails(
  overrides: Partial<JobDetails> = {},
  source: BackgroundJob = job(),
): JobDetails {
  return { job: source, pipeline: null, ...overrides };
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
    onOpenItem: vi.fn(),
    onLoadDetails: vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails()),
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

describe("TaskCenter", () => {
  it("进行中任务显示进度、尝试次数与取消按钮", () => {
    const props = renderCenter();

    expect(screen.getByRole("dialog", { name: "任务中心" })).toBeInTheDocument();
    expect(screen.getByText("季度报告.docx")).toBeInTheDocument();
    const row = screen.getByTestId("task-row");
    expect(within(row).getByText("解析中")).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute(
      "aria-valuenow",
      "70",
    );
    expect(screen.getByText("尝试 1/3")).toBeInTheDocument();

    expect(within(row).getByRole("button", { name: "取消" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "重试" })).not.toBeInTheDocument();
    expect(props.onCancel).not.toHaveBeenCalled();
  });

  it("失败任务显示错误码与原因，并可重试", async () => {
    const user = userEvent.setup();
    const failed = job({
      status: "failed",
      progress: 70,
      attempts: 3,
      errorCode: "unsupported_format",
      errorMessage: "no parser supports this input format",
      finishedAt: "2026-11-26T12:00:02.000000+00:00",
    });
    const props = renderCenter({
      jobs: [failed],
      counts: { ...emptyCounts, running: 0, failed: 1 },
      state: "ready",
    });

    await user.click(screen.getByRole("tab", { name: /失败/ }));

    expect(within(screen.getByTestId("task-row")).getByText("失败")).toBeInTheDocument();
    expect(screen.getByText("unsupported_format")).toBeInTheDocument();
    expect(
      screen.getByText("no parser supports this input format"),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "重试" }));
    expect(props.onRetry).toHaveBeenCalledWith("job-1");
  });

  it("默认只展示进行中任务，可切换到失败与全部", async () => {
    const user = userEvent.setup();
    const running = job();
    const failed = job({
      id: "job-2",
      status: "failed",
      itemTitle: "损坏文件.pdf",
      errorCode: "pdf_no_text",
    });
    renderCenter({
      jobs: [running, failed],
      counts: { ...emptyCounts, failed: 1 },
    });

    expect(screen.getByText("季度报告.docx")).toBeInTheDocument();
    expect(screen.queryByText("损坏文件.pdf")).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: /失败/ }));
    expect(screen.getByText("损坏文件.pdf")).toBeInTheDocument();
    expect(screen.queryByText("季度报告.docx")).not.toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "全部" }));
    expect(screen.getByText("季度报告.docx")).toBeInTheDocument();
    expect(screen.getByText("损坏文件.pdf")).toBeInTheDocument();
  });

  it("空列表给出行文提示", () => {
    renderCenter({ jobs: [], counts: { ...emptyCounts, running: 0 } });

    expect(
      screen.getByText("当前没有进行中的任务。拖入文件后，解析进度会显示在这里。"),
    ).toBeInTheDocument();
  });

  it("查看条目会回传 item id", async () => {
    const user = userEvent.setup();
    const props = renderCenter({ jobs: [job()] });

    await user.click(screen.getByRole("button", { name: "查看条目" }));
    expect(props.onOpenItem).toHaveBeenCalledWith(
      "11111111-1111-1111-1111-111111111111",
    );
  });

  it("每张任务卡（含非流水线任务）都有详情按钮", () => {
    renderCenter({
      jobs: [job(), job({ id: "job-2", itemTitle: "另一份报告.pdf" })],
    });

    expect(screen.getByText("另一份报告.pdf")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "详情" })).toHaveLength(2);
  });

  it("itemId 为空字符串的全局维护任务不显示查看条目", () => {
    renderCenter({ jobs: [job({ itemId: "", itemTitle: null })] });

    expect(
      screen.queryByRole("button", { name: "查看条目" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "详情" })).toBeInTheDocument();
  });

  it("流水线详情展示阶段结果、错误与阶段/全局日志", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({ pipeline: pipelineRun() }));
    const props = renderCenter({ onLoadDetails });

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(await screen.findByText("任务详情")).toBeInTheDocument();
    // 读取详情只调用 getJobDetails，不重试任务也不执行其他动作。
    expect(onLoadDetails).toHaveBeenCalledWith("job-1");
    expect(props.onRetry).not.toHaveBeenCalled();
    expect(props.onCancel).not.toHaveBeenCalled();

    const panel = screen.getByTestId("job-details");
    expect(within(panel).getByText("pipeline_stage_failed")).toBeInTheDocument();
    expect(
      within(panel).getByText("阶段 10 · semantic_classification"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText("阶段 20 · relation_build"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText("阶段 30 · narrative_update"),
    ).toBeInTheDocument();
    expect(within(panel).getByText("continue")).toBeInTheDocument();
    expect(within(panel).getByText("250 ms")).toBeInTheDocument();
    expect(within(panel).getAllByText("rev 3")).toHaveLength(4);

    // 结果 JSON 与阶段错误可见。
    expect(panel).toHaveTextContent("技术/数据库");
    expect(panel).toHaveTextContent('"tags"');
    expect(within(panel).getByText("model_unavailable")).toBeInTheDocument();
    expect(within(panel).getAllByText("模型不可用").length).toBeGreaterThan(0);

    // 阶段日志与全局日志都展示 level / event / message / data。
    expect(within(panel).getByText("stage_completed")).toBeInTheDocument();
    expect(within(panel).getByText("已识别分类")).toBeInTheDocument();
    expect(within(panel).getByText("run_started")).toBeInTheDocument();
    expect(within(panel).getByText("开始执行流水线")).toBeInTheDocument();
    expect(panel).toHaveTextContent('"retryable": true');
    expect(panel).toHaveTextContent('"stages": 3');
  });

  it("非流水线任务如实说明 pipeline 为 null，不伪造工序", async () => {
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
  });

  it("任务详情读取失败显示错误，并可重试同一任务", async () => {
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
    expect(await screen.findByText("任务详情")).toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledTimes(2);
    expect(onLoadDetails).toHaveBeenLastCalledWith("job-1");
  });

  it("切换任务或收起详情时不串数据", async () => {
    const user = userEvent.setup();
    const jobA = job({ id: "job-a", itemTitle: "A 条目" });
    const jobB = job({ id: "job-b", itemTitle: "B 条目" });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockImplementation(async (jobId) => {
        const source = jobId === "job-a" ? jobA : jobB;
        const stageId = jobId === "job-a" ? "stage-a" : "stage-b";
        return jobDetails(
          {
            pipeline: pipelineRun({
              jobId,
              stages: [
                stageRun({
                  id: `stage-run-${jobId}`,
                  stageId,
                }),
              ],
              logs: [],
            }),
          },
          source,
        );
      });
    renderCenter({ jobs: [jobA, jobB], onLoadDetails });

    await user.click(screen.getAllByRole("button", { name: "详情" })[0]);
    expect(await screen.findByText("阶段 10 · stage-a")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(await screen.findByText("阶段 10 · stage-b")).toBeInTheDocument();
    expect(screen.queryByText("阶段 10 · stage-a")).not.toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenLastCalledWith("job-b");

    await user.click(screen.getByRole("button", { name: "收起详情" }));
    expect(screen.queryByTestId("job-details")).not.toBeInTheDocument();
  });

  it("任务列表轮询刷新不清掉正在查看的详情", async () => {
    const user = userEvent.setup();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(jobDetails({ pipeline: pipelineRun() }));
    const props = centerProps({ onLoadDetails });
    const { rerender } = render(<TaskCenter {...props} />);

    await user.click(screen.getByRole("button", { name: "详情" }));
    expect(
      await screen.findByText("阶段 10 · semantic_classification"),
    ).toBeInTheDocument();

    rerender(<TaskCenter {...props} jobs={[job({ progress: 88 })]} />);

    expect(screen.getByTestId("job-details")).toBeInTheDocument();
    expect(
      screen.getByText("阶段 10 · semantic_classification"),
    ).toBeInTheDocument();
    expect(onLoadDetails).toHaveBeenCalledTimes(1);
  });
});
