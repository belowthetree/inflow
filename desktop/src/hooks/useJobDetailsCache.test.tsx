import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  BackgroundJob,
  JobDetails,
  PipelineRunDetails,
  PipelineStageRunDetails,
} from "../bridge/types";
import { testPipelineSettingsView } from "../test/bridgeStub";
import { JOB_DETAILS_POLL_MS, useJobDetailsCache } from "./useJobDetailsCache";

function job(
  status: BackgroundJob["status"],
  overrides: Partial<BackgroundJob> = {},
): BackgroundJob {
  return {
    id: "job-1",
    itemId: "11111111-1111-1111-1111-111111111111",
    itemTitle: "季度报告.docx",
    type: "process_pipeline",
    status,
    progress: status === "succeeded" ? 100 : 40,
    attempts: 1,
    maxAttempts: 3,
    errorCode: null,
    errorMessage: null,
    createdAt: "2026-12-04T10:00:00.000000+00:00",
    updatedAt: "2026-12-04T10:00:01.000000+00:00",
    startedAt: null,
    finishedAt: null,
    nextAttemptAt: null,
    ...overrides,
  };
}

function stageRun(
  index: number,
  overrides: Partial<PipelineStageRunDetails> = {},
): PipelineStageRunDetails {
  return {
    id: `stage-run-${index}`,
    stageId: `stage-${index}`,
    stageName: `工序 ${index}`,
    attempt: 1,
    ordinal: index * 10,
    status: "succeeded",
    decision: "continue",
    result: {},
    errorCode: null,
    errorMessage: null,
    startedAt: "2026-12-04T10:00:00.100000+00:00",
    finishedAt: "2026-12-04T10:00:00.200000+00:00",
    durationMs: 100,
    ...overrides,
  };
}

function pipelineRun(
  jobId: string,
  stageCount: number,
): PipelineRunDetails {
  return {
    jobId,
    itemId: "11111111-1111-1111-1111-111111111111",
    inputRevision: 1,
    status: stageCount === 4 ? "succeeded" : "running",
    currentStage: stageCount === 4 ? null : "semantic_classification",
    outcome: stageCount === 4 ? "succeeded" : null,
    settings: testPipelineSettingsView().settings,
    errorCode: null,
    errorMessage: null,
    createdAt: "2026-12-04T10:00:00.000000+00:00",
    updatedAt: "2026-12-04T10:00:01.000000+00:00",
    startedAt: "2026-12-04T10:00:00.000000+00:00",
    finishedAt: null,
    stages: Array.from({ length: stageCount }, (_, index) =>
      stageRun(index + 1),
    ),
    logs: [],
  };
}

function details(
  status: BackgroundJob["status"],
  stageCount: number,
  jobId = "job-1",
): JobDetails {
  return {
    job: job(status, { id: jobId }),
    pipeline: stageCount > 0 ? pipelineRun(jobId, stageCount) : null,
  };
}

function Harness({
  onLoadDetails,
}: {
  onLoadDetails: (jobId: string) => Promise<JobDetails>;
}) {
  const cache = useJobDetailsCache(onLoadDetails);
  const selectedJobId = cache.modal?.selectedJobId ?? null;
  const view = selectedJobId ? cache.modal?.cache[selectedJobId] : undefined;
  return (
    <div>
      <button type="button" onClick={() => cache.open("group", "job-1")}>
        打开
      </button>
      <button type="button" onClick={() => cache.select("job-2")}>
        选 job-2
      </button>
      <button type="button" onClick={() => cache.reset()}>
        关闭
      </button>
      <span data-testid="job">{selectedJobId ?? "none"}</span>
      <span data-testid="state">{view?.state ?? "none"}</span>
      <span data-testid="status">{view?.details?.job.status ?? "none"}</span>
      <span data-testid="stages">
        {view?.details?.pipeline?.stages.length ?? 0}
      </span>
      <span data-testid="error">{view?.error ?? ""}</span>
    </div>
  );
}

