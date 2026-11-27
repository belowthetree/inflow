import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi, beforeEach } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MockDesktopBridge } from "../bridge/MockDesktopBridge";
import type { CaptureFileResult, LibraryItem } from "../bridge/types";
import {
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
} from "../bridge/types";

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

  it("点击球体打开主窗口", async () => {
    const user = userEvent.setup();
    const onOpenMainWindow = vi.fn();
    const bridge = new MockDesktopBridge({ seed: false, onOpenMainWindow });

    render(<FloatingBall bridge={bridge} />);
    await user.click(
      screen.getByRole("button", { name: "打开 InfoWorld 主窗口" }),
    );

    expect(onOpenMainWindow).toHaveBeenCalledTimes(1);
  });

  it("展开快速收入、保存文本并提示仅内存数据", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });

    render(<FloatingBall bridge={bridge} />);
    await user.click(screen.getByRole("button", { name: "快速收入文本" }));

    expect(screen.getByLabelText("快速收入内容")).toBeInTheDocument();
    expect(
      screen.getByText(/数据仅保存在当前窗口内存中/),
    ).toBeInTheDocument();

    await user.type(
      screen.getByLabelText("快速收入内容"),
      "路过时记下的一个想法",
    );
    await user.click(screen.getByRole("button", { name: "保存" }));

    expect(
      await screen.findByText("已保存（仅当前窗口内存）"),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("快速收入内容")).toHaveValue("");

    const result = await bridge.searchItems({ query: "想法" });
    expect(result.total).toBe(1);
    expect(result.items[0]?.content).toBe("路过时记下的一个想法");
  });

  it("空内容保存时给出错误，收起后回到球体", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });

    render(<FloatingBall bridge={bridge} />);
    await user.click(screen.getByRole("button", { name: "快速收入文本" }));
    await user.click(screen.getByRole("button", { name: "保存" }));

    expect(screen.getByRole("alert")).toHaveTextContent(
      "请输入要保存的内容。",
    );

    await user.click(
      screen.getByRole("button", { name: "收起快速收入" }),
    );
    expect(
      screen.getByRole("button", { name: "打开 InfoWorld 主窗口" }),
    ).toBeInTheDocument();
  });

  it("核心未连接时明确提示，不伪装保存成功", async () => {
    const user = userEvent.setup();
    const bridge: DesktopBridge = {
      info: {
        runtime: "tauri",
        bridgeName: "TauriDesktopBridge",
        storage: "pending-core",
        persistence: false,
        description: "本地核心服务尚未接入。",
      },
      captureText: vi
        .fn<DesktopBridge["captureText"]>()
        .mockRejectedValue(new Error("本地核心服务尚未接入")),
      captureFile: vi.fn<DesktopBridge["captureFile"]>(),
      searchItems: vi.fn<DesktopBridge["searchItems"]>(),
      getItem: vi.fn<DesktopBridge["getItem"]>(),
      listJobs: vi.fn<DesktopBridge["listJobs"]>().mockResolvedValue([]),
      jobCounts: vi.fn<DesktopBridge["jobCounts"]>().mockResolvedValue({
        queued: 0,
        running: 0,
        retry_wait: 0,
        succeeded: 0,
        failed: 0,
        cancelled: 0,
      }),
      retryJob: vi.fn<DesktopBridge["retryJob"]>(),
      cancelJob: vi.fn<DesktopBridge["cancelJob"]>(),
      pickFiles: vi.fn<DesktopBridge["pickFiles"]>().mockResolvedValue([]),
      getParsingSettings: vi
        .fn<DesktopBridge["getParsingSettings"]>()
        .mockResolvedValue({ ...DEFAULT_PARSING_SETTINGS }),
      updateParsingSettings: vi
        .fn<DesktopBridge["updateParsingSettings"]>()
        .mockImplementation(async (patch) => ({
          ...DEFAULT_PARSING_SETTINGS,
          ...patch,
        })),
      parsingStatus: vi
        .fn<DesktopBridge["parsingStatus"]>()
        .mockResolvedValue(DEFAULT_PARSING_STATUS),
      openMainWindow: vi.fn<DesktopBridge["openMainWindow"]>(),
    };

    render(<FloatingBall bridge={bridge} />);
    await user.click(screen.getByRole("button", { name: "快速收入文本" }));

    expect(screen.getByText("核心未连接")).toBeInTheDocument();
    expect(
      screen.getByText(/本地核心服务尚未连接，当前无法保存数据/),
    ).toBeInTheDocument();

    await user.type(screen.getByLabelText("快速收入内容"), "不能保存的内容");
    await user.click(screen.getByRole("button", { name: "保存" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "本地核心服务尚未接入",
    );
    expect(screen.queryByText(/已保存/)).not.toBeInTheDocument();
  });

  it("快速面板中的主窗口入口也走桥接层", async () => {
    const user = userEvent.setup();
    const onOpenMainWindow = vi.fn();
    const bridge = new MockDesktopBridge({ seed: false, onOpenMainWindow });

    render(<FloatingBall bridge={bridge} />);
    await user.click(screen.getByRole("button", { name: "快速收入文本" }));
    await user.click(screen.getByRole("button", { name: "主窗口" }));

    expect(onOpenMainWindow).toHaveBeenCalledTimes(1);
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
