import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { App } from "./App";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MockDesktopBridge } from "../bridge/MockDesktopBridge";
import type { LibraryItem, SearchItemsResult } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";

async function openLibrary(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("tab", { name: "文件检索" }));
}

describe("App 主窗口", () => {
  it("明确显示开发模式与内存数据提示，并在检索页呈现空状态", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);

    expect(screen.getByTestId("dev-banner")).toHaveTextContent("开发模式");
    expect(screen.getByTestId("dev-banner")).toHaveTextContent("不会写入磁盘");
    expect(screen.getByTestId("dev-banner")).toHaveTextContent("MockDesktopBridge");

    await openLibrary(user);
    expect(await screen.findByText("信息库还是空的")).toBeInTheDocument();
    expect(screen.getByText("选择一条信息")).toBeInTheDocument();
  });

  it("Mock 设置页可打开任务流水线，并明确说明不会持久化", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    render(<App bridge={bridge} />);

    await user.click(screen.getByRole("button", { name: "设置" }));
    await user.click(
      await screen.findByRole("tab", { name: /任务流水线/ }),
    );

    expect(
      await screen.findByRole("heading", { name: "任务流水线" }),
    ).toBeInTheDocument();
    expect(
      screen.getByLabelText("Agent 语义分类 · 标签数量上限"),
    ).toHaveValue(8);
    expect(screen.getByTestId("pipeline-mock-note")).toHaveTextContent(
      "不会写入磁盘",
    );
  });

  it("收入文本后出现在列表并打开详情", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);
    await openLibrary(user);
    await screen.findByText("信息库还是空的");

    await user.type(
      screen.getByLabelText("内容"),
      "周一会议\n\n决定先完成悬浮球快速收入。",
    );
    await user.type(screen.getByLabelText("标题（可选）"), "周一会议");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));

    expect(await screen.findByText(/已收入「周一会议」/)).toBeInTheDocument();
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
    await openLibrary(user);
    await screen.findByText("2 条");

    await user.type(screen.getByLabelText("搜索信息"), "悬浮球");
    expect(await screen.findByText("1 条匹配")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.queryByText("Tauri 桌面壳笔记")).not.toBeInTheDocument(),
    );

    await user.click(screen.getByRole("button", { name: "清除搜索" }));
    expect(await screen.findByText("2 条")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "笔记：悬浮球交互草案" }));
    expect(
      await screen.findByRole("heading", { name: "悬浮球交互草案" }),
    ).toBeInTheDocument();
  });

  it("列表读取失败时显示错误与重试", async () => {
    const user = userEvent.setup();
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockRejectedValue(new Error("核心连接中断"));
    const bridge = createBridgeStub({
      info: {
        runtime: "mock",
        bridgeName: "BrokenBridge",
        storage: "memory",
        persistence: false,
        description: "测试错误状态",
      },
      searchItems,
    });

    render(<App bridge={bridge} />);
    await openLibrary(user);

    expect(await screen.findByText("核心连接中断")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("核心连接中断");

    await user.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(searchItems).toHaveBeenCalledTimes(2));
  });

  it("首次读取期间显示加载状态", async () => {
    const user = userEvent.setup();
    let resolveSearch!: (result: SearchItemsResult) => void;
    const searchItems = vi.fn<DesktopBridge["searchItems"]>();
    searchItems.mockImplementation(
      () =>
        new Promise<SearchItemsResult>((resolve) => {
          resolveSearch = resolve;
        }),
    );
    const bridge = createBridgeStub({
      info: {
        runtime: "mock",
        bridgeName: "SlowBridge",
        storage: "memory",
        persistence: false,
        description: "测试加载状态",
      },
      searchItems,
    });

    render(<App bridge={bridge} />);
    await openLibrary(user);
    expect(screen.getByText("正在读取信息库…")).toBeInTheDocument();

    act(() => {
      resolveSearch({ items: [], total: 0, query: "" });
    });

    expect(await screen.findByText("信息库还是空的")).toBeInTheDocument();
  });

  it("选择文件后收入，并可从任务中心进入各设置分组", async () => {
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
      cloudPolicy: "local_only",
      saveMode: "managed",
      createdAt: "2026-11-26T12:00:00.000000+00:00",
      updatedAt: "2026-11-26T12:00:00.000000+00:00",
      revision: 1,
    };
    const captureFile = vi
      .fn<DesktopBridge["captureFile"]>()
      .mockResolvedValue({ item: selectedFile, jobId: "job-1" });
    const bridge = createBridgeStub({
      info: {
        runtime: "tauri",
        bridgeName: "TauriDesktopBridge",
        storage: "local-core",
        persistence: true,
        description: "测试文件选择器",
      },
      captureFile,
      pickFiles: vi
        .fn<DesktopBridge["pickFiles"]>()
        .mockResolvedValue(["C:\\docs\\report.pdf"]),
      jobCounts: vi.fn<DesktopBridge["jobCounts"]>().mockResolvedValue({
        queued: 0,
        running: 1,
        retry_wait: 0,
        succeeded: 0,
        failed: 0,
        cancelled: 0,
      }),
    });

    render(<App bridge={bridge} />);
    await openLibrary(user);
    await screen.findByText("信息库还是空的");

    await user.click(screen.getByRole("button", { name: "选择文件…" }));

    expect(captureFile).toHaveBeenCalledWith("C:\\docs\\report.pdf");
    expect(await screen.findByRole("dialog", { name: "任务中心" })).toBeInTheDocument();
    expect(await screen.findByText(/已收入 1 个文件/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "关闭任务中心" }));
    await user.click(screen.getByRole("button", { name: "设置" }));
    expect(await screen.findByRole("dialog", { name: "设置" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /模型提供商/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await user.click(screen.getByRole("tab", { name: /数据存储/ }));
    expect(screen.getByLabelText("新数据目录")).toHaveValue("C:\\InfoWorldData");
    await user.click(screen.getByRole("tab", { name: /解析引擎/ }));
    expect(screen.getByLabelText("OCR 引擎")).toHaveValue("auto");
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));
    expect(
      await screen.findByRole("heading", { name: "任务流水线" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByLabelText("Agent 语义分类 · 标签数量上限"),
    ).toHaveValue(8);
  });

  it("主导航支持按钮与方向键切换，选中态和面板关联正确", async () => {
    const user = userEvent.setup();
    render(<App bridge={new MockDesktopBridge({ seed: false })} />);

    const agentTab = screen.getByRole("tab", { name: "Agent 对话" });
    const libraryTab = screen.getByRole("tab", { name: "文件检索" });
    expect(agentTab).toHaveAttribute("aria-selected", "true");
    expect(agentTab).toHaveAttribute("aria-controls", "workspace-panel-agent");

    await user.click(libraryTab);
    expect(libraryTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tabpanel", { name: "文件检索" })).toBeVisible();

    await user.keyboard("{ArrowLeft}");
    expect(agentTab).toHaveAttribute("aria-selected", "true");
    expect(agentTab).toHaveFocus();
    expect(screen.getByRole("tabpanel", { name: "Agent 对话" })).toBeVisible();
  });

  it("Agent 引用切换到文件检索并打开对应详情", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    await bridge.captureText({
      text: "悬浮球设计\n\n拖动到屏幕边缘，点击后打开快速收入。",
      title: "悬浮球设计",
    });
    render(<App bridge={bridge} />);

    await user.type(screen.getByLabelText("向 Agent 提问"), "悬浮球");
    await user.click(screen.getByRole("button", { name: "发送问题" }));
    expect(await screen.findByText(/基于当前内存条目的演示回答/)).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "打开引用 1：悬浮球设计" }),
    );
    expect(screen.getByRole("tab", { name: "文件检索" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      await screen.findByRole("heading", { name: "悬浮球设计" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("item-detail")).toHaveTextContent(
      "拖动到屏幕边缘",
    );
  });

  it("引用目标不在当前 50 条结果中时仍保留目标详情", async () => {
    const user = userEvent.setup();
    const items: LibraryItem[] = Array.from({ length: 51 }, (_, index) => ({
      id: `item-${index + 1}`,
      title: `条目 ${index + 1}`,
      primaryType: "note",
      content: `第 ${index + 1} 条正文`,
      tags: [],
      source: { kind: "text", label: "测试" },
      securityLevel: "normal",
      cloudPolicy: "local_only",
      saveMode: "inline",
      createdAt: "2026-11-26T12:00:00.000Z",
      updatedAt: "2026-11-26T12:00:00.000Z",
      revision: 1,
    }));
    const firstPage = items.slice(0, 50);
    const target = items[50];
    const searchItems = vi.fn<DesktopBridge["searchItems"]>().mockResolvedValue({
      items: firstPage,
      total: 51,
      query: "",
    });
    const getItem = vi
      .fn<DesktopBridge["getItem"]>()
      .mockImplementation(async (id) => items.find((item) => item.id === id) ?? null);
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-51", sessionId: "citation-session" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue({
        runId: "run-51",
        cursor: 1,
        events: [{ type: "text", text: "找到第 51 条。" }],
        done: true,
        result: {
          sessionId: "citation-session",
          mode: "llm",
          status: "answered",
          answer: "找到第 51 条。",
          steps: 1,
          citations: [
            {
              index: 1,
              itemId: target.id,
              documentId: "document-51",
              chunkId: "chunk-51",
              title: target.title,
              sourceLocator: null,
              snippet: target.content,
            },
          ],
        },
      });
    const bridge = createBridgeStub({
      searchItems,
      getItem,
      agentStart,
      agentEvents,
    });
    render(<App bridge={bridge} />);

    await user.type(screen.getByLabelText("向 Agent 提问"), "查找末页{Enter}");
    await user.click(
      await screen.findByRole("button", { name: "打开引用 1：条目 51" }),
    );

    expect(await screen.findByRole("heading", { name: "条目 51" })).toBeInTheDocument();
    await waitFor(() => expect(searchItems.mock.calls.length).toBeGreaterThanOrEqual(2));
    expect(screen.getByRole("heading", { name: "条目 51" })).toBeInTheDocument();
    expect(getItem).toHaveBeenLastCalledWith("item-51");
  });
});
