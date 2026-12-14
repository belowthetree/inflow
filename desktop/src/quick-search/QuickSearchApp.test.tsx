import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { HybridSearchHit, LibraryItem } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import { QuickSearchApp } from "./QuickSearchApp";

const SAMPLE_HIT: HybridSearchHit = {
  itemId: "item-1",
  documentId: "doc-1",
  chunkId: "chunk-1",
  title: "Tauri 架构笔记",
  snippet: "桌面壳通过进程内核心读写本地 SQLite。",
  primaryType: "note",
  format: "markdown",
  sourceKind: "text",
  sourceLocator: null,
  category: "开发",
  tags: ["架构", "tauri"],
  hasSecret: false,
  securityLevel: "normal",
  cloudPolicy: "local_only",
  score: 0.92,
  ftsRank: 1,
  vectorRank: 1,
  vectorSimilarity: 0.91,
  updatedAt: "2026-12-07T10:00:00Z",
};

const SECRET_HIT: HybridSearchHit = {
  ...SAMPLE_HIT,
  itemId: "item-secret",
  documentId: "doc-secret",
  chunkId: "chunk-secret",
  title: "测试服务器密码",
  snippet: "生产环境堡垒机登录说明",
  securityLevel: "private",
  hasSecret: true,
};

const SAMPLE_ITEM: LibraryItem = {
  id: "item-1",
  title: "Tauri 架构笔记",
  primaryType: "note",
  format: "markdown",
  content: "桌面壳通过进程内核心读写本地 SQLite，不启动 Python sidecar。",
  category: "开发",
  tags: ["架构", "tauri"],
  source: { kind: "text", label: "手动输入" },
  securityLevel: "normal",
  cloudPolicy: "local_only",
  hasSecret: false,
  saveMode: "inline",
  createdAt: "2026-12-07T09:00:00Z",
  updatedAt: "2026-12-07T10:00:00Z",
  revision: 1,
};

const SECRET_ITEM: LibraryItem = {
  ...SAMPLE_ITEM,
  id: "item-secret",
  title: "测试服务器密码",
  content: "生产环境堡垒机登录说明",
  securityLevel: "private",
  hasSecret: true,
};

