import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  CategorySummary,
  LibraryItem,
  NarrativeSummary,
} from "../../bridge/types";
import type { LibraryCollectionsController } from "../../hooks/useLibraryCollections";
import { createBridgeStub } from "../../test/bridgeStub";
import { LibraryPage } from "./LibraryPage";
import type { LibraryPageLibrary } from "./LibraryPage";

function makeItem(
  id: string,
  title: string,
  overrides: Partial<LibraryItem> = {},
): LibraryItem {
  return {
    id,
    title,
    primaryType: "note",
    content: `${title} 的正文`,
    tags: [],
    source: { kind: "text", label: "测试" },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    saveMode: "inline",
    createdAt: "2026-12-01T10:00:00.000Z",
    updatedAt: "2026-12-01T10:00:00.000Z",
    revision: 1,
    ...overrides,
  };
}

function makeNarrative(
  overrides: Partial<NarrativeSummary> = {},
): NarrativeSummary {
  return {
    id: "narrative-1",
    title: "让本地知识库真正可用",
    purposeKey: "product",
    purpose: "产品迭代",
    summary: "从数据契约到浏览体验，这组记录指向同一个目标。",
    status: "active",
    origin: "agent",
    algorithmVersion: 1,
    revision: 1,
    itemIds: [],
    createdAt: "2026-12-01T10:00:00.000Z",
    updatedAt: "2026-12-01T10:00:00.000Z",
    ...overrides,
  };
}

function makeLibrary(
  overrides: Partial<LibraryPageLibrary> = {},
): LibraryPageLibrary {
  const base: LibraryPageLibrary = {
    query: "",
    setQuery: vi.fn(),
    items: [],
    total: 0,
    listState: "ready",
    listError: null,
    loadedOnce: true,
    selectedId: null,
    selectedItem: null,
    detailState: "idle",
    detailError: null,
    selectItem: vi.fn(),
    openItem: vi.fn(),
    captureText: vi.fn(async (input: { text: string; title?: string }) => ({
      item: makeItem("captured-item", input.title ?? "新条目"),
      jobId: null,
    })),
    deleteItem: vi.fn(async () => undefined),
    refresh: vi.fn(),
    reloadSelected: vi.fn(),
    retryDetail: vi.fn(),
    view: "categories",
    setView: vi.fn(),
    category: null,
    setCategory: vi.fn(),
  };
  return { ...base, ...overrides };
}

function makeCollections(
  overrides: Partial<LibraryCollectionsController> = {},
): LibraryCollectionsController {
  const base: LibraryCollectionsController = {
    categories: [],
    categoriesState: "ready",
    categoriesError: null,
    narratives: [],
    narrativesState: "idle",
    narrativesError: null,
    refresh: vi.fn(),
    refreshCategories: vi.fn(),
    refreshNarratives: vi.fn(),
  };
  return { ...base, ...overrides };
}

interface PageOptions {
  bridge?: DesktopBridge;
  library?: LibraryPageLibrary;
  collections?: LibraryCollectionsController;
  isMock?: boolean;
  picking?: boolean;
  onPickFiles?: () => void;
}

function renderPage(options: PageOptions = {}) {
  const bridge = options.bridge ?? createBridgeStub();
  const library = options.library ?? makeLibrary();
  const collections = options.collections ?? makeCollections();
  const onPickFiles = options.onPickFiles ?? vi.fn();
  const view = render(
    <LibraryPage
      bridge={bridge}
      library={library}
      collections={collections}
      savedHint="已保存"
      isMock={options.isMock ?? true}
      picking={options.picking ?? false}
      pickerError={null}
      fileDropMessage={null}
      fileDropError={null}
      onPickFiles={onPickFiles}
    />,
  );
  return { ...view, bridge, library, collections, onPickFiles };
}

