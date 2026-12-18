import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { MockDesktopBridge } from "../bridge/MockDesktopBridge";
import { ONBOARDING_STORAGE_KEY, markOnboardingSeen } from "../lib/onboarding";
import type {
  EmbeddingModelsStatus,
  HybridSearchHit,
  LibraryItem,
  NarrativeSummary,
  SearchItemsResult,
} from "../bridge/types";
import { createBridgeStub, TEST_EMBEDDING_PAGE } from "../test/bridgeStub";

/** 从 Search-First 首页进入本地信息库浏览（分类浏览视图）。 */
async function openLibrary(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: /^分类浏览/ }));
}

/** 收入控件在 LibraryPage 中收在“收入条目”按钮下，按需展开。 */
async function openCapture(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: "收入条目" }));
}

function makeItem(
  id: string,
  title: string,
  content = `${title} 的正文`,
): LibraryItem {
  return {
    id,
    title,
    primaryType: "note",
    content,
    tags: [],
    source: { kind: "text", label: "测试" },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    hasSecret: false,
    saveMode: "inline",
    createdAt: "2026-11-26T12:00:00.000Z",
    updatedAt: "2026-11-26T12:00:00.000Z",
    revision: 1,
  };
}

/** 固定返回两条命中的检索桥接：用于结果区键盘导航用例。 */
function createTwoHitBridge() {
  const hits: HybridSearchHit[] = [
    {
      itemId: "hit-1",
      documentId: "doc-1",
      chunkId: "chunk-1",
      title: "第一条命中",
      primaryType: "note",
      category: null,
      tags: [],
      snippet: "第一条正文摘录",
      score: 0.9,
      updatedAt: "2026-12-08T10:00:00.000Z",
      sourceLocator: null,
      cloudPolicy: "local_only",
      securityLevel: "normal",
      hasSecret: false,
    },
    {
      itemId: "hit-2",
      documentId: "doc-2",
      chunkId: "chunk-2",
      title: "第二条命中",
      primaryType: "note",
      category: null,
      tags: [],
      snippet: "第二条正文摘录",
      score: 0.8,
      updatedAt: "2026-12-08T09:00:00.000Z",
      sourceLocator: null,
      cloudPolicy: "local_only",
      securityLevel: "normal",
      hasSecret: false,
    },
  ];
  return createBridgeStub({
    searchHybrid: vi.fn<DesktopBridge["searchHybrid"]>().mockResolvedValue({
      query: "命中",
      mode: "hybrid",
      count: 2,
      degraded: false,
      degradedReason: null,
      hits,
    }),
    getItem: vi
      .fn<DesktopBridge["getItem"]>()
      .mockImplementation(async (id) =>
        makeItem(id, id === "hit-2" ? "第二条命中" : "第一条命中"),
      ),
  });
}