describe("QuickSearchApp 全局快速搜索浮窗", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    window.localStorage.clear();
  });

  it("空态仅渲染搜索框，不渲染结果下拉区、历史侧栏或浏览三卡", async () => {
    const bridge = createBridgeStub();
    render(<QuickSearchApp bridge={bridge} />);

    await waitFor(() => {
      expect(bridge.listCategories).toHaveBeenCalledTimes(1);
    });
    expect(screen.getByRole("search", { name: "快速搜索框" })).toBeInTheDocument();
    expect(screen.queryByTestId("quick-search-dropdown")).not.toBeInTheDocument();
    expect(screen.queryByText("全部条目")).not.toBeInTheDocument();
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
  });

  it("输入关键词实时检索并仅在搜索框下方展示结果，回车触发 Agent 建议且不打开主窗口", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "Tauri",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [SAMPLE_HIT],
      }),
    });

    render(<QuickSearchApp bridge={bridge} />);
    const input = screen.getByRole("searchbox");
    await user.type(input, "Tauri");

    await waitFor(() => {
      expect(screen.getByTestId("quick-search-dropdown")).toBeInTheDocument();
      expect(screen.getByText("Tauri 架构笔记")).toBeInTheDocument();
    });
    expect(bridge.openMainWindow).not.toHaveBeenCalled();

    // 按 Enter 交给 Agent 深度推荐（与主页搜索一致）
    await user.keyboard("{Enter}");
    await waitFor(() => {
      expect(bridge.agentStart).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("agent-recommend-section")).toBeInTheDocument();
    });
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
  });

  it("点击搜索结果在浮窗内展开详情（不打开主窗口），ESC 先返回结果再关闭浮窗", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "Tauri",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [SAMPLE_HIT],
      }),
      getItem: vi.fn().mockResolvedValue(SAMPLE_ITEM),
    });

    render(<QuickSearchApp bridge={bridge} />);
    await user.type(screen.getByRole("searchbox"), "Tauri");

    const hitButton = await screen.findByText("Tauri 架构笔记");
    await user.click(hitButton);

    await waitFor(() => {
      expect(screen.getByTestId("quick-search-detail")).toBeInTheDocument();
    });
    expect(bridge.recordSearchHistory).toHaveBeenCalledTimes(1);
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
    expect(bridge.handoffQuickSearchToMain).not.toHaveBeenCalled();

    // 第一次按 ESC：关闭浮窗内详情返回结果列表
    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(screen.queryByTestId("quick-search-detail")).not.toBeInTheDocument();
    });
    expect(bridge.hideQuickSearch).not.toHaveBeenCalled();

    // 第二次按 ESC：关闭整个快速搜索浮窗
    await user.keyboard("{Escape}");
    expect(bridge.hideQuickSearch).toHaveBeenCalledTimes(1);
  });

  it("输入法合成期间按 ESC 不关闭浮窗，Track B 沙箱透传 ESC 可正常关闭", async () => {
    const bridge = createBridgeStub();
    render(<QuickSearchApp bridge={bridge} />);

    await waitFor(() => {
      expect(bridge.listCategories).toHaveBeenCalledTimes(1);
    });

    fireEvent.keyDown(window, { key: "Escape", isComposing: true });
    expect(bridge.hideQuickSearch).not.toHaveBeenCalled();

    act(() => {
      window.dispatchEvent(new CustomEvent("iw:sandbox-escape"));
    });
    expect(bridge.hideQuickSearch).toHaveBeenCalledTimes(1);
  });

  it("查看密码后按 ESC 关闭浮窗立即清空明文，显式点击在主窗口打开才触发移交", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "密码",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [SECRET_HIT],
      }),
      getItem: vi.fn().mockResolvedValue(SECRET_ITEM),
      revealSecret: vi.fn().mockResolvedValue({ secret: "top-secret-999" }),
    });

    render(<QuickSearchApp bridge={bridge} />);
    await user.type(screen.getByRole("searchbox"), "密码");
    await user.click(await screen.findByText("测试服务器密码"));

    const revealBtn = await screen.findByRole("button", { name: "显示密码" });
    await user.click(revealBtn);
    expect(await screen.findByText("top-secret-999")).toBeInTheDocument();

    // 显式移交至主窗口：先清空明文再调用 handoffQuickSearchToMain
    await user.click(screen.getByRole("button", { name: "在主窗口打开" }));
    expect(screen.queryByText("top-secret-999")).not.toBeInTheDocument();
    expect(bridge.handoffQuickSearchToMain).toHaveBeenCalledWith(
      expect.objectContaining({
        query: "密码",
        itemId: "item-secret",
      }),
    );
  });

  it("快速搜索结果卡片支持直接点击重新分析且不切入详情视图", async () => {
    const user = userEvent.setup();
    const reanalyzeItem = vi.fn().mockResolvedValue({
      item: SECRET_ITEM,
      jobId: "job-quick-re",
      jobType: "process_pipeline",
      alreadyActive: false,
    });
    const bridge = createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "密码",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [SECRET_HIT],
      }),
      reanalyzeItem,
    });

    render(<QuickSearchApp bridge={bridge} />);
    await user.type(screen.getByRole("searchbox"), "密码");

    const reanalyzeBtn = await screen.findByRole("button", { name: "重新分析" });
    await user.click(reanalyzeBtn);

    expect(reanalyzeItem).toHaveBeenCalledWith("item-secret");
    expect(screen.queryByTestId("quick-search-detail")).not.toBeInTheDocument();
    expect(
      await screen.findByRole("button", { name: "已加入分析" }),
    ).toBeInTheDocument();
  });

  it("文件夹卡展开只记录历史、不打开浮窗内联详情，详情按钮仍打开完整详情", async () => {
    const user = userEvent.setup();
    const folderHit: HybridSearchHit = {
      ...SAMPLE_HIT,
      itemId: "folder-1",
      documentId: "doc-folder-1",
      chunkId: "chunk-folder-1",
      title: "项目资料文件夹",
      primaryType: "folder",
      format: "folder",
      sourceKind: "folder",
      sourceLocation: "E:\\Demo\\Project",
      snippet: "演示文件夹",
    };
    const folderItem: LibraryItem = {
      ...SAMPLE_ITEM,
      id: "folder-1",
      title: "项目资料文件夹",
      primaryType: "folder",
      format: "folder",
      source: {
        kind: "folder",
        label: "项目资料文件夹",
        location: "E:\\Demo\\Project",
      },
    };
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue({
        snapshotId: "snapshot-1",
        total: 1,
        entries: [
          {
            id: "entry-design",
            relativePath: "docs/DESIGN.md",
            parentPath: "docs",
            name: "DESIGN.md",
            entryKind: "file",
            extension: "md",
            formatFamily: "doc",
            sizeBytes: 2048,
            childCount: 0,
            mtime: "2026-12-07T10:00:00Z",
            depth: 2,
            importanceRank: 600,
            sampleStatus: "sampled",
            excerpt: "架构设计文档",
            isPreviewableImage: false,
          },
        ],
      });
    const bridge = createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "Tauri",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [folderHit],
      }),
      getItem: vi.fn().mockResolvedValue(folderItem),
      listFolderEntries,
    });

    render(<QuickSearchApp bridge={bridge} />);
    await user.type(screen.getByRole("searchbox"), "Tauri");

    const folderMain = await screen.findByRole("button", {
      name: "文件夹：项目资料文件夹，展开匹配子项",
    });
    await user.click(folderMain);

    // 展开只记录历史：不打开浮窗内联详情，也不打开主窗口。
    expect(bridge.recordSearchHistory).toHaveBeenCalledWith(
      expect.objectContaining({
        query: "Tauri",
        clickedItemId: "folder-1",
      }),
    );
    expect(bridge.getItem).not.toHaveBeenCalled();
    expect(screen.queryByTestId("quick-search-detail")).not.toBeInTheDocument();
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
    expect(listFolderEntries).toHaveBeenCalledWith({
      itemId: "folder-1",
      search: "Tauri",
      limit: 12,
      sort: "importance",
    });
    expect(await screen.findByText("DESIGN.md")).toBeInTheDocument();
    expect(screen.getByText("架构设计文档")).toBeInTheDocument();

    // 详情按钮绕过展开状态，直接走浮窗既有内联详情。
    await user.click(
      screen.getByRole("button", { name: "查看详情：项目资料文件夹" }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("quick-search-detail")).toBeInTheDocument();
    });
    expect(bridge.getItem).toHaveBeenCalledWith("folder-1");
    expect(bridge.recordSearchHistory).toHaveBeenCalledTimes(2);
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
  });

  it("输入框按 Tab 焦点进入下拉结果，↓ 切换游标，Enter 在浮窗内展开详情且 ESC 层级不回归", async () => {
    const user = userEvent.setup();
    const secondHit: HybridSearchHit = {
      ...SAMPLE_HIT,
      itemId: "item-2",
      documentId: "doc-2",
      chunkId: "chunk-2",
      title: "第二条笔记",
    };
    const secondItem: LibraryItem = {
      ...SAMPLE_ITEM,
      id: "item-2",
      title: "第二条笔记",
    };
    const bridge = createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "Tauri",
        mode: "hybrid",
        count: 2,
        degraded: false,
        degradedReason: null,
        hits: [SAMPLE_HIT, secondHit],
      }),
      getItem: vi
        .fn<DesktopBridge["getItem"]>()
        .mockImplementation(async (itemId) =>
          itemId === "item-2" ? secondItem : SAMPLE_ITEM,
        ),
    });

    render(<QuickSearchApp bridge={bridge} />);
    await user.type(screen.getByRole("searchbox"), "Tauri");

    await waitFor(() =>
      expect(document.querySelectorAll("[data-hit-nav]")).toHaveLength(2),
    );
    const navs = Array.from(
      document.querySelectorAll<HTMLElement>("[data-hit-nav]"),
    );

    // Tab：焦点从搜索框直接进入第一条结果
    await user.tab();
    expect(document.activeElement).toBe(navs[0]);

    // ↓：游标移到第二条；只移动游标不写搜索历史
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navs[1]);
    expect(bridge.recordSearchHistory).not.toHaveBeenCalled();

    // Enter：在浮窗内展开详情，不打开主窗口
    await user.keyboard("{Enter}");
    await waitFor(() => {
      expect(screen.getByTestId("quick-search-detail")).toBeInTheDocument();
    });
    expect(bridge.recordSearchHistory).toHaveBeenCalledTimes(1);
    expect(bridge.openMainWindow).not.toHaveBeenCalled();

    // ESC 层级不回归：第一次回结果列表，第二次关闭浮窗
    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(
        screen.queryByTestId("quick-search-detail"),
      ).not.toBeInTheDocument();
    });
    expect(bridge.hideQuickSearch).not.toHaveBeenCalled();
    await user.keyboard("{Escape}");
    expect(bridge.hideQuickSearch).toHaveBeenCalledTimes(1);
  });
});