describe("LibraryPage 三视图", () => {
  it("分类视图显示核心计数，点击类别写回 controller", async () => {
    const user = userEvent.setup();
    const setCategory = vi.fn();
    const categories: CategorySummary[] = [
      { name: "产品与研发", count: 4 },
      { name: "学习与笔记", count: 3 },
    ];
    const { collections } = renderPage({
      library: makeLibrary({ setCategory, total: 7 }),
      collections: makeCollections({ categories }),
    });

    const sidebar = screen.getByRole("complementary", { name: "分类列表" });
    expect(
      within(sidebar).getByRole("button", { name: /全部分类/ }),
    ).toHaveAttribute("aria-pressed", "true");

    const product = within(sidebar).getByRole("button", {
      name: /产品与研发/,
    });
    expect(within(product).getByText("4")).toBeInTheDocument();

    await user.click(product);
    expect(setCategory).toHaveBeenCalledWith("产品与研发");
    expect(collections.refreshCategories).not.toHaveBeenCalled();
  });

  it("选中类别后不拿类别内数量冒充全部分类总数", () => {
    renderPage({
      library: makeLibrary({ category: "产品与研发", total: 4 }),
      collections: makeCollections({
        categories: [
          { name: "产品与研发", count: 4 },
          { name: "学习与笔记", count: 3 },
        ],
      }),
    });

    const sidebar = screen.getByRole("complementary", { name: "分类列表" });
    const all = within(sidebar).getByRole("button", { name: "全部分类" });
    expect(within(all).queryByText("4")).not.toBeInTheDocument();
  });

  it("分类读取失败时显示真实错误并可单独重试", async () => {
    const user = userEvent.setup();
    const refreshCategories = vi.fn();
    renderPage({
      collections: makeCollections({
        categoriesState: "error",
        categoriesError: "分类读取失败",
        refreshCategories,
      }),
    });

    expect(screen.getByText("分类读取失败")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试分类" }));
    expect(refreshCategories).toHaveBeenCalledTimes(1);
  });

  it("选中类别时空态说明该类别没有条目", () => {
    renderPage({
      library: makeLibrary({ category: "产品与研发", view: "categories" }),
      collections: makeCollections({
        categories: [{ name: "产品与研发", count: 0 }],
      }),
    });

    expect(
      screen.getByText("“产品与研发”下还没有条目"),
    ).toBeInTheDocument();
  });

  it("全部视图不渲染分类栏，保留列表与详情", () => {
    renderPage({ library: makeLibrary({ view: "all" }) });

    expect(
      screen.queryByRole("complementary", { name: "分类列表" }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("region", { name: "条目结果" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("region", { name: "条目详情" }),
    ).toBeInTheDocument();
  });

  it("页签支持方向键与 Home/End 切换视图", async () => {
    const user = userEvent.setup();
    const setView = vi.fn();
    renderPage({ library: makeLibrary({ view: "categories", setView }) });

    const categoriesTab = screen.getByRole("tab", { name: "分类浏览" });
    expect(categoriesTab).toHaveAttribute("aria-selected", "true");
    categoriesTab.focus();

    await user.keyboard("{ArrowRight}");
    expect(setView).toHaveBeenCalledWith("narratives");

    await user.keyboard("{Home}");
    expect(setView).toHaveBeenLastCalledWith("all");

    await user.keyboard("{End}");
    expect(setView).toHaveBeenLastCalledWith("narratives");
  });

  it("切换视图把新视图写回 controller", async () => {
    const user = userEvent.setup();
    const setView = vi.fn();
    renderPage({ library: makeLibrary({ view: "categories", setView }) });

    await user.click(screen.getByRole("tab", { name: "叙事浏览" }));
    expect(setView).toHaveBeenCalledWith("narratives");
  });

  it("叙事视图默认选中首条，按 itemIds 读取成员并可跳回条目", async () => {
    const user = userEvent.setup();
    const openItem = vi.fn();
    const first = makeItem("item-a", "条目甲");
    const second = makeItem("item-b", "条目乙");
    const getItem = vi.fn(async (id: string) => {
      if (id === first.id) {
        return first;
      }
      if (id === second.id) {
        return second;
      }
      return null;
    });
    const narratives = [
      makeNarrative({
        id: "narrative-1",
        title: "产品叙事",
        itemIds: [first.id, second.id],
      }),
      makeNarrative({
        id: "narrative-2",
        title: "旅行叙事",
        purpose: "旅行计划",
        status: "stale",
        summary: "七天慢旅行。",
        itemIds: [],
      }),
    ];

    renderPage({
      bridge: createBridgeStub({ getItem }),
      library: makeLibrary({ view: "narratives", openItem }),
      collections: makeCollections({
        narratives,
        narrativesState: "ready",
      }),
    });

    expect(
      screen.getByPlaceholderText("搜索叙事标题、用途或摘要"),
    ).toBeInTheDocument();
    const firstCard = screen.getByRole("button", { name: /产品叙事/ });
    expect(firstCard).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: /旅行叙事/ })).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    expect(getItem).toHaveBeenCalledWith("item-a");
    expect(getItem).toHaveBeenCalledWith("item-b");
    expect(await screen.findByText("条目甲")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "打开成员条目：条目甲" }),
    );
    expect(openItem).toHaveBeenCalledWith("item-a");

    await user.click(screen.getByRole("button", { name: /旅行叙事/ }));
    expect(
      screen.getByRole("button", { name: /旅行叙事/ }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      within(screen.getByRole("region", { name: "叙事详情" })).getByRole(
        "heading",
        { name: "旅行叙事" },
      ),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.queryByText("条目甲")).not.toBeInTheDocument(),
    );
  });

  it("叙事成员缺失时如实显示，不伪造条目", async () => {
    const item = makeItem("item-a", "条目甲");
    const getItem = vi.fn(async (id: string) =>
      id === item.id ? item : null,
    );
    renderPage({
      bridge: createBridgeStub({ getItem }),
      library: makeLibrary({ view: "narratives" }),
      collections: makeCollections({
        narrativesState: "ready",
        narratives: [
          makeNarrative({ itemIds: ["item-a", "item-missing"] }),
        ],
      }),
    });

    expect(await screen.findByText("条目甲")).toBeInTheDocument();
    expect(screen.getByText("条目已不可用")).toBeInTheDocument();
    expect(
      screen.getByText(/成员可能已被删除；重跑流水线后会重新计算叙事成员。/),
    ).toBeInTheDocument();
  });

  it("叙事成员读取失败时可重试", async () => {
    const user = userEvent.setup();
    const getItem = vi
      .fn<DesktopBridge["getItem"]>()
      .mockRejectedValue(new Error("核心连接中断"));
    renderPage({
      bridge: createBridgeStub({ getItem }),
      library: makeLibrary({ view: "narratives" }),
      collections: makeCollections({
        narrativesState: "ready",
        narratives: [makeNarrative({ itemIds: ["item-a"] })],
      }),
    });

    expect(await screen.findByText("核心连接中断")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试成员" }));
    await waitFor(() =>
      expect(getItem.mock.calls.length).toBeGreaterThanOrEqual(2),
    );
  });

  it("叙事关键词无结果时给出空态并可清除搜索", async () => {
    const user = userEvent.setup();
    const setQuery = vi.fn();
    renderPage({
      library: makeLibrary({ view: "narratives", query: "不存在的词", setQuery }),
      collections: makeCollections({
        narrativesState: "ready",
        narratives: [makeNarrative({ title: "产品叙事" })],
      }),
    });

    const emptyState = screen
      .getByText("没有找到匹配的叙事")
      .closest(".empty-state") as HTMLElement;
    expect(emptyState).not.toBeNull();

    await user.click(
      within(emptyState).getByRole("button", { name: "清除搜索" }),
    );
    expect(setQuery).toHaveBeenCalledWith("");
  });

  it("叙事读取失败时显示错误与重试", async () => {
    const user = userEvent.setup();
    const refreshNarratives = vi.fn();
    renderPage({
      library: makeLibrary({ view: "narratives" }),
      collections: makeCollections({
        narrativesState: "error",
        narrativesError: "叙事读取失败",
        refreshNarratives,
      }),
    });

    expect(screen.getByText("叙事读取失败")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "重试叙事" }));
    expect(refreshNarratives).toHaveBeenCalledTimes(1);
  });

  it("没有叙事时提示运行流水线生成", () => {
    renderPage({
      library: makeLibrary({ view: "narratives" }),
      collections: makeCollections({ narrativesState: "ready", narratives: [] }),
    });

    expect(screen.getByText("还没有叙事")).toBeInTheDocument();
    expect(
      screen.getByText(/配置可用的流水线模型，再重跑解析流水线/),
    ).toBeInTheDocument();
  });

  it("叙事状态给出中文标签，未知状态保留原文", () => {
    renderPage({
      library: makeLibrary({ view: "narratives" }),
      collections: makeCollections({
        narrativesState: "ready",
        narratives: [
          makeNarrative({ id: "n-1", title: "有效叙事", status: "active" }),
          makeNarrative({ id: "n-2", title: "过期叙事", status: "stale" }),
          makeNarrative({
            id: "n-3",
            title: "未知叙事",
            status: "reviewing",
          }),
        ],
      }),
    });

    // “有效”同时出现在首条卡片和默认详情里，断言至少渲染一处。
    expect(screen.getAllByText("有效").length).toBeGreaterThan(0);
    expect(screen.getByText("已过期")).toBeInTheDocument();
    expect(screen.getByText("reviewing")).toBeInTheDocument();
  });

  it("收入抽屉默认关闭，打开后可提交文本并刷新集合", async () => {
    const user = userEvent.setup();
    const captureText = vi.fn(async () => ({
      item: makeItem("new-item", "新条目"),
      jobId: null,
    }));
    const refresh = vi.fn();
    const { collections } = renderPage({
      library: makeLibrary({ captureText }),
      collections: makeCollections({ refresh }),
    });

    const toggle = screen.getByRole("button", { name: "收入条目" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByLabelText("内容")).not.toBeInTheDocument();

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByLabelText("内容")).toBeInTheDocument();

    await user.type(screen.getByLabelText("内容"), "周一会议纪要");
    await user.click(screen.getByRole("button", { name: "收入信息库" }));

    await waitFor(() => expect(captureText).toHaveBeenCalledTimes(1));
    expect(captureText).toHaveBeenCalledWith({
      text: "周一会议纪要",
      title: undefined,
    });
    expect(collections.refresh).toHaveBeenCalledTimes(1);
    expect(await screen.findByText(/已收入「新条目」/)).toBeInTheDocument();
  });

  it("非 Mock 模式抽屉内提供文件选择，Mock 模式不提供", async () => {
    const user = userEvent.setup();
    const onPickFiles = vi.fn();
    const { unmount } = renderPage({ isMock: false, onPickFiles });

    await user.click(screen.getByRole("button", { name: "收入条目" }));
    await user.click(screen.getByRole("button", { name: "选择文件…" }));
    expect(onPickFiles).toHaveBeenCalledTimes(1);

    unmount();
    renderPage({ isMock: true });
    await user.click(screen.getByRole("button", { name: "收入条目" }));
    expect(
      screen.queryByRole("button", { name: "选择文件…" }),
    ).not.toBeInTheDocument();
  });

  it("条目数量文案兼容旧语义", () => {
    const { unmount } = renderPage({
      library: makeLibrary({ total: 3, loadedOnce: true }),
    });
    expect(screen.getByText("3 条")).toBeInTheDocument();
    unmount();

    renderPage({
      library: makeLibrary({ total: 1, query: "悬浮球", loadedOnce: true }),
    });
    expect(screen.getByText("1 条匹配")).toBeInTheDocument();
  });

  it("叙事视图的数量文案是“N 条叙事”", () => {
    renderPage({
      library: makeLibrary({ view: "narratives" }),
      collections: makeCollections({
        narrativesState: "ready",
        narratives: [makeNarrative({ id: "n-1" }), makeNarrative({ id: "n-2" })],
      }),
    });
    expect(screen.getByText("2 条叙事")).toBeInTheDocument();
  });
});

describe("LibraryPage controller 契约", () => {
  it("保留删除与重试回调透传给 ItemList", async () => {
    const user = userEvent.setup();
    const deleteItem = vi.fn(async () => undefined);
    const refreshCategories = vi.fn();
    const item = makeItem("item-1", "待删除条目");
    const { collections } = renderPage({
      library: makeLibrary({
        items: [item],
        total: 1,
        selectedId: item.id,
        selectedItem: item,
        detailState: "ready",
        deleteItem,
      }),
      collections: makeCollections({ refreshCategories }),
    });

    await user.click(screen.getByRole("button", { name: "删除条目：待删除条目" }));
    await user.click(screen.getByRole("button", { name: "确认删除：待删除条目" }));
    expect(deleteItem).toHaveBeenCalledWith("item-1");
    await waitFor(() => expect(refreshCategories).toHaveBeenCalledTimes(1));
    expect(collections.refreshCategories).toHaveBeenCalledTimes(1);
  });
});
