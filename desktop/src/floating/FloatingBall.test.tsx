import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi, beforeEach } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MockDesktopBridge } from "../bridge/MockDesktopBridge";
import type { CaptureFileResult, LibraryItem } from "../bridge/types";

const { dragListeners } = vi.hoisted(() => ({
  dragListeners: [] as Array<(event: unknown) => void>,
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async (handler: (event: unknown) => void) => {
      dragListeners.push(handler);
      return () => {
        const index = dragListeners.indexOf(handler);
        if (index >= 0) {
          dragListeners.splice(index, 1);
        }
      };
    },
  }),
}));

import { FloatingBall } from "./FloatingBall";

const fileItem: LibraryItem = {
  id: "file-1",
  title: "report.pdf",
  primaryType: "document",
  content: "",
  tags: [],
  source: { kind: "file", label: "report.pdf", location: "C:\\docs\\report.pdf" },
  securityLevel: "normal",
  cloudPolicy: "local_only",
  hasSecret: false,
  saveMode: "managed",
  createdAt: "2026-11-26T12:00:00.000000+00:00",
  updatedAt: "2026-11-26T12:00:00.000000+00:00",
  revision: 1,
};

function tauriBridge(
  captureFile: DesktopBridge["captureFile"],
): DesktopBridge {
  return {
    info: {
      runtime: "tauri",
      bridgeName: "TestBridge",
      storage: "local-core",
      persistence: true,
      description: "测试悬浮球拖放",
    },
    captureText: vi.fn(),
    captureFile,
    searchItems: vi.fn(),
    getItem: vi.fn(),
    listJobs: vi.fn().mockResolvedValue([]),
    jobCounts: vi.fn().mockResolvedValue({
      queued: 0,
      running: 0,
      retry_wait: 0,
      succeeded: 0,
      failed: 0,
      cancelled: 0,
    }),
    retryJob: vi.fn(),
    cancelJob: vi.fn(),
    pickFiles: vi.fn().mockResolvedValue([]),
    openMainWindow: vi.fn(),
  } as unknown as DesktopBridge;
}

describe("FloatingBall 悬浮球", () => {
  beforeEach(() => {
    dragListeners.length = 0;
  });

  it("点击图标打开主窗口", async () => {
    const user = userEvent.setup();
    const onOpenMainWindow = vi.fn();
    const bridge = new MockDesktopBridge({ seed: false, onOpenMainWindow });

    render(<FloatingBall bridge={bridge} />);
    await user.click(
      screen.getByRole("button", { name: "打开 InfoWorld 主窗口" }),
    );

    expect(onOpenMainWindow).toHaveBeenCalledTimes(1);
  });

  it("渲染漩涡图标，且不再提供快速收入入口", () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const { container } = render(<FloatingBall bridge={bridge} />);

    const ring = container.querySelector(".floating-ring");
    expect(ring).not.toBeNull();
    // 图标是画布而不是 SVG：没有纸带，也没有任何路径。
    expect(ring?.querySelector("canvas")).not.toBeNull();
    expect(container.querySelectorAll(".strip")).toHaveLength(0);
    expect(ring?.querySelectorAll("path").length ?? 0).toBe(0);
    expect(
      screen.queryByRole("button", { name: "快速收入文本" }),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText("快速收入内容")).not.toBeInTheDocument();
  });

  it("按下时加速、松开后恢复", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    const { container } = render(<FloatingBall bridge={bridge} />);
    const ball = screen.getByRole("button", { name: "打开 InfoWorld 主窗口" });

    expect(container.querySelector(".floating-ball")).toBe(ball);
    expect(ball).not.toHaveClass("is-pulled");

    fireEvent.pointerDown(ball, { button: 0, clientX: 12, clientY: 12 });
    expect(ball).toHaveClass("is-pulled");

    fireEvent.pointerUp(window);
    await waitFor(() => expect(ball).not.toHaveClass("is-pulled"));
  });

  it("鼠标悬停时图标加速", () => {
    const bridge = new MockDesktopBridge({ seed: false });
    render(<FloatingBall bridge={bridge} />);
    const ball = screen.getByRole("button", { name: "打开 InfoWorld 主窗口" });

    expect(ball).not.toHaveClass("is-hover");

    fireEvent.pointerEnter(ball);
    expect(ball).toHaveClass("is-hover");

    fireEvent.pointerLeave(ball);
    expect(ball).not.toHaveClass("is-hover");
  });

  it("把文件拖到悬浮球上直接收入并提示数量", async () => {
    const captureFile = vi
      .fn<DesktopBridge["captureFile"]>()
      .mockResolvedValue({ item: fileItem, jobId: "job-1" } as CaptureFileResult);
    render(<FloatingBall bridge={tauriBridge(captureFile)} />);

    await waitFor(() => expect(dragListeners.length).toBe(1));
    const listener = dragListeners[0]!;

    act(() => {
      listener({
        payload: { type: "enter", paths: [], position: { x: 0, y: 0 } },
      });
    });
    expect(screen.getByText("松开收入")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "打开 InfoWorld 主窗口" }),
    ).toHaveClass("is-drop-target");

    await act(async () => {
      listener({
        payload: {
          type: "drop",
          paths: ["C:\\docs\\report.pdf"],
          position: { x: 0, y: 0 },
        },
      });
    });

    expect(captureFile).toHaveBeenCalledWith("C:\\docs\\report.pdf");
    expect(await screen.findByText("已收入 1 个文件")).toBeInTheDocument();
  });
});