describe("App Search-First 主窗口", () => {
  beforeEach(() => {
    window.localStorage.clear();
    markOnboardingSeen();
  });

  it("明确显示开发模式、居中搜索框与左侧历史抽屉，并可进入检索页空状态", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);

    expect(screen.getByTestId("dev-banner")).toHaveTextContent("开发模式");
    expect(screen.getByTestId("dev-banner")).toHaveTextContent("不会写入磁盘");
    expect(screen.getByTestId("dev-banner")).toHaveTextContent("MockDesktopBridge");

    // Search-First 居中搜索框与左侧历史抽屉及底部设置按钮
    expect(
      screen.getByLabelText("搜索本地信息或按 Enter 问 Agent"),
    ).toBeInTheDocument();
    const drawer = screen.getByRole("complementary", { name: "搜索历史侧栏" });
    expect(within(drawer).getByRole("button", { name: "设置" })).toBeInTheDocument();

    await openLibrary(user);
    expect(await screen.findByText("信息库还是空的")).toBeInTheDocument();
    expect(screen.getByText("选择一条信息")).toBeInTheDocument();
  });

  it("输入关键词实时检索本地条目，点击结果记录历史并打开居中详情模态窗", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: true });
    const { container } = render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "Tauri");

    // 实时双路检索结果显示在搜索框下方
    const hitButton = await screen.findByRole("button", {
      name: /^网页：Tauri 2 桌面壳的职责边界$/,
    });
    expect(hitButton).toBeInTheDocument();

    // 点击命中项打开居中详情模态窗并记入左侧搜索历史
    await user.click(hitButton);
    const detailDialog = await screen.findByRole("dialog", {
      name: /条目详情：Tauri 2 桌面壳的职责边界/,
    });
    expect(detailDialog).toHaveTextContent("Tauri 只负责窗口、托盘、悬浮球与操作系统集成");
    expect(detailDialog).toHaveClass("item-modal-panel");
    expect(detailDialog).toHaveAttribute("aria-modal", "true");
    expect(detailDialog.tagName).toBe("DIV");
    expect(container.querySelector("aside.item-drawer-panel")).toBeNull();
    expect(container.querySelector(".item-drawer-backdrop")).toBeNull();

    const drawer = screen.getByRole("complementary", { name: "搜索历史侧栏" });
    expect(await within(drawer).findByText("Tauri")).toBeInTheDocument();
    expect(within(drawer).getByText("本地检索")).toBeInTheDocument();
  });

  it("详情模态窗打开聚焦关闭按钮，Escape 与遮罩点击关闭并回焦结果卡片", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: true });
    const { container } = render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "Tauri");
    const hitButton = await screen.findByRole("button", {
      name: /^网页：Tauri 2 桌面壳的职责边界$/,
    });
    await user.click(hitButton);

    const dialog = await screen.findByRole("dialog", {
      name: /条目详情：Tauri 2 桌面壳的职责边界/,
    });
    expect(dialog).toHaveClass("item-modal-panel");
    const closeButton = screen.getByRole("button", { name: "关闭条目详情" });
    await waitFor(() => expect(closeButton).toHaveFocus());

    // Escape：关闭并将焦点交还打开前的搜索结果卡片
    await user.keyboard("{Escape}");
    await waitFor(() => expect(dialog).not.toBeInTheDocument());
    await waitFor(() => expect(hitButton).toHaveFocus());

    // 卡片上的「查看详情」按钮打开同一模态窗；遮罩点击关闭后回焦该按钮
    const detailButton = screen.getByRole("button", {
      name: "查看详情：Tauri 2 桌面壳的职责边界",
    });
    await user.click(detailButton);
    const reopened = await screen.findByRole("dialog", {
      name: /条目详情：Tauri 2 桌面壳的职责边界/,
    });
    expect(reopened).toHaveClass("item-modal-panel");
    const backdrop = container.querySelector(".item-modal-backdrop");
    expect(backdrop).not.toBeNull();
    await user.click(backdrop as HTMLElement);
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: /条目详情：/ }),
      ).not.toBeInTheDocument(),
    );
    await waitFor(() => expect(detailButton).toHaveFocus());
  });

  it("同一轮本地点击后提交 Agent 只占一条历史并保留会话恢复", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: true });
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "Tauri");
    await user.click(
      await screen.findByRole("button", {
        name: /^网页：Tauri 2 桌面壳的职责边界$/,
      }),
    );
    await user.click(
      await screen.findByRole("button", { name: "关闭条目详情" }),
    );
    await waitFor(async () => {
      expect((await bridge.listSearchHistory()).total).toBe(1);
    });

    await user.type(input, "{Enter}");
    const recommend = await screen.findByTestId("agent-recommend-section");
    expect(
      await within(recommend).findByText(/基于当前内存条目的演示回答/),
    ).toBeInTheDocument();

    await waitFor(async () => {
      const page = await bridge.listSearchHistory();
      expect(page.total).toBe(1);
      expect(page.entries[0]).toMatchObject({
        query: "Tauri",
        kind: "agent",
        clickedItemId: "mock-seed-tauri",
      });
      expect(page.entries[0].sessionId).toBeTruthy();
    });

    const historyDrawer = screen.getByRole("complementary", {
      name: "搜索历史侧栏",
    });
    const historyEntry = await within(historyDrawer).findByRole("button", {
      name: /AI 推荐.*Tauri/,
    });
    expect(
      within(historyDrawer).queryByRole("button", { name: /本地检索.*Tauri/ }),
    ).not.toBeInTheDocument();

    await user.click(within(historyDrawer).getByRole("button", { name: /新搜索/ }));
    await user.click(historyEntry);
    expect(await screen.findByTestId("agent-recommend-section")).toHaveTextContent(
      /基于当前内存条目的演示回答/,
    );
  });

  it("按 Enter 发送给 Agent 展示双轨推荐、记录历史并支持点击引用与恢复会话", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    await bridge.captureText({
      text: "悬浮球设计\n\n拖动到屏幕边缘，点击后打开快速收入。",
      title: "悬浮球设计",
    });
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "悬浮球{Enter}");

    // Perplexity 风格 Agent 推荐面板与 Track A 结构化视图渲染在本地结果上方
    const recommend = await screen.findByTestId("agent-recommend-section");
    expect(
      await within(recommend).findByText(/基于当前内存条目的演示回答/),
    ).toBeInTheDocument();
    expect(within(recommend).getByTestId("agent-presentation")).toBeInTheDocument();

    // 点击核验依据打开条目详情模态窗（流式收尾后挂载引用栏）
    await user.click(
      await within(recommend).findByRole("button", { name: /\[1\]\s*悬浮球设计/ }),
    );
    const drawerDialog = await screen.findByRole("dialog", {
      name: /条目详情：悬浮球设计/,
    });
    expect(drawerDialog).toHaveTextContent("拖动到屏幕边缘");
    await user.click(screen.getByRole("button", { name: "关闭条目详情" }));

    // 左侧历史抽屉记录了 AI 推荐条目；回到新搜索后点击该历史可恢复 Agent 推荐
    const historyDrawer = screen.getByRole("complementary", {
      name: "搜索历史侧栏",
    });
    const historyEntry = await within(historyDrawer).findByRole("button", {
      name: /AI 推荐.*悬浮球/,
    });
    await user.click(within(historyDrawer).getByRole("button", { name: /新搜索/ }));
    expect(screen.queryByTestId("agent-recommend-section")).not.toBeInTheDocument();

    await user.click(historyEntry);
    expect(
      await screen.findByTestId("agent-recommend-section"),
    ).toHaveTextContent(/基于当前内存条目的演示回答/);
  });

  it("左侧历史抽屉可收起与展开，收起后仍保留底部设置入口", async () => {
    const user = userEvent.setup();
    render(<App bridge={new MockDesktopBridge({ seed: false })} />);

    const drawer = screen.getByRole("complementary", { name: "搜索历史侧栏" });
    expect(drawer).toHaveClass("is-open");

    await user.click(screen.getByRole("button", { name: "收起搜索历史侧栏" }));
    expect(drawer).toHaveClass("is-collapsed");
    expect(within(drawer).getByRole("button", { name: "设置" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "展开搜索历史侧栏" }));
    expect(drawer).toHaveClass("is-open");
  });

  it("任务中心徽标只显示正在运行数，为 0 时不显示失败总数", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      info: {
        runtime: "tauri",
        bridgeName: "TestBridge",
        storage: "local-core",
        persistence: true,
        description: "任务计数测试",
      },
      jobCounts: vi.fn().mockResolvedValue({
        queued: 0,
        running: 0,
        retry_wait: 0,
        succeeded: 455,
        failed: 49,
        cancelled: 0,
      }),
      listJobs: vi.fn().mockResolvedValue([]),
    });
    const { container } = render(<App bridge={bridge} />);

    await user.click(screen.getByRole("button", { name: "任务中心" }));
    await waitFor(() =>
      expect(
        screen.getByLabelText("任务统计（按任务计）"),
      ).toHaveTextContent(/失败\s*49/),
    );
    await user.click(screen.getByRole("button", { name: "关闭任务中心" }));

    expect(container.querySelector(".task-badge")).toBeNull();
  });

  it("下载进度显示在应用窗口右上角，关闭设置后仍可见", async () => {
    const user = userEvent.setup();
    let resolveDownload: ((models: EmbeddingModelsStatus) => void) | undefined;
    const bridge = createBridgeStub({
      info: {
        runtime: "tauri",
        bridgeName: "TestBridge",
        storage: "local-core",
        persistence: true,
        description: "下载进度测试",
      },
      getEmbeddingPage: vi
        .fn()
        .mockResolvedValue(structuredClone(TEST_EMBEDDING_PAGE)),
      downloadEmbeddingModel: vi.fn(
        () =>
          new Promise<EmbeddingModelsStatus>((resolve) => {
            resolveDownload = resolve;
          }),
      ),
    });
    render(<App bridge={bridge} />);

    await user.click(screen.getByRole("button", { name: "设置" }));
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));
    const m3 = await screen.findByRole("article", { name: "BGE-M3 多语" });
    await user.click(within(m3).getByRole("button", { name: "下载模型" }));

    const badge = await screen.findByRole("button", {
      name: /点击查看向量检索/,
    });
    expect(badge).toHaveTextContent("模型下载");

    await user.click(screen.getByRole("button", { name: "关闭设置" }));
    expect(
      screen.getByRole("button", { name: /点击查看向量检索/ }),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: /点击查看向量检索/ }),
    );
    expect(
      screen.getByRole("heading", { name: "向量检索" }),
    ).toBeInTheDocument();

    await act(async () => {
      resolveDownload?.(TEST_EMBEDDING_PAGE.models);
    });
    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: /点击查看向量检索/ }),
      ).not.toBeInTheDocument(),
    );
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
    await openCapture(user);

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

    const librarySearchWrap = screen
      .getByLabelText("搜索信息")
      .closest(".search-field") as HTMLElement;
    await user.click(
      within(librarySearchWrap).getByRole("button", { name: "清除搜索" }),
    );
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
    const results = screen.getByRole("region", { name: "条目结果" });
    expect(within(results).getByRole("alert")).toHaveTextContent("核心连接中断");

    await user.click(within(results).getByRole("button", { name: "重试" }));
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
      hasSecret: false,
      saveMode: "managed",
      createdAt: "2026-11-26T12:00:00.000000+00:00",
      updatedAt: "2026-11-26T12:00:00.000000+00:00",
      revision: 1,
    };
    const capturePath = vi
      .fn<DesktopBridge["capturePath"]>()
      .mockResolvedValue({
        kind: "file",
        item: selectedFile,
        jobId: "job-1",
        deduplicated: false,
      });
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue([]);
    const bridge = createBridgeStub({
      info: {
        runtime: "tauri",
        bridgeName: "TauriDesktopBridge",
        storage: "local-core",
        persistence: true,
        description: "测试文件选择器",
      },
      capturePath,
      listCategories,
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
    await openCapture(user);

    await user.click(screen.getByRole("button", { name: "选择文件…" }));

    expect(capturePath).toHaveBeenCalledWith("C:\\docs\\report.pdf");
    expect(
      await screen.findByRole("dialog", { name: "任务中心" }),
    ).toBeInTheDocument();
    expect(await screen.findByText(/已收入 1 个文件/)).toBeInTheDocument();
    await waitFor(() =>
      expect(listCategories.mock.calls.length).toBeGreaterThanOrEqual(2),
    );

    await user.click(screen.getByRole("button", { name: "关闭任务中心" }));
    await user.click(screen.getByRole("button", { name: "设置" }));
    expect(await screen.findByRole("dialog", { name: "设置" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /模型与联网/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await user.click(screen.getByRole("tab", { name: /数据与引擎/ }));
    expect(screen.getByLabelText("新数据目录")).toHaveValue("C:\\InfoWorldData");
    expect(screen.getByLabelText("OCR 引擎")).toHaveValue("auto");
    await user.click(screen.getByRole("tab", { name: /任务流水线/ }));
    expect(
      await screen.findByRole("heading", { name: "任务流水线" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByLabelText("Agent 语义分类 · 标签数量上限"),
    ).toHaveValue(8);
  });

  it("文件检索默认分类视图，并可切换到叙事视图读取成员", async () => {
    const user = userEvent.setup();
    const item = makeItem("item-1", "产品记录");
    const narrative: NarrativeSummary = {
      id: "narrative-1",
      title: "产品叙事",
      purposeKey: "product",
      purpose: "产品迭代",
      summary: "一段由流水线生成的上下文。",
      status: "active",
      origin: "agent",
      algorithmVersion: 1,
      revision: 1,
      itemIds: [item.id],
      createdAt: "2026-11-26T12:00:00.000Z",
      updatedAt: "2026-11-26T12:00:00.000Z",
    };
    const bridge = createBridgeStub({
      searchItems: vi.fn<DesktopBridge["searchItems"]>().mockResolvedValue({
        items: [item],
        total: 1,
        query: "",
      }),
      getItem: vi
        .fn<DesktopBridge["getItem"]>()
        .mockImplementation(async (id) => (id === item.id ? item : null)),
      listCategories: vi
        .fn<DesktopBridge["listCategories"]>()
        .mockResolvedValue([{ name: "产品与研发", count: 1 }]),
      listNarratives: vi
        .fn<DesktopBridge["listNarratives"]>()
        .mockResolvedValue([narrative]),
    });

    render(<App bridge={bridge} />);
    await openLibrary(user);

    expect(
      await screen.findByRole("button", { name: /产品与研发/ }),
    ).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "分类浏览" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    await user.click(screen.getByRole("tab", { name: "叙事浏览" }));
    expect(
      await screen.findByRole("button", { name: /产品叙事/ }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("button", { name: "打开成员条目：产品记录" }),
    ).toBeInTheDocument();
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
      hasSecret: false,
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
      .mockImplementation(
        async (id) => items.find((item) => item.id === id) ?? null,
      );
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-51", sessionId: "citation-session" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue({
        runId: "run-51",
        cursor: 1,
        events: [{ type: "text", text: "找到第 51 条。[1]" }],
        done: true,
        result: {
          sessionId: "citation-session",
          mode: "llm",
          status: "answered",
          answer: "找到第 51 条。[1]",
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

    await user.type(
      screen.getByLabelText("搜索本地信息或按 Enter 问 Agent"),
      "查找末页{Enter}",
    );
    await user.click(
      await screen.findByRole("button", { name: /\[1\]\s*条目 51/ }),
    );

    const dialog = await screen.findByRole("dialog", {
      name: /条目详情：条目 51/,
    });
    expect(within(dialog).getByRole("heading", { name: "条目 51" })).toBeInTheDocument();
    expect(getItem).toHaveBeenLastCalledWith("item-51");
  });

  it("删除非选中条目后卡片消失，选中项与详情保持不变", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({
      seed: false,
      now: () => new Date("2026-11-26T12:00:00.000Z"),
    });
    await bridge.captureText({ text: "保留条目", title: "保留条目" });
    await bridge.captureText({ text: "待删除条目", title: "待删除条目" });

    render(<App bridge={bridge} />);
    await openLibrary(user);
    await screen.findByText("2 条");

    await user.click(screen.getByRole("button", { name: "笔记：保留条目" }));
    expect(
      await screen.findByRole("heading", { name: "保留条目" }),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "删除条目：待删除条目" }),
    );
    expect(screen.getByText("确认删除该条目？")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "笔记：保留条目" }),
    ).toHaveAttribute("aria-pressed", "true");

    await user.click(
      screen.getByRole("button", { name: "确认删除：待删除条目" }),
    );

    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "笔记：待删除条目" }),
      ).not.toBeInTheDocument(),
    );
    expect(await screen.findByText("1 条")).toBeInTheDocument();
    const detail = screen.getByTestId("item-detail");
    expect(
      within(detail).getByRole("heading", { name: "保留条目" }),
    ).toBeInTheDocument();
    expect(screen.queryByText("确认删除该条目？")).not.toBeInTheDocument();
  });

  it("删除选中条目后自动选中列表首条，删除最后一条后清空详情", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({
      seed: false,
      now: () => new Date("2026-11-26T12:00:00.000Z"),
    });
    await bridge.captureText({ text: "保留条目", title: "保留条目" });
    await bridge.captureText({ text: "待删除条目", title: "待删除条目" });

    render(<App bridge={bridge} />);
    await openLibrary(user);
    await screen.findByText("2 条");
    expect(
      await screen.findByRole("heading", { name: "待删除条目" }),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "删除条目：待删除条目" }),
    );
    await user.click(
      screen.getByRole("button", { name: "确认删除：待删除条目" }),
    );

    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: "笔记：待删除条目" }),
      ).not.toBeInTheDocument(),
    );
    expect(
      await screen.findByRole("heading", { name: "保留条目" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "笔记：保留条目" }),
    ).toHaveAttribute("aria-pressed", "true");

    await user.click(
      screen.getByRole("button", { name: "删除条目：保留条目" }),
    );
    await user.click(
      screen.getByRole("button", { name: "确认删除：保留条目" }),
    );

    await waitFor(() =>
      expect(screen.getByText("信息库还是空的")).toBeInTheDocument(),
    );
    expect(screen.getByText("0 条")).toBeInTheDocument();
    expect(screen.getByText("选择一条信息")).toBeInTheDocument();
    expect(screen.queryByTestId("item-detail")).not.toBeInTheDocument();
  });

  it("删除失败时保留卡片并在卡内显示真实错误", async () => {
    const user = userEvent.setup();
    const items = [makeItem("item-1", "第一条"), makeItem("item-2", "第二条")];
    const searchItems = vi.fn<DesktopBridge["searchItems"]>().mockResolvedValue({
      items,
      total: 2,
      query: "",
    });
    const getItem = vi
      .fn<DesktopBridge["getItem"]>()
      .mockImplementation(
        async (id) => items.find((item) => item.id === id) ?? null,
      );
    const deleteItem = vi
      .fn<DesktopBridge["deleteItem"]>()
      .mockRejectedValue(
        new DesktopBridgeError("核心拒绝删除：条目仍被引用。", "core_error"),
      );
    const bridge = createBridgeStub({ searchItems, getItem, deleteItem });

    render(<App bridge={bridge} />);
    await openLibrary(user);
    await screen.findByText("2 条");

    await user.click(screen.getByRole("button", { name: "删除条目：第一条" }));
    await user.click(screen.getByRole("button", { name: "确认删除：第一条" }));

    expect(deleteItem).toHaveBeenCalledWith("item-1");
    const errorMessage = await screen.findByText(
      "核心拒绝删除：条目仍被引用。",
    );
    expect(errorMessage).toHaveAttribute("role", "alert");

    expect(screen.getByRole("button", { name: "笔记：第一条" })).toBeInTheDocument();
    const card = screen
      .getByRole("button", { name: "笔记：第一条" })
      .closest("li") as HTMLElement;
    expect(within(card).getByRole("alert")).toHaveTextContent(
      "核心拒绝删除：条目仍被引用。",
    );
    expect(
      screen.getByRole("button", { name: "确认删除：第一条" }),
    ).toBeInTheDocument();
    expect(searchItems).toHaveBeenCalledTimes(1);
  });

  it("删除按钮可键盘聚焦，确认/取消只保留一个确认", async () => {
    const user = userEvent.setup();
    const items = [makeItem("item-1", "条目一"), makeItem("item-2", "条目二")];
    const deleteItem = vi
      .fn<DesktopBridge["deleteItem"]>()
      .mockResolvedValue({ itemId: "item-2" });
    const bridge = createBridgeStub({
      searchItems: vi.fn<DesktopBridge["searchItems"]>().mockResolvedValue({
        items,
        total: 2,
        query: "",
      }),
      getItem: vi
        .fn<DesktopBridge["getItem"]>()
        .mockImplementation(
          async (id) => items.find((item) => item.id === id) ?? null,
        ),
      deleteItem,
    });

    render(<App bridge={bridge} />);
    await openLibrary(user);
    await screen.findByText("2 条");

    const deleteSecond = screen.getByRole("button", {
      name: "删除条目：条目二",
    });
    deleteSecond.focus();
    expect(deleteSecond).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(screen.getByText("确认删除该条目？")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "笔记：条目一" }),
    ).toHaveAttribute("aria-pressed", "true");

    await user.click(deleteSecond);
    expect(screen.queryByText("确认删除该条目？")).not.toBeInTheDocument();

    await user.click(deleteSecond);
    await user.click(screen.getByRole("button", { name: "删除条目：条目一" }));
    expect(screen.getAllByText("确认删除该条目？")).toHaveLength(1);
    expect(
      screen.queryByRole("button", { name: "确认删除：条目二" }),
    ).not.toBeInTheDocument();
    const confirmFirst = screen.getByRole("button", {
      name: "确认删除：条目一",
    });
    confirmFirst.focus();
    expect(confirmFirst).toHaveFocus();

    await user.click(screen.getByRole("button", { name: "取消" }));
    expect(screen.queryByText("确认删除该条目？")).not.toBeInTheDocument();
    expect(deleteItem).not.toHaveBeenCalled();

    await user.click(deleteSecond);
    const confirmSecond = screen.getByRole("button", {
      name: "确认删除：条目二",
    });
    await user.click(confirmSecond);
    expect(deleteItem).toHaveBeenCalledWith("item-2");
    await waitFor(() =>
      expect(screen.queryByText("确认删除该条目？")).not.toBeInTheDocument(),
    );
  });

  it("搜索框按 Tab 焦点进入结果，↑/↓ 切换游标，Enter 打开详情并记录历史", async () => {
    const user = userEvent.setup();
    const bridge = createTwoHitBridge();
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "命中");
    const first = await screen.findByRole("button", { name: "笔记：第一条命中" });
    const second = screen.getByRole("button", { name: "笔记：第二条命中" });

    // Tab：焦点从搜索框直接进入第一条结果
    await user.tab();
    expect(document.activeElement).toBe(first);

    // ↓：游标移到第二条；只移动游标不写搜索历史
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(second);
    expect(second).toHaveAttribute("aria-current", "true");
    expect(bridge.recordSearchHistory).not.toHaveBeenCalled();

    // Enter：打开详情模态窗并记录一条搜索历史（与点击一致）
    await user.keyboard("{Enter}");
    const dialog = await screen.findByRole("dialog", {
      name: /条目详情：第二条命中/,
    });
    expect(
      within(dialog).getByRole("heading", { name: "第二条命中" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(bridge.recordSearchHistory).toHaveBeenCalledTimes(1),
    );
    expect(bridge.recordSearchHistory).toHaveBeenCalledWith(
      expect.objectContaining({ query: "命中", clickedItemId: "hit-2" }),
    );
  });

  it("无结果或输入法合成态时 Tab 不被拦截", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "没有命中");
    expect(
      await screen.findByText(/本地索引暂未直接命中/),
    ).toBeInTheDocument();

    // 无结果：保持浏览器原生顺序，焦点落到「清除搜索」
    await user.tab();
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "清除搜索" }),
    );

    // 输入法合成态（候选翻页用的 Tab）：不抢焦点
    await user.click(input);
    fireEvent.keyDown(input, { key: "Tab", isComposing: true });
    expect(document.activeElement).toBe(input);
  });

  it("筛选弹层展开时 Tab 保持原生顺序，不进入结果区", async () => {
    const user = userEvent.setup();
    const bridge = createTwoHitBridge();
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "命中");
    await screen.findByRole("button", { name: "笔记：第一条命中" });

    await user.click(screen.getByRole("button", { name: "检索模式与筛选" }));
    await user.click(input);
    await user.tab();

    // 焦点按原生顺序落到「清除搜索」，而不是第一条结果
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "清除搜索" }),
    );
  });
});

