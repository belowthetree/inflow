import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { App } from "./App";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MockDesktopBridge } from "../bridge/MockDesktopBridge";
import type { LibraryItem, SearchItemsResult } from "../bridge/types";
import {
  DEFAULT_PARSING_SETTINGS,
  DEFAULT_PARSING_STATUS,
} from "../bridge/types";

describe("App 主窗口", () => {
  it("明确显示开发模式与内存数据提示，并呈现空状态", async () => {
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);

    expect(screen.getByTestId("dev-banner")).toHaveTextContent("开发模式");
    expect(screen.getByTestId("dev-banner")).toHaveTextContent("不会写入磁盘");
    expect(screen.getByTestId("dev-banner")).toHaveTextContent(
      "MockDesktopBridge",
    );

    expect(await screen.findByText("信息库还是空的")).toBeInTheDocument();
    expect(screen.getByText("选择一条信息")).toBeInTheDocument();
  });

  it("收入文本后出现在列表并打开详情", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);
    await screen.findByText("信息库还是空的");

    await user.type(
      screen.getByLabelText("内容"),
      "周一会议\n\n决定先完成悬浮球快速收入。",
    );
    await user.type(screen.getByLabelText("标题（可选）"), "周一会议");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));

    expect(
      await screen.findByText(/已收入「周一会议」/),
    ).toBeInTheDocument();
    expect(screen.getByText("1 条")).toBeInTheDocument();
    expect(screen.getByLabelText("内容")).toHaveValue("");

    const detail = await screen.findByTestId("item-detail");
    expect(
      within(detail).getByRole("heading", { name: "周一会议" }),
    ).toBeInTheDocument();
    expect(detail).toHaveTextContent("决定先完成悬浮球快速收入。");
  });

  it("按关键词过滤列表，清除后恢复全部条目", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    await bridge.captureText({ text: "悬浮球交互草案" });
    await bridge.captureText({ text: "Tauri 桌面壳笔记" });

    render(<App bridge={bridge} />);
    await screen.findByText("2 条");

    await user.type(screen.getByLabelText("搜索信息"), "悬浮球");
    expect(await screen.findByText("1 条匹配")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.queryByText("Tauri 桌面壳笔记")).not.toBeInTheDocument(),
    );

    await user.click(screen.getByRole("button", { name: "清除搜索" }));
    expect(await screen.findByText("2 条")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "笔记：悬浮球交互草案" }),
    );
    expect(
      await screen.findByRole("heading", { name: "悬浮球交互草案" }),
    ).toBeInTheDocument();
  });

  it("列表读取失败时显示错误与重试", async () => {
    const user = userEvent.setup();
    const searchItems = vi.fn<DesktopBridge["searchItems"]>();
    searchItems.mockRejectedValue(new Error("核心连接中断"));
    const bridge: DesktopBridge = {
      info: {
        runtime: "mock",
        bridgeName: "BrokenBridge",
        storage: "memory",
        persistence: false,
        description: "测试错误状态",
      },
      captureText: vi.fn<DesktopBridge["captureText"]>(),
      captureFile: vi.fn<DesktopBridge["captureFile"]>(),
      searchItems,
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

    render(<App bridge={bridge} />);

    expect(await screen.findByText("核心连接中断")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("核心连接中断");

    await user.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(searchItems).toHaveBeenCalledTimes(2));
  });

  it("首次读取期间显示加载状态", async () => {
    let resolveSearch!: (result: SearchItemsResult) => void;
    const searchItems = vi.fn<DesktopBridge["searchItems"]>();
    searchItems.mockImplementation(
      () =>
        new Promise<SearchItemsResult>((resolve) => {
          resolveSearch = resolve;
        }),
    );
    const bridge: DesktopBridge = {
      info: {
        runtime: "mock",
        bridgeName: "SlowBridge",
        storage: "memory",
        persistence: false,
        description: "测试加载状态",
      },
      captureText: vi.fn<DesktopBridge["captureText"]>(),
      captureFile: vi.fn<DesktopBridge["captureFile"]>(),
      searchItems,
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

    render(<App bridge={bridge} />);
    expect(screen.getByText("正在读取信息库…")).toBeInTheDocument();

    act(() => {
      resolveSearch({ items: [], total: 0, query: "" });
    });

    expect(await screen.findByText("信息库还是空的")).toBeInTheDocument();
  });

  it("选择文件后收入并在任务中心显示进度入口", async () => {
    const user = userEvent.setup();
    const selectedFile: LibraryItem = {
      id: "file-1",
      title: "report.pdf",
      primaryType: "document",
      content: "",
      tags: [],
      source: {
        kind: "file",
        label: "report.pdf",
        location: "C:\\docs\\report.pdf",
      },
      securityLevel: "normal",
      saveMode: "managed",
      createdAt: "2026-11-26T12:00:00.000000+00:00",
      updatedAt: "2026-11-26T12:00:00.000000+00:00",
      revision: 1,
    };
    const captureFile = vi
      .fn<DesktopBridge["captureFile"]>()
      .mockResolvedValue({ item: selectedFile, jobId: "job-1" });
    const bridge: DesktopBridge = {
      info: {
        runtime: "tauri",
        bridgeName: "TauriDesktopBridge",
        storage: "local-core",
        persistence: true,
        description: "测试文件选择器",
      },
      captureText: vi.fn<DesktopBridge["captureText"]>(),
      captureFile,
      searchItems: vi.fn<DesktopBridge["searchItems"]>().mockResolvedValue({
        items: [],
        total: 0,
        query: "",
      }),
      getItem: vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(null),
      listJobs: vi.fn<DesktopBridge["listJobs"]>().mockResolvedValue([]),
      jobCounts: vi.fn<DesktopBridge["jobCounts"]>().mockResolvedValue({
        queued: 0,
        running: 1,
        retry_wait: 0,
        succeeded: 0,
        failed: 0,
        cancelled: 0,
      }),
      retryJob: vi.fn<DesktopBridge["retryJob"]>(),
      cancelJob: vi.fn<DesktopBridge["cancelJob"]>(),
      pickFiles: vi
        .fn<DesktopBridge["pickFiles"]>()
        .mockResolvedValue(["C:\\docs\\report.pdf"]),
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

    render(<App bridge={bridge} />);
    await screen.findByText("信息库还是空的");

    await user.click(screen.getByRole("button", { name: "选择文件…" }));

    expect(captureFile).toHaveBeenCalledWith("C:\\docs\\report.pdf");
    expect(
      await screen.findByRole("dialog", { name: "任务中心" }),
    ).toBeInTheDocument();
    expect(await screen.findByText(/已收入 1 个文件/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "设置" }));
    expect(
      await screen.findByRole("dialog", { name: "解析设置" }),
    ).toBeInTheDocument();
  });
});
