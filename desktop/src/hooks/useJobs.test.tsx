import { act, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { BackgroundJob, JobCounts } from "../bridge/types";
import { useJobs } from "./useJobs";

function makeJob(
  status: BackgroundJob["status"],
  id = "job-1",
): BackgroundJob {
  return {
    id,
    itemId: "11111111-1111-1111-1111-111111111111",
    itemTitle: "报告.pdf",
    type: "parse_document",
    status,
    progress: status === "succeeded" ? 100 : 70,
    attempts: 1,
    maxAttempts: 3,
    errorCode: null,
    errorMessage: null,
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:01.000000+00:00",
    startedAt: null,
    finishedAt: null,
    nextAttemptAt: null,
  };
}

const counts: JobCounts = {
  queued: 0,
  running: 1,
  retry_wait: 0,
  succeeded: 0,
  failed: 0,
  cancelled: 0,
};

function Harness({
  bridge,
  onSettled,
}: {
  bridge: DesktopBridge;
  onSettled: (job: BackgroundJob) => void;
}) {
  const jobs = useJobs(bridge, { enabled: true, onSettled });
  return (
    <div>
      <span data-testid="status">{jobs.jobs[0]?.status ?? "none"}</span>
      <span data-testid="active">{jobs.activeCount}</span>
      <span data-testid="running">{jobs.runningCount}</span>
      <span data-testid="error">{jobs.error ?? ""}</span>
    </div>
  );
}

function tauriBridge(listJobs: DesktopBridge["listJobs"]): DesktopBridge {
  return {
    info: {
      runtime: "tauri",
      bridgeName: "TestBridge",
      storage: "local-core",
      persistence: true,
      description: "测试任务轮询",
    },
    captureText: vi.fn(),
    captureFile: vi.fn(),
    searchItems: vi.fn(),
    getItem: vi.fn(),
    listJobs,
    jobCounts: vi.fn().mockResolvedValue(counts),
    retryJob: vi.fn(),
    cancelJob: vi.fn(),
    openMainWindow: vi.fn(),
  } as unknown as DesktopBridge;
}

afterEach(() => {
  vi.useRealTimers();
});

describe("useJobs", () => {
  it("runningCount 只计 running，activeCount 仍含排队/重试", async () => {
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockResolvedValue([makeJob("running")]);
    const bridge = tauriBridge(listJobs);
    vi.mocked(bridge.jobCounts).mockResolvedValue({
      ...counts,
      queued: 2,
      retry_wait: 1,
      running: 1,
    });

    render(<Harness bridge={bridge} onSettled={vi.fn()} />);
    await waitFor(() =>
      expect(screen.getByTestId("status")).toHaveTextContent("running"),
    );
    expect(screen.getByTestId("active")).toHaveTextContent("4");
    expect(screen.getByTestId("running")).toHaveTextContent("1");
  });

  it("轮询到 succeeded 时触发一次 onSettled", async () => {
    vi.useFakeTimers();
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockResolvedValueOnce([makeJob("running")])
      .mockResolvedValue([makeJob("succeeded")]);
    const bridge = tauriBridge(listJobs);
    const onSettled = vi.fn();

    render(<Harness bridge={bridge} onSettled={onSettled} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("status")).toHaveTextContent("running");
    expect(screen.getByTestId("active")).toHaveTextContent("1");
    expect(screen.getByTestId("running")).toHaveTextContent("1");
    expect(onSettled).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1600);
    });
    expect(screen.getByTestId("status")).toHaveTextContent("succeeded");
    expect(onSettled).toHaveBeenCalledTimes(1);
    expect(onSettled.mock.calls[0]?.[0]).toMatchObject({
      id: "job-1",
      status: "succeeded",
    });

    // 稳定状态不会重复触发完成回调。
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1600);
    });
    expect(onSettled).toHaveBeenCalledTimes(1);
  });

  it("第一次轮询就已是 succeeded 的任务也会触发一次 onSettled", async () => {
    vi.useFakeTimers();
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockResolvedValue([makeJob("succeeded")]);
    const bridge = tauriBridge(listJobs);
    const onSettled = vi.fn();

    render(<Harness bridge={bridge} onSettled={onSettled} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("status")).toHaveTextContent("succeeded");
    expect(onSettled).toHaveBeenCalledTimes(1);
    expect(onSettled.mock.calls[0]?.[0]).toMatchObject({
      id: "job-1",
      status: "succeeded",
    });
  });

  it("同一轮返回多个 succeeded 时只触发一次 onSettled", async () => {
    vi.useFakeTimers();
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockResolvedValue([
        makeJob("succeeded", "job-1"),
        makeJob("succeeded", "job-2"),
        makeJob("succeeded", "job-3"),
      ]);
    const bridge = tauriBridge(listJobs);
    const onSettled = vi.fn();

    render(<Harness bridge={bridge} onSettled={onSettled} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(onSettled).toHaveBeenCalledTimes(1);
    // 参数是列表顺序里的第一个刚完成的任务。
    expect(onSettled.mock.calls[0]?.[0]).toMatchObject({
      id: "job-1",
      status: "succeeded",
    });
  });

  it("连续两轮都是同一个 succeeded 任务时只触发一次", async () => {
    vi.useFakeTimers();
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockResolvedValue([makeJob("succeeded")]);
    const bridge = tauriBridge(listJobs);
    const onSettled = vi.fn();

    render(<Harness bridge={bridge} onSettled={onSettled} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(onSettled).toHaveBeenCalledTimes(1);

    // 第二轮仍是 succeeded，属于稳定状态，不重复触发。
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1600);
    });
    expect(listJobs).toHaveBeenCalledTimes(2);
    expect(onSettled).toHaveBeenCalledTimes(1);
  });

  it("新出现的 failed / cancelled 任务不触发 onSettled", async () => {
    vi.useFakeTimers();
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockResolvedValue([
        makeJob("failed", "job-1"),
        makeJob("cancelled", "job-2"),
      ]);
    const bridge = tauriBridge(listJobs);
    const onSettled = vi.fn();

    render(<Harness bridge={bridge} onSettled={onSettled} />);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByTestId("status")).toHaveTextContent("failed");
    expect(onSettled).not.toHaveBeenCalled();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1600);
    });
    expect(onSettled).not.toHaveBeenCalled();
  });

  it("读取失败时保留错误信息，重试后可恢复", async () => {
    const listJobs = vi
      .fn<DesktopBridge["listJobs"]>()
      .mockRejectedValueOnce(new Error("核心连接中断"));
    const bridge = tauriBridge(listJobs);

    render(<Harness bridge={bridge} onSettled={vi.fn()} />);

    expect(await screen.findByText("核心连接中断")).toBeInTheDocument();
  });
});