describe("App 详情返回卡片列表", () => {
  beforeEach(() => {
    window.localStorage.clear();
    markOnboardingSeen();
  });

  it("详情里按退格键返回结果列表，焦点回到选中的那张卡片", async () => {
    const user = userEvent.setup();
    const bridge = createTwoHitBridge();
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "命中");
    await user.click(
      await screen.findByRole("button", { name: "笔记：第二条命中" }),
    );
    await screen.findByRole("dialog", { name: /条目详情：第二条命中/ });

    fireEvent.keyDown(document.activeElement ?? document.body, {
      key: "Backspace",
    });

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: /条目详情：/ }),
      ).not.toBeInTheDocument(),
    );
    const returned = screen.getByRole("button", { name: "笔记：第二条命中" });
    await waitFor(() => expect(returned).toHaveFocus());
    expect(returned).toHaveAttribute("aria-current", "true");
  });

  it("详情里按鼠标后退键同样返回列表并回到选中卡片", async () => {
    const user = userEvent.setup();
    const bridge = createTwoHitBridge();
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "命中");
    await user.click(
      await screen.findByRole("button", { name: "笔记：第一条命中" }),
    );
    await screen.findByRole("dialog", { name: /条目详情：第一条命中/ });

    fireEvent.mouseDown(document.body, { button: 3 });

    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: /条目详情：/ }),
      ).not.toBeInTheDocument(),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "笔记：第一条命中" }),
      ).toHaveFocus(),
    );
  });
});

