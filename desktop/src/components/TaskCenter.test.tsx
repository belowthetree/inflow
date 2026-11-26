import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { TaskCenter } from "./TaskCenter";
import type { BackgroundJob, JobCounts } from "../bridge/types";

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

function renderCenter(
  overrides: Partial<Parameters<typeof TaskCenter>[0]> = {},
) {
  const props = {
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
    ...overrides,
  };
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
});