async function flush(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

afterEach(() => {
  vi.useRealTimers();
});

describe("useJobDetailsCache 进行中任务的详情轮询", () => {
  it("排队任务打开后按轮询间隔重读，流水线出现后更新，终态后停止", async () => {
    vi.useFakeTimers();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValueOnce(details("queued", 0))
      .mockResolvedValueOnce(details("running", 4))
      .mockResolvedValue(details("succeeded", 4));
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    expect(screen.getByTestId("state")).toHaveTextContent("ready");
    expect(screen.getByTestId("status")).toHaveTextContent("queued");
    expect(screen.getByTestId("stages")).toHaveTextContent("0");
    expect(onLoadDetails).toHaveBeenCalledTimes(1);

    await flush(JOB_DETAILS_POLL_MS);
    expect(onLoadDetails).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("status")).toHaveTextContent("running");
    expect(screen.getByTestId("stages")).toHaveTextContent("4");

    await flush(JOB_DETAILS_POLL_MS);
    expect(onLoadDetails).toHaveBeenCalledTimes(3);
    expect(screen.getByTestId("status")).toHaveTextContent("succeeded");

    // 终态任务不再轮询。
    await flush(JOB_DETAILS_POLL_MS * 4);
    expect(onLoadDetails).toHaveBeenCalledTimes(3);
  });

  it("终态任务打开后只读一次，不启动轮询", async () => {
    vi.useFakeTimers();
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValue(details("succeeded", 4));
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    expect(screen.getByTestId("status")).toHaveTextContent("succeeded");
    expect(onLoadDetails).toHaveBeenCalledTimes(1);

    await flush(JOB_DETAILS_POLL_MS * 4);
    expect(onLoadDetails).toHaveBeenCalledTimes(1);
  });

  it("首次详情未到达时不轮询，避免叠加请求", async () => {
    vi.useFakeTimers();
    const onLoadDetails = vi.fn<
      (jobId: string) => Promise<JobDetails>
    >(() => new Promise<JobDetails>(() => {}));
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    expect(screen.getByTestId("state")).toHaveTextContent("loading");

    await flush(JOB_DETAILS_POLL_MS * 4);
    expect(onLoadDetails).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("state")).toHaveTextContent("loading");
  });

  it("轮询期间不出现 loading，瞬时失败保留上一份详情", async () => {
    vi.useFakeTimers();
    let resolveSlow!: (value: JobDetails) => void;
    const slow = new Promise<JobDetails>((resolve) => {
      resolveSlow = resolve;
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValueOnce(details("running", 2))
      .mockReturnValueOnce(slow)
      .mockRejectedValueOnce(new Error("核心暂时不可用"))
      .mockResolvedValue(details("running", 3));
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    expect(screen.getByTestId("status")).toHaveTextContent("running");
    expect(screen.getByTestId("stages")).toHaveTextContent("2");

    // 轮询在途：视图仍是 ready，旧详情还在。
    await flush(JOB_DETAILS_POLL_MS);
    expect(onLoadDetails).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("state")).toHaveTextContent("ready");
    expect(screen.getByTestId("stages")).toHaveTextContent("2");

    // 上一轮未返回时本轮跳过：不叠加请求。
    await flush(JOB_DETAILS_POLL_MS * 3);
    expect(onLoadDetails).toHaveBeenCalledTimes(2);

    await act(async () => {
      resolveSlow(details("running", 3));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("stages")).toHaveTextContent("3");

    // 瞬时失败：保留已有详情与 ready，不写 error。
    await flush(JOB_DETAILS_POLL_MS);
    expect(onLoadDetails).toHaveBeenCalledTimes(3);
    expect(screen.getByTestId("state")).toHaveTextContent("ready");
    expect(screen.getByTestId("status")).toHaveTextContent("running");
    expect(screen.getByTestId("stages")).toHaveTextContent("3");
    expect(screen.getByTestId("error").textContent).toBe("");
  });

  it("切换任务后停止轮询旧任务，迟到响应不写入", async () => {
    vi.useFakeTimers();
    let resolveFirst!: (value: JobDetails) => void;
    const first = new Promise<JobDetails>((resolve) => {
      resolveFirst = resolve;
    });
    const onLoadDetails = vi.fn((jobId: string) => {
      if (jobId === "job-1") {
        return first;
      }
      return Promise.resolve(details("running", 1, "job-2"));
    });
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    expect(screen.getByTestId("job")).toHaveTextContent("job-1");
    expect(screen.getByTestId("state")).toHaveTextContent("loading");

    fireEvent.click(screen.getByRole("button", { name: "选 job-2" }));
    await flush();
    expect(screen.getByTestId("job")).toHaveTextContent("job-2");
    expect(screen.getByTestId("status")).toHaveTextContent("running");

    // 旧任务的迟到响应不得覆盖当前详情。
    await act(async () => {
      resolveFirst(details("succeeded", 4, "job-1"));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("job")).toHaveTextContent("job-2");
    expect(screen.getByTestId("status")).toHaveTextContent("running");
    expect(screen.getByTestId("stages")).toHaveTextContent("1");

    // 只轮询切过去的新任务。
    await flush(JOB_DETAILS_POLL_MS);
    expect(
      onLoadDetails.mock.calls.filter(([jobId]) => jobId === "job-1"),
    ).toHaveLength(1);
    expect(
      onLoadDetails.mock.calls.filter(([jobId]) => jobId === "job-2").length,
    ).toBeGreaterThan(1);
  });

  it("reset() 清掉定时器，迟到的轮询响应不写入", async () => {
    vi.useFakeTimers();
    let resolvePoll!: (value: JobDetails) => void;
    const polled = new Promise<JobDetails>((resolve) => {
      resolvePoll = resolve;
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockResolvedValueOnce(details("running", 1))
      .mockReturnValue(polled);
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    await flush(JOB_DETAILS_POLL_MS);
    expect(onLoadDetails).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(screen.getByTestId("job")).toHaveTextContent("none");
    expect(screen.getByTestId("state")).toHaveTextContent("none");

    await act(async () => {
      resolvePoll(details("running", 3));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("job")).toHaveTextContent("none");
    expect(screen.getByTestId("state")).toHaveTextContent("none");

    await flush(JOB_DETAILS_POLL_MS * 4);
    expect(onLoadDetails).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId("state")).toHaveTextContent("none");
  });

  it("非 silent 读取仍然切到 loading，失败写 error", async () => {
    vi.useFakeTimers();
    let rejectLoad!: (reason: unknown) => void;
    const pending = new Promise<JobDetails>((_resolve, reject) => {
      rejectLoad = reject;
    });
    const onLoadDetails = vi
      .fn<(jobId: string) => Promise<JobDetails>>()
      .mockReturnValueOnce(pending);
    render(<Harness onLoadDetails={onLoadDetails} />);

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await flush();
    expect(screen.getByTestId("state")).toHaveTextContent("loading");

    await act(async () => {
      rejectLoad(new Error("读取失败"));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("state")).toHaveTextContent("error");
    expect(screen.getByTestId("error")).toHaveTextContent("读取失败");
  });
});