describe("App 初次打开使用说明", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("首次打开全屏五页展示使用说明且无跳转按钮，完成后写入 localStorage 并可从侧栏重开", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    const { container, unmount } = render(<App bridge={bridge} />);

    const guide = await screen.findByRole("dialog", { name: "信息流使用说明" });
    expect(guide).toHaveClass("onboarding-screen");
    expect(container.querySelector(".onboarding-backdrop")).toBeNull();
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBeNull();

    // 第 1 页：欢迎页，只有「下一页」
    expect(within(guide).getByText("1 / 5")).toBeInTheDocument();
    expect(
      within(guide)
        .getAllByRole("button")
        .map((btn) => btn.textContent?.trim()),
    ).toEqual(["下一页"]);

    // 第 2 页：API 设置（可选），支持直接点击「下一页」跳过
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("2 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "连接 AI 模型与联网抓取（可选）",
      }),
    ).toBeInTheDocument();

    // 第 3 页：依赖下载（可选），支持直接点击「下一页」跳过
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("3 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "按需下载本地离线模型（可选）",
      }),
    ).toBeInTheDocument();

    // 第 4 页：直接拖入文件就可以使用，只有「上一页」「下一页」
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("4 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", { name: "直接拖入文件就可以使用" }),
    ).toBeInTheDocument();
    expect(
      within(guide)
        .getAllByRole("button")
        .map((btn) => btn.textContent?.trim()),
    ).toEqual(["上一页", "下一页"]);

    // 第 5 页：使用快捷键或在应用里搜索，只有「上一页」「开始使用」
    await user.click(within(guide).getByRole("button", { name: "下一页" }));
    expect(within(guide).getByText("5 / 5")).toBeInTheDocument();
    expect(
      within(guide).getByRole("heading", {
        name: "使用快捷键或在应用里搜索",
      }),
    ).toBeInTheDocument();
    expect(
      within(guide)
        .getAllByRole("button")
        .map((btn) => btn.textContent?.trim()),
    ).toEqual(["上一页", "开始使用"]);

    await user.click(within(guide).getByRole("button", { name: "开始使用" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "信息流使用说明" }),
      ).not.toBeInTheDocument(),
    );
    expect(window.localStorage.getItem(ONBOARDING_STORAGE_KEY)).toBe("seen");

    // 再次挂载主窗口不再自动打开
    unmount();
    render(<App bridge={bridge} />);
    expect(
      screen.queryByRole("dialog", { name: "信息流使用说明" }),
    ).not.toBeInTheDocument();

    // 从左侧栏底部「使用说明」随时重开全屏五页引导
    const drawer = screen.getByRole("complementary", { name: "搜索历史侧栏" });
    await user.click(within(drawer).getByRole("button", { name: "使用说明" }));
    const reopened = await screen.findByRole("dialog", {
      name: "信息流使用说明",
    });
    expect(within(reopened).getByText("1 / 5")).toBeInTheDocument();
  });
});