describe("QuickSearchApp 详情返回卡片列表", () => {
  function detailBridge() {
    return createBridgeStub({
      searchHybrid: vi.fn().mockResolvedValue({
        query: "Tauri",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [SAMPLE_HIT],
      }),
      getItem: vi.fn().mockResolvedValue(SAMPLE_ITEM),
    });
  }

  async function openDetail(
    user: ReturnType<typeof userEvent.setup>,
    bridge: DesktopBridge,
  ) {
    render(<QuickSearchApp bridge={bridge} />);
    await user.type(screen.getByRole("searchbox"), "Tauri");
    await user.click(await screen.findByText("Tauri 架构笔记"));
    await waitFor(() =>
      expect(screen.getByTestId("quick-search-detail")).toBeInTheDocument(),
    );
  }

  it("内联详情里按退格键返回结果列表，焦点回到选中的卡片", async () => {
    const user = userEvent.setup();
    const bridge = detailBridge();
    await openDetail(user, bridge);

    fireEvent.keyDown(document.body, { key: "Backspace" });

    await waitFor(() =>
      expect(
        screen.queryByTestId("quick-search-detail"),
      ).not.toBeInTheDocument(),
    );
    await waitFor(() => {
      const nav = document.querySelector<HTMLElement>(
        '[data-hit-nav="item-1"]',
      );
      expect(nav).not.toBeNull();
      expect(document.activeElement).toBe(nav);
    });
    expect(bridge.hideQuickSearch).not.toHaveBeenCalled();
  });

  it("内联详情里按鼠标后退键同样返回结果列表", async () => {
    const user = userEvent.setup();
    const bridge = detailBridge();
    await openDetail(user, bridge);

    fireEvent.mouseDown(document.body, { button: 3 });

    await waitFor(() =>
      expect(
        screen.queryByTestId("quick-search-detail"),
      ).not.toBeInTheDocument(),
    );
    await waitFor(() => {
      const nav = document.querySelector<HTMLElement>(
        '[data-hit-nav="item-1"]',
      );
      expect(nav).not.toBeNull();
      expect(document.activeElement).toBe(nav);
    });
  });

  it("焦点在搜索框里时退格键不返回（照常删除文字）", async () => {
    const user = userEvent.setup();
    const bridge = detailBridge();
    await openDetail(user, bridge);

    const searchbox = screen.getByRole("searchbox");
    searchbox.focus();
    fireEvent.keyDown(searchbox, { key: "Backspace" });

    expect(screen.getByTestId("quick-search-detail")).toBeInTheDocument();
  });
});