describe("App 主题切换与侧栏操作布局", () => {
  beforeEach(() => {
    window.localStorage.clear();
    document.documentElement.removeAttribute("data-theme");
    markOnboardingSeen();
  });

  it("深浅色切换按钮位于主舞台右上角、不在左侧栏内，点击切换全局主题", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);

    const drawer = await screen.findByRole("complementary", {
      name: "搜索历史侧栏",
    });
    expect(
      within(drawer).queryByRole("button", { name: /切换到(深色|浅色)模式/ }),
    ).not.toBeInTheDocument();

    expect(
      within(drawer).getByRole("button", { name: "任务中心" }),
    ).toBeInTheDocument();
    expect(
      within(drawer).getByRole("button", { name: "设置" }),
    ).toBeInTheDocument();
    expect(
      within(drawer).getByRole("button", { name: "使用说明" }),
    ).toBeInTheDocument();

    const toggle = screen.getByRole("button", { name: "切换到深色模式" });
    expect(toggle).toHaveClass("stage-theme-toggle");

    await user.click(toggle);
    expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
    expect(
      screen.getByRole("button", { name: "切换到浅色模式" }),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "切换到浅色模式" }));
    expect(document.documentElement.getAttribute("data-theme")).toBe("light");
  });
});

describe("App 统一输入台（搜索 + 收入 + 密码识别）", () => {
  beforeEach(() => {
    window.localStorage.clear();
    markOnboardingSeen();
  });

  it("空态主页统一输入台支持左侧四档开关记忆与多行 Ctrl+Enter 直接收入", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    const { unmount } = render(<App bridge={bridge} />);

    // 首次默认自动识别，切换后记住上一次档位
    expect(
      screen.getByRole("radio", { name: "自动识别" }),
    ).toHaveAttribute("aria-checked", "true");

    await user.click(screen.getByRole("radio", { name: "添加信息" }));
    expect(window.localStorage.getItem("inflow.omni.mode")).toBe("capture_text");

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    fireEvent.change(input, { target: { value: "工作周报\n本周完成统一输入台。" } });
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });

    expect(await screen.findByText(/已收入「工作周报」/)).toBeInTheDocument();

    unmount();
    render(<App bridge={bridge} />);
    expect(
      screen.getByRole("radio", { name: "添加信息" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("自动识别类密码弹出确认框，确认后走 captureSecret 且拒绝后继续走搜索", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: true });
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    fireEvent.change(input, { target: { value: "办公网密码：Kx9#mP2q" } });

    const confirmRegion = screen.getByRole("region", { name: "密码识别确认" });
    expect(confirmRegion).toHaveTextContent("办公网");

    await user.click(screen.getByRole("button", { name: "确认为密码" }));
    expect(input).toHaveValue("办公网");
    expect(screen.getByLabelText("密码")).toHaveValue("Kx9#mP2q");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(await screen.findByText(/已收入「办公网」/)).toBeInTheDocument();

    // 拒绝密码后回退正常搜索并命中 Mock 种子数据
    fireEvent.change(input, { target: { value: "Tauri pwd: Abc1#999" } });
    expect(screen.getByRole("region", { name: "密码识别确认" })).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "不是密码，继续其他判断" }),
    );
    expect(
      screen.queryByRole("region", { name: "密码识别确认" }),
    ).not.toBeInTheDocument();

    // 改回搜索 Tauri 验证常规搜索不受影响
    await user.clear(input);
    await user.type(input, "Tauri");
    expect(
      await screen.findByRole("button", {
        name: /^网页：Tauri 2 桌面壳的职责边界$/,
      }),
    ).toBeInTheDocument();
  });

  it("Agent 无命中结果页输入密码触发确认框时，旧结果区「＋ 收入这条内容」按钮立即隐藏且不调用 captureText", async () => {
    const user = userEvent.setup();
    const captureText = vi.fn<DesktopBridge["captureText"]>();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-empty", sessionId: "session-empty" });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue({
        runId: "run-empty",
        cursor: 1,
        events: [{ type: "text", text: "暂未找到相关记录。" }],
        done: true,
        result: {
          sessionId: "session-empty",
          mode: "llm",
          status: "answered",
          answer: "暂未找到相关记录。",
          steps: 1,
          citations: [],
        },
      });
    const bridge = createBridgeStub({
      captureText,
      agentStart,
      agentEvents,
    });
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "零命中查询{Enter}");
    expect(
      await screen.findByRole("button", { name: "＋ 收入这条内容" }),
    ).toBeInTheDocument();

    fireEvent.change(input, { target: { value: "生产库密码：Kx9#mP2q" } });
    expect(
      screen.getByRole("region", { name: "密码识别确认" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "＋ 收入这条内容" }),
    ).not.toBeInTheDocument();
    expect(captureText).not.toHaveBeenCalled();
  });

  it("确认密码后退格删除描述直至为空不会停止录入或清空密码，重写描述后可正常提交", async () => {
    const user = userEvent.setup();
    const captureSecret = vi
      .fn<DesktopBridge["captureSecret"]>()
      .mockResolvedValue({
        item: {
          ...makeItem("sec-backspace", "新办公网", "新办公网"),
          securityLevel: "private",
          hasSecret: true,
        },
        jobId: null,
      });
    const bridge = createBridgeStub({ captureSecret });
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    fireEvent.change(input, { target: { value: "办公网密码：Kx9#mP2q" } });
    await user.click(screen.getByRole("button", { name: "确认为密码" }));
    expect(input).toHaveValue("办公网");
    expect(screen.getByLabelText("密码")).toHaveValue("Kx9#mP2q");

    // 逐字退格删光自动提取的描述，仍保持在密码录入态且已填入密码完好保留。
    await user.type(input, "{Backspace}{Backspace}{Backspace}");
    expect(input).toHaveValue("");
    expect(screen.getByLabelText("密码")).toHaveValue("Kx9#mP2q");
    expect(
      screen.getByRole("button", { name: "收入信息库" }),
    ).toBeInTheDocument();

    // 重新录入新描述并提交
    await user.type(input, "新办公网");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(captureSecret).toHaveBeenCalledWith({
      description: "新办公网",
      secret: "Kx9#mP2q",
      title: undefined,
      cloudPolicy: "cloud_allowed",
    });

    const toast = await screen.findByTestId("capture-toast");
    expect(toast).toHaveTextContent("已收入「新办公网」");
    expect(toast).not.toHaveTextContent("Kx9#mP2q");
  });

  it("纯高置信密钥确认或手动添加密码档下，单字退格清空描述同样保持录入态且清除按钮始终可用", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false });
    render(<App bridge={bridge} />);

    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    fireEvent.change(input, { target: { value: "sk-proj-AbCdEf1234567890" } });
    await user.click(screen.getByRole("button", { name: "确认为密码" }));
    expect(input).toHaveValue("");
    expect(screen.getByLabelText("密码")).toHaveValue(
      "sk-proj-AbCdEf1234567890",
    );

    // 输入 1 个字写错了再按退格删回空，不应退出密码录入态
    await user.type(input, "错{Backspace}");
    expect(input).toHaveValue("");
    expect(screen.getByLabelText("密码")).toHaveValue(
      "sk-proj-AbCdEf1234567890",
    );

    // 清空密码后即使描述和密码都为空，仍显示清除按钮并可显式退出
    await user.clear(screen.getByLabelText("密码"));
    expect(screen.getByLabelText("密码")).toHaveValue("");
    await user.click(screen.getByRole("button", { name: "清除搜索" }));
    expect(screen.queryByLabelText("密码")).not.toBeInTheDocument();

    // 手动「添加密码」档位退格清空描述同样不丢密码、不退出
    await user.click(screen.getByRole("radio", { name: "添加密码" }));
    await user.type(screen.getByLabelText("密码"), "ManualSecret#1");
    await user.type(input, "临{Backspace}");
    expect(input).toHaveValue("");
    expect(screen.getByLabelText("密码")).toHaveValue("ManualSecret#1");
  });

  it("主窗口添加信息成功弹出 Tips 并支持点击「查看」与「关闭提示」，失败时弹出错误 Tips", async () => {
    const user = userEvent.setup();
    const savedItem = makeItem("toast-item-1", "发布检查清单", "完成回归检查");
    const captureText = vi
      .fn<DesktopBridge["captureText"]>()
      .mockResolvedValueOnce({ item: savedItem, jobId: "job-toast-1" })
      .mockRejectedValueOnce(
        new DesktopBridgeError("写入本地数据库失败。", "storage_error"),
      );
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(savedItem);
    const bridge = createBridgeStub({ captureText, getItem });

    render(<App bridge={bridge} />);

    await user.click(screen.getByRole("radio", { name: "添加信息" }));
    const input = screen.getByLabelText("搜索本地信息或按 Enter 问 Agent");
    await user.type(input, "发布检查清单");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));

    const successToast = await screen.findByTestId("capture-toast");
    expect(successToast).toHaveAttribute("data-tone", "success");
    expect(successToast).toHaveAttribute("role", "status");
    expect(successToast).toHaveTextContent("已收入「发布检查清单」");

    // 点击 Tips 上的「查看」打开详情模态窗并自动收起 Tips
    await user.click(within(successToast).getByRole("button", { name: "查看" }));
    expect(await screen.findByTestId("item-detail")).toHaveTextContent(
      "完成回归检查",
    );
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "关闭条目详情" }));

    // 再次提交失败时弹出错误 Tips，并可手动关闭
    await user.type(input, "再次提交触发失败");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    const errorToast = await screen.findByTestId("capture-toast");
    expect(errorToast).toHaveAttribute("data-tone", "error");
    expect(errorToast).toHaveAttribute("role", "alert");
    expect(errorToast).toHaveTextContent("写入本地数据库失败。");

    await user.click(within(errorToast).getByRole("button", { name: "关闭提示" }));
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });

  it("设置页手动同步外部订阅后立即刷新主界面信息库列表", async () => {
    const user = userEvent.setup();
    const bridge = new MockDesktopBridge({ seed: false, latencyMs: 0 });
    render(<App bridge={bridge} />);

    // 关闭首次使用说明（若有）或直接打开设置
    const skipIntro = screen.queryByRole("button", { name: "完成引导" });
    if (skipIntro) {
      await user.click(skipIntro);
    }

    await user.click(screen.getByRole("button", { name: "设置" }));
    const dialog = await screen.findByRole("dialog", { name: "设置" });
    await user.click(within(dialog).getByRole("tab", { name: /外部订阅/ }));

    await user.click(await screen.findByTestId("sub-add-btn"));
    await user.type(
      screen.getByTestId("sub-form-url"),
      "https://weekly.example.com/feed.xml",
    );
    await user.type(screen.getByTestId("sub-form-name"), "Engineering Weekly");
    await user.click(screen.getByTestId("sub-form-save"));

    const subs = await bridge.listSubscriptions();
    expect(subs).toHaveLength(1);
    await user.click(await screen.findByTestId(`sub-sync-${subs[0].id}`));
    expect(await screen.findByTestId("sub-notice")).toHaveTextContent(
      "新增收入 1 条",
    );

    await user.click(screen.getByRole("button", { name: "关闭设置" }));
    // 进入信息库工作台并确认新订阅条目已刷新可见，无需再手动刷新页面
    await user.type(
      screen.getByLabelText("搜索本地信息或按 Enter 问 Agent"),
      "Engineering Weekly",
    );
    expect(
      await screen.findByText(/Engineering Weekly — 新文章摘要/),
    ).toBeInTheDocument();
  });
});