describe("QuickSearchApp 统一收入与密码自动识别", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    window.localStorage.clear();
  });

  it("浮窗内输入密码串弹出确认框不触发搜索，确认加密收入且不打开主窗口", async () => {
    const user = userEvent.setup();
    const searchHybrid = vi.fn<DesktopBridge["searchHybrid"]>();
    const captureSecret = vi
      .fn<DesktopBridge["captureSecret"]>()
      .mockResolvedValue({
        item: SECRET_ITEM,
        jobId: null,
      });
    const bridge = createBridgeStub({ searchHybrid, captureSecret });

    render(<QuickSearchApp bridge={bridge} />);
    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "生产库密码：Kx9#mP2q" } });

    const confirmRegion = screen.getByRole("region", { name: "密码识别确认" });
    expect(confirmRegion).toHaveTextContent("生产库");
    await new Promise((r) => setTimeout(r, 220));
    expect(searchHybrid).not.toHaveBeenCalled();

    // 第一次按 ESC 拒绝确认框，不会关闭整个浮窗
    await user.keyboard("{Escape}");
    expect(bridge.hideQuickSearch).not.toHaveBeenCalled();
    expect(
      screen.queryByRole("region", { name: "密码识别确认" }),
    ).not.toBeInTheDocument();

    // 再次输入密码串并确认保存
    fireEvent.change(input, { target: { value: "测试库密码：Zz8@qW12" } });
    await user.click(screen.getByRole("button", { name: "确认为密码" }));
    expect(input).toHaveValue("测试库");
    expect(screen.getByLabelText("密码")).toHaveValue("Zz8@qW12");

    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(captureSecret).toHaveBeenCalledWith({
      description: "测试库",
      secret: "Zz8@qW12",
      title: undefined,
      cloudPolicy: "cloud_allowed",
    });
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
    expect(await screen.findByRole("status")).toHaveTextContent("已收入「测试服务器密码」");
  });

  it("浮窗内隐藏瞬间清空未提交密码，并支持 Ctrl+Enter 与纯链接收入且不唤起主窗口", async () => {
    const user = userEvent.setup();
    const captureText = vi
      .fn<DesktopBridge["captureText"]>()
      .mockResolvedValue({
        item: SAMPLE_ITEM,
        jobId: "job-1",
      });
    const bridge = createBridgeStub({ captureText });

    render(<QuickSearchApp bridge={bridge} />);

    // 切换到添加密码填写未提交明文后按 ESC 隐藏浮窗，明文立即清除
    await user.click(screen.getByRole("radio", { name: "添加密码" }));
    await user.type(screen.getByLabelText("密码"), "unsaved-secret");
    await user.keyboard("{Escape}");
    expect(bridge.hideQuickSearch).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("密码")).toHaveValue("");

    // 切回自动识别，支持 Ctrl+Enter 直接收入笔记且不打开主窗口
    await user.click(screen.getByRole("radio", { name: "自动识别" }));
    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "浮窗随手记" } });
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });

    await waitFor(() => expect(captureText).toHaveBeenCalledTimes(1));
    expect(captureText).toHaveBeenCalledWith({
      text: "浮窗随手记",
      title: undefined,
      cloudPolicy: undefined,
    });
    expect(bridge.openMainWindow).not.toHaveBeenCalled();
  });

  it("浮窗内 Agent 无命中结果页输入密码弹出确认框时，旧结果区「＋ 收入这条内容」按钮立即隐藏且不调用 captureText", async () => {
    const user = userEvent.setup();
    const captureText = vi.fn<DesktopBridge["captureText"]>();
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({
        runId: "run-qs-empty",
        sessionId: "session-qs-empty",
      });
    const agentEvents = vi
      .fn<DesktopBridge["agentEvents"]>()
      .mockResolvedValue({
        runId: "run-qs-empty",
        cursor: 1,
        events: [{ type: "text", text: "浮窗内暂未命中本地记录。" }],
        done: true,
        result: {
          sessionId: "session-qs-empty",
          mode: "llm",
          status: "answered",
          answer: "浮窗内暂未命中本地记录。",
          steps: 1,
          citations: [],
        },
      });
    const bridge = createBridgeStub({
      captureText,
      agentStart,
      agentEvents,
    });
    render(<QuickSearchApp bridge={bridge} />);

    const input = screen.getByRole("searchbox");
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

  it("浮窗确认密码后退格删除描述直至为空仍保留密码并可重写描述提交", async () => {
    const user = userEvent.setup();
    const captureSecret = vi
      .fn<DesktopBridge["captureSecret"]>()
      .mockResolvedValue({
        item: { ...SECRET_ITEM, title: "预发布库" },
        jobId: null,
      });
    const bridge = createBridgeStub({ captureSecret });

    render(<QuickSearchApp bridge={bridge} />);
    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "测试库密码：Zz8@qW12" } });
    await user.click(screen.getByRole("button", { name: "确认为密码" }));
    expect(input).toHaveValue("测试库");
    expect(screen.getByLabelText("密码")).toHaveValue("Zz8@qW12");

    // 退格删空描述，仍在密码录入态且密码未清空
    await user.type(input, "{Backspace}{Backspace}{Backspace}");
    expect(input).toHaveValue("");
    expect(screen.getByLabelText("密码")).toHaveValue("Zz8@qW12");

    await user.type(input, "预发布库");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(captureSecret).toHaveBeenCalledWith({
      description: "预发布库",
      secret: "Zz8@qW12",
      title: undefined,
      cloudPolicy: "cloud_allowed",
    });

    const toast = await screen.findByTestId("capture-toast");
    expect(toast).toHaveTextContent("已收入「预发布库」");
    expect(toast).not.toHaveTextContent("Zz8@qW12");
  });

  it("浮窗添加信息成功/失败均弹出流内 Tips，支持关闭且隐藏浮窗时立即清空 Tips", async () => {
    const user = userEvent.setup();
    const captureText = vi
      .fn<DesktopBridge["captureText"]>()
      .mockResolvedValueOnce({ item: SAMPLE_ITEM, jobId: "job-1" })
      .mockRejectedValueOnce(
        new DesktopBridgeError("网络连接超时，请重试。", "network_error"),
      );
    const bridge = createBridgeStub({ captureText });

    const { container } = render(<QuickSearchApp bridge={bridge} />);
    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "浮窗快捷记录" } });
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });

    const successToast = await screen.findByTestId("capture-toast");
    expect(
      container.querySelector(".capture-toast-host.is-inline"),
    ).toContainElement(successToast);
    expect(successToast).toHaveAttribute("data-tone", "success");
    expect(successToast).toHaveTextContent("已收入「Tauri 架构笔记」");

    await user.click(within(successToast).getByRole("button", { name: "关闭提示" }));
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    // 再次提交失败，弹出流内错误 Tips
    fireEvent.change(input, { target: { value: "再次触发报错" } });
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });
    const errorToast = await screen.findByTestId("capture-toast");
    expect(errorToast).toHaveAttribute("data-tone", "error");
    expect(errorToast).toHaveAttribute("role", "alert");
    expect(errorToast).toHaveTextContent("网络连接超时，请重试。");

    // 按 Escape 隐藏浮窗，Tips 立即清除
    await user.keyboard("{Escape}");
    expect(bridge.hideQuickSearch).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });
});
