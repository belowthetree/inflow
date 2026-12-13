import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useRef, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  FolderEntryDto,
  FolderEntryPageDto,
  HybridSearchHit,
} from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import type { ResultViewMode } from "../../hooks/useSearchWorkspace";
import {
  SearchResultFeed,
  focusHitCard,
  focusResultNavigation,
} from "./SearchResultFeed";

function makeHit(overrides: Partial<HybridSearchHit> = {}): HybridSearchHit {
  return {
    itemId: "item-1",
    documentId: "doc-1",
    chunkId: "chunk-1",
    title: "测试条目",
    primaryType: "note",
    category: null,
    tags: [],
    snippet: "正文摘录片段",
    score: 0.9,
    updatedAt: "2026-12-08T10:00:00.000Z",
    sourceLocator: null,
    cloudPolicy: "local_only",
    securityLevel: "normal",
    hasSecret: false,
    ...overrides,
  };
}

function makeImageHit(itemId: string, title: string): HybridSearchHit {
  return makeHit({
    itemId,
    title,
    primaryType: "image",
    format: "image",
    assetPreview: {
      assetId: `${itemId}-asset`,
      mimeType: "image/png",
      originalName: `${itemId}.png`,
      sizeBytes: 2048,
      previewKind: "image",
    },
  });
}

/** 当前渲染出的导航按钮（媒体瓦片或结果卡主按钮），按 DOM 顺序。 */
function navNodes(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>("[data-hit-nav]"));
}

interface HarnessProps {
  hits: HybridSearchHit[];
  viewMode?: ResultViewMode;
  onSelectHit?: (hit: HybridSearchHit) => void;
  bridge?: DesktopBridge;
  onOpenDetails?: (hit: HybridSearchHit) => void;
  onFolderExpanded?: (hit: HybridSearchHit) => void;
  query?: string;
}

/** 受控外壳：与主窗口 / 快速搜索浮窗一样把 activeHitId 交给 useState 管理。 */
function Harness({
  hits,
  viewMode = "list",
  onSelectHit = vi.fn(),
  bridge,
  onOpenDetails,
  onFolderExpanded,
  query = "测试",
}: HarnessProps) {
  const [activeHitId, setActiveHitId] = useState<string | null>(null);
  const resultsRef = useRef<HTMLDivElement | null>(null);
  return (
    <>
      <input id="harness-input" aria-label="搜索" />
      <button
        type="button"
        onClick={() => focusResultNavigation(resultsRef.current)}
      >
        进入结果
      </button>
      <SearchResultFeed
        hits={hits}
        runtime="mock"
        viewMode={viewMode}
        loading={false}
        error={null}
        degraded={false}
        degradedReason={null}
        query={query}
        selectedItemId={null}
        containerRef={resultsRef}
        activeHitId={activeHitId}
        onActiveHitChange={setActiveHitId}
        onFocusInput={() => document.getElementById("harness-input")?.focus()}
        onSelectHit={onSelectHit}
        bridge={bridge}
        onOpenDetails={onOpenDetails}
        onFolderExpanded={onFolderExpanded}
        onRetry={vi.fn()}
        onAskAgent={vi.fn()}
        onFilterCategory={vi.fn()}
        onFilterTag={vi.fn()}
      />
    </>
  );
}

const HIT_A = makeHit({ itemId: "a", title: "条目 A" });
const HIT_B = makeHit({ itemId: "b", title: "条目 B" });
const HIT_C = makeHit({ itemId: "c", title: "条目 C" });

describe("SearchResultFeed 键盘导航", () => {
  it("roving tabindex 只让游标结果可 Tab 到达，↑/↓ 到首末条停住、Home/End 跳首末条", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, HIT_B, HIT_C]} />);

    const nodes = navNodes();
    expect(nodes.map((node) => node.dataset.hitNav)).toEqual(["a", "b", "c"]);
    // 无游标时第一条是 Tab 入口，其余不占 Tab 顺序；此时没有卡片处于选中态
    expect(nodes.map((node) => node.tabIndex)).toEqual([0, -1, -1]);
    expect(nodes.map((node) => node.getAttribute("aria-current"))).toEqual([
      null,
      null,
      null,
    ]);
    expect(document.querySelectorAll(".hit-card.is-active")).toHaveLength(0);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    expect(document.activeElement).toBe(nodes[0]);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(nodes[1]);
    expect(nodes[1]).toHaveAttribute("aria-current", "true");
    expect(nodes[0]).not.toHaveAttribute("aria-current");

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(nodes[2]);

    // 末条按 ↓ 停住，不再回首条
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(nodes[2]);
    expect(nodes[2]).toHaveAttribute("aria-current", "true");

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(nodes[1]);

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(nodes[0]);

    // 首条按 ↑ 停住，不再去末条
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(nodes[0]);
    expect(nodes[0]).toHaveAttribute("aria-current", "true");

    await user.keyboard("{End}");
    expect(document.activeElement).toBe(nodes[2]);

    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(nodes[0]);

    await user.keyboard("{End}");
    expect(document.activeElement).toBe(nodes[2]);
    expect(nodes.map((node) => node.tabIndex)).toEqual([-1, -1, 0]);
  });

  it("游标卡的选中态常驻：选中即高亮，焦点离开结果区后仍保留", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, HIT_B, HIT_C]} />);

    const cards = Array.from(
      document.querySelectorAll<HTMLElement>(".hit-card"),
    );
    expect(cards).toHaveLength(3);
    expect(
      cards.some((card) => card.classList.contains("is-active")),
    ).toBe(false);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    expect(cards[0]).toHaveClass("is-active");

    await user.keyboard("{ArrowDown}");
    expect(cards[1]).toHaveClass("is-active");
    expect(cards[0]).not.toHaveClass("is-active");

    // 焦点移到搜索框：游标卡的选中态仍保留
    const input = screen.getByLabelText("搜索");
    await user.click(input);
    expect(document.activeElement).toBe(input);
    expect(cards[1]).toHaveClass("is-active");
    expect(cards[0]).not.toHaveClass("is-active");
    expect(cards[1].querySelector("[data-hit-nav]")).toHaveAttribute(
      "aria-current",
      "true",
    );
  });

  it("智能混排的媒体瓦片排在结果卡之前并纳入导航序列", async () => {
    const user = userEvent.setup();
    render(
      <Harness
        hits={[
          makeImageHit("img-1", "图片 A"),
          makeImageHit("img-2", "图片 B"),
          makeHit({ itemId: "note-1", title: "笔记 C" }),
        ]}
        viewMode="auto"
      />,
    );

    expect(navNodes().map((node) => node.dataset.hitNav)).toEqual([
      "img-1",
      "img-2",
      "note-1",
    ]);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    expect(document.activeElement).toBe(navNodes()[0]);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[1]);
    // 游标瓦片同样带常驻选中态
    expect(navNodes()[1]).toHaveClass("is-active");
    expect(navNodes()[0]).not.toHaveClass("is-active");

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[2]);

    // 从最后一张结果卡继续按 ↓ 停在原地，不再回到第一张媒体瓦片
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[2]);
    expect(navNodes()[2].closest(".hit-card")).toHaveClass("is-active");
  });

  it("只移动游标不打开条目，Enter 打开当前游标，带修饰键的方向键不拦截", async () => {
    const user = userEvent.setup();
    const onSelectHit = vi.fn();
    render(<Harness hits={[HIT_A, HIT_B]} onSelectHit={onSelectHit} />);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    await user.keyboard("{ArrowDown}");
    expect(onSelectHit).not.toHaveBeenCalled();

    fireEvent.keyDown(document.activeElement as HTMLElement, {
      key: "ArrowDown",
      ctrlKey: true,
    });
    expect(document.activeElement).toBe(navNodes()[1]);

    await user.keyboard("{Enter}");
    expect(onSelectHit).toHaveBeenCalledTimes(1);
    expect(onSelectHit.mock.calls[0]?.[0]?.itemId).toBe("b");
  });

  it("结果刷新让游标节点卸载时恢复焦点，结果清空则回搜索框", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Harness hits={[HIT_A, HIT_B]} />);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[1]);

    // 当前游标条目从结果里消失：焦点落到 body 后恢复到剩下的第一条
    rerender(<Harness hits={[HIT_A]} />);
    expect(navNodes().map((node) => node.dataset.hitNav)).toEqual(["a"]);
    expect(document.activeElement).toBe(navNodes()[0]);

    // 结果被清空：没有可落焦的结果，焦点回退到搜索框
    rerender(<Harness hits={[]} />);
    expect(document.activeElement).toBe(screen.getByLabelText("搜索"));
  });

  it("没有结果区或没有结果时 focusResultNavigation 返回 false", () => {
    expect(focusResultNavigation(null)).toBe(false);
    expect(focusResultNavigation(document.createElement("div"))).toBe(false);
  });
});

function makeFolderHit(
  itemId: string,
  title: string,
): HybridSearchHit {
  return makeHit({
    itemId,
    documentId: `doc-${itemId}`,
    chunkId: `chunk-${itemId}`,
    title,
    primaryType: "folder",
    format: "folder",
    sourceKind: "folder",
    sourceLocation: "E:\\Demo\\Project",
  });
}

function makeEntry(overrides: Partial<FolderEntryDto> = {}): FolderEntryDto {
  return {
    id: "entry-readme",
    relativePath: "docs/README.md",
    parentPath: "docs",
    name: "README.md",
    entryKind: "file",
    extension: "md",
    formatFamily: "doc",
    sizeBytes: 3200,
    childCount: 0,
    mtime: "2026-01-02T03:04:05.000Z",
    depth: 2,
    importanceRank: 1000,
    sampleStatus: "sampled",
    excerpt: "项目入口文档",
    isPreviewableImage: false,
    ...overrides,
  };
}

function makePage(
  entries: FolderEntryDto[],
  total = entries.length,
): FolderEntryPageDto {
  return { snapshotId: "snapshot-1", entries, total };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function folderMainButton(itemId: string): HTMLElement {
  const node = document.querySelector<HTMLElement>(
    `[data-hit-nav="${itemId}"]`,
  );
  if (!node) {
    throw new Error(`没有找到 ${itemId} 的结果卡主按钮`);
  }
  return node;
}

function folderRegion(title: string): HTMLElement | null {
  return screen.queryByRole("region", {
    name: `文件夹「${title}」匹配子项`,
  });
}

describe("SearchResultFeed 文件夹展开与详情按钮", () => {
  const FOLDER_A = makeFolderHit("folder-a", "资料 A");
  const FOLDER_B = makeFolderHit("folder-b", "资料 B");

  it("鼠标点击文件夹主按钮在卡片下方向下展开匹配子项，不触发 onSelectHit", async () => {
    const user = userEvent.setup();
    const onSelectHit = vi.fn();
    const onFolderExpanded = vi.fn();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(
        makePage([
          makeEntry(),
          makeEntry({
            id: "entry-docs",
            relativePath: "docs/",
            parentPath: "",
            name: "docs",
            entryKind: "dir",
            formatFamily: "dir",
            childCount: 2,
            depth: 1,
            importanceRank: 80,
            excerpt: undefined,
          }),
        ]),
      );
    const bridge = createBridgeStub({ listFolderEntries });

    render(
      <Harness
        hits={[FOLDER_A, HIT_A]}
        bridge={bridge}
        onSelectHit={onSelectHit}
        onFolderExpanded={onFolderExpanded}
      />,
    );

    const main = folderMainButton("folder-a");
    expect(main).toHaveAttribute("aria-expanded", "false");
    expect(main).not.toHaveAttribute("aria-controls");
    expect(folderMainButton("a")).not.toHaveAttribute("aria-expanded");
    expect(folderRegion("资料 A")).not.toBeInTheDocument();

    await user.click(main);

    expect(onFolderExpanded).toHaveBeenCalledTimes(1);
    expect(onFolderExpanded.mock.calls[0]?.[0]?.itemId).toBe("folder-a");
    expect(onSelectHit).not.toHaveBeenCalled();
    expect(main).toHaveAttribute("aria-expanded", "true");
    const regionId = main.getAttribute("aria-controls");
    expect(regionId).toBe("folder-hit-children-folder-a");

    const region = document.getElementById(regionId ?? "");
    expect(region).not.toBeNull();
    expect(region).toHaveAttribute("aria-label", "文件夹「资料 A」匹配子项");
    expect(await within(region!).findByText("README.md")).toBeInTheDocument();
    expect(within(region!).getByText("docs")).toBeInTheDocument();
    expect(listFolderEntries).toHaveBeenCalledWith({
      itemId: "folder-a",
      search: "测试",
      limit: 12,
      sort: "importance",
    });

    // 结果卡仍在原位置：展开区作为卡片下方的兄弟节点、在下一张卡片之前。
    const cards = Array.from(
      document.querySelectorAll<HTMLElement>("[data-hit-nav]"),
    );
    expect(cards.map((node) => node.dataset.hitNav)).toEqual([
      "folder-a",
      "a",
    ]);
    expect(
      main.compareDocumentPosition(region!) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // 再次点击同一主按钮：收起，不重复回调 onFolderExpanded，也不打开详情。
    await user.click(main);
    expect(folderRegion("资料 A")).not.toBeInTheDocument();
    expect(main).toHaveAttribute("aria-expanded", "false");
    expect(onFolderExpanded).toHaveBeenCalledTimes(1);
    expect(onSelectHit).not.toHaveBeenCalled();

    // 普通卡主按钮仍是原来的 onSelectHit。
    await user.click(folderMainButton("a"));
    expect(onSelectHit).toHaveBeenCalledWith(
      expect.objectContaining({ itemId: "a" }),
    );
  });

  it("文件夹主按钮 Enter 展开；详情按钮直接打开文件夹详情且不展开/收起", async () => {
    const user = userEvent.setup();
    const onSelectHit = vi.fn();
    const onOpenDetails = vi.fn();
    const onFolderExpanded = vi.fn();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(makePage([makeEntry()]));
    const bridge = createBridgeStub({ listFolderEntries });

    render(
      <Harness
        hits={[FOLDER_A, FOLDER_B]}
        bridge={bridge}
        onSelectHit={onSelectHit}
        onOpenDetails={onOpenDetails}
        onFolderExpanded={onFolderExpanded}
      />,
    );

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    const mainA = folderMainButton("folder-a");
    expect(document.activeElement).toBe(mainA);

    await user.keyboard("{Enter}");
    expect(onFolderExpanded).toHaveBeenCalledTimes(1);
    expect(onFolderExpanded.mock.calls[0]?.[0]?.itemId).toBe("folder-a");
    expect(onSelectHit).not.toHaveBeenCalled();
    expect(mainA).toHaveAttribute("aria-expanded", "true");
    expect(folderRegion("资料 A")).not.toBeNull();

    // 展开后焦点落到第一个匹配子项
    const firstRow =
      folderRegion("资料 A")?.querySelector<HTMLElement>(
        "[data-folder-child]",
      ) ?? null;
    expect(firstRow).not.toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(firstRow));

    // 未展开的文件夹卡：详情按钮直接打开详情，不触发展开。
    await user.click(
      screen.getByRole("button", { name: "查看详情：资料 B" }),
    );
    expect(onOpenDetails).toHaveBeenCalledTimes(1);
    expect(onOpenDetails.mock.calls[0]?.[0]?.itemId).toBe("folder-b");
    expect(onSelectHit).not.toHaveBeenCalled();
    expect(folderMainButton("folder-b")).toHaveAttribute(
      "aria-expanded",
      "false",
    );
    expect(folderRegion("资料 B")).not.toBeInTheDocument();
    expect(folderRegion("资料 A")).not.toBeNull();
    expect(listFolderEntries).toHaveBeenCalledTimes(1);

    // 已展开的文件夹卡：详情按钮同样只打开详情，保持展开状态。
    await user.click(
      screen.getByRole("button", { name: "查看详情：资料 A" }),
    );
    expect(onOpenDetails).toHaveBeenCalledTimes(2);
    expect(onOpenDetails.mock.calls[1]?.[0]?.itemId).toBe("folder-a");
    expect(folderRegion("资料 A")).not.toBeNull();
    expect(onSelectHit).not.toHaveBeenCalled();
    expect(onFolderExpanded).toHaveBeenCalledTimes(1);
  });

  it("网格与画廊视图下展开区仍紧跟对应卡片，导航序列只包含主按钮", async () => {
    const user = userEvent.setup();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(makePage([makeEntry()]));
    const bridge = createBridgeStub({ listFolderEntries });
    const { rerender } = render(
      <Harness
        hits={[FOLDER_A, FOLDER_B]}
        viewMode="grid"
        bridge={bridge}
      />,
    );

    await user.click(folderMainButton("folder-a"));
    const gridRegion = document.getElementById("folder-hit-children-folder-a");
    expect(gridRegion).not.toBeNull();
    // 展开区在同一个占位容器内、紧跟在卡片 article 之后，不会成为独立网格单元。
    expect(gridRegion?.previousElementSibling).toHaveClass("hit-card");
    expect(gridRegion?.closest(".hit-card-wrap")).not.toBeNull();
    expect(navNodes().map((node) => node.dataset.hitNav)).toEqual([
      "folder-a",
      "folder-b",
    ]);

    // 详情按钮按 Tab 可达，但不纳入 activeHitId 导航序列。
    const detailButton = screen.getByRole("button", {
      name: "查看详情：资料 A",
    });
    expect(detailButton).not.toHaveAttribute("data-hit-nav");
    expect(detailButton.tabIndex).toBe(0);

    // 切换画廊视图：同一展开状态保留，位置关系不变。
    rerender(
      <Harness
        hits={[FOLDER_A, FOLDER_B]}
        viewMode="gallery"
        bridge={bridge}
      />,
    );
    const galleryRegion = document.getElementById(
      "folder-hit-children-folder-a",
    );
    expect(galleryRegion?.previousElementSibling).toHaveClass("hit-card");
    expect(navNodes().map((node) => node.dataset.hitNav)).toEqual([
      "folder-a",
      "folder-b",
    ]);
  });

  it("未传 onOpenDetails 时详情按钮回退 onSelectHit", async () => {
    const user = userEvent.setup();
    const onSelectHit = vi.fn();
    render(<Harness hits={[HIT_A]} onSelectHit={onSelectHit} />);

    await user.click(
      screen.getByRole("button", { name: "查看详情：条目 A" }),
    );
    expect(onSelectHit).toHaveBeenCalledWith(
      expect.objectContaining({ itemId: "a" }),
    );
  });

  it("查询改变会立即收起并丢弃旧查询的迟到响应；文件夹从结果消失也安全收起", async () => {
    const user = userEvent.setup();
    const first = deferred<FolderEntryPageDto>();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockReturnValueOnce(first.promise)
      .mockResolvedValue(
        makePage([
          makeEntry({
            id: "entry-new",
            name: "new.md",
            relativePath: "new.md",
            excerpt: "新查询摘要",
          }),
        ]),
      );
    const bridge = createBridgeStub({ listFolderEntries });

    const { rerender } = render(
      <Harness
        hits={[FOLDER_A]}
        bridge={bridge}
        query="旧词"
        onFolderExpanded={vi.fn()}
      />,
    );
    await user.click(folderMainButton("folder-a"));
    expect(screen.getByText("正在检索文件夹匹配子项…")).toBeInTheDocument();

    // 查询改变：展开区在下一次渲染就不再被视为展开，避免把旧查询的子项挂到新查询下。
    rerender(
      <Harness
        hits={[FOLDER_A]}
        bridge={bridge}
        query="新词"
        onFolderExpanded={vi.fn()}
      />,
    );
    expect(folderRegion("资料 A")).not.toBeInTheDocument();

    await act(async () => {
      first.resolve(
        makePage([
          makeEntry({
            id: "entry-old",
            name: "old.md",
            relativePath: "old.md",
            excerpt: "旧查询摘要",
          }),
        ]),
      );
    });
    expect(screen.queryByText("old.md")).not.toBeInTheDocument();
    expect(screen.queryByText("旧查询摘要")).not.toBeInTheDocument();

    // 新查询下重新展开：只展示新查询自己的结果。
    await user.click(folderMainButton("folder-a"));
    const region = await screen.findByRole("region", {
      name: "文件夹「资料 A」匹配子项",
    });
    expect(
      await within(region).findByText("新查询摘要"),
    ).toBeInTheDocument();
    expect(listFolderEntries).toHaveBeenLastCalledWith({
      itemId: "folder-a",
      search: "新词",
      limit: 12,
      sort: "importance",
    });

    // 文件夹从结果里消失：展开区随之卸载，不退化成普通卡详情。
    rerender(
      <Harness
        hits={[HIT_A]}
        bridge={bridge}
        query="新词"
        onFolderExpanded={vi.fn()}
      />,
    );
    expect(folderRegion("资料 A")).not.toBeInTheDocument();
  });

  it("展开后焦点落到第一个子项，↑/↓ 在子项间移动且不移动结果卡游标", async () => {
    const user = userEvent.setup();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(
        makePage([
          makeEntry(),
          makeEntry({
            id: "entry-docs",
            relativePath: "docs",
            parentPath: "",
            name: "docs",
            entryKind: "dir",
            formatFamily: "dir",
            childCount: 2,
            depth: 1,
            importanceRank: 80,
            excerpt: undefined,
          }),
          makeEntry({
            id: "entry-design",
            relativePath: "docs/design.md",
            parentPath: "docs",
            name: "design.md",
            depth: 2,
            importanceRank: 600,
          }),
        ]),
      );
    const bridge = createBridgeStub({ listFolderEntries });

    render(<Harness hits={[FOLDER_A, FOLDER_B]} bridge={bridge} />);

    const main = folderMainButton("folder-a");
    await user.click(main);

    const region = await screen.findByRole("region", {
      name: "文件夹「资料 A」匹配子项",
    });
    await within(region).findByText("design.md");
    const rows = Array.from(
      region.querySelectorAll<HTMLElement>("[data-folder-child]"),
    );
    expect(rows).toHaveLength(3);
    // 子项行可聚焦但不占 Tab 顺序
    expect(rows.map((row) => row.tabIndex)).toEqual([-1, -1, -1]);

    // 展开后焦点落到第一个子项
    await waitFor(() => expect(document.activeElement).toBe(rows[0]));

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[1]);
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[2]);

    // 末项按 ↓ 停住
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[2]);

    // 子项内方向键不移动结果卡游标
    expect(main).toHaveAttribute("aria-current", "true");
    expect(folderMainButton("folder-b")).not.toHaveAttribute("aria-current");

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(rows[1]);
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(rows[0]);

    // 首项按 ↑ 回到卡片主按钮
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(main);
  });

  it("子项为空时焦点留在卡片主按钮", async () => {
    const user = userEvent.setup();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(makePage([]));
    const bridge = createBridgeStub({ listFolderEntries });

    render(<Harness hits={[FOLDER_A]} bridge={bridge} />);

    const main = folderMainButton("folder-a");
    await user.click(main);

    expect(
      await screen.findByText("没有匹配「测试」的子文件或子文件夹。"),
    ).toBeInTheDocument();
    expect(document.activeElement).toBe(main);
  });

  it("子项加载期间焦点已移出结果区时不抢焦点", async () => {
    const user = userEvent.setup();
    const pending = deferred<FolderEntryPageDto>();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockReturnValue(pending.promise);
    const bridge = createBridgeStub({ listFolderEntries });

    render(<Harness hits={[FOLDER_A]} bridge={bridge} />);

    await user.click(folderMainButton("folder-a"));
    expect(screen.getByText("正在检索文件夹匹配子项…")).toBeInTheDocument();

    const input = screen.getByLabelText("搜索");
    await user.click(input);

    await act(async () => {
      pending.resolve(makePage([makeEntry()]));
    });

    expect(await screen.findByText("README.md")).toBeInTheDocument();
    expect(document.activeElement).toBe(input);
  });

  it("单个折叠/展开的文件夹卡片按 ↑ 回到主按钮后，再按 ↓ 可重新选回子项", async () => {
    const user = userEvent.setup();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(
        makePage([
          makeEntry({ id: "child-1", name: "木制塔1.glb", relativePath: "Building/Tower/木制塔1.glb" }),
          makeEntry({ id: "child-2", name: "木制塔2.glb", relativePath: "Building/Tower/木制塔2.glb" }),
        ]),
      );
    const bridge = createBridgeStub({ listFolderEntries });

    render(<Harness hits={[FOLDER_A]} bridge={bridge} />);

    const main = folderMainButton("folder-a");
    await user.click(main);

    const region = await screen.findByRole("region", {
      name: "文件夹「资料 A」匹配子项",
    });
    const rows = Array.from(
      region.querySelectorAll<HTMLElement>("[data-folder-child]"),
    );
    expect(rows).toHaveLength(2);
    await waitFor(() => expect(document.activeElement).toBe(rows[0]));

    // 首项按 ↑ 焦点回到文件夹卡主按钮
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(main);

    // 之后按 ↓ 应重新选回第一个子项，并可继续上下移动
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[0]);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[1]);

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(rows[0]);

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(main);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[0]);
  });

  it("多结果下已展开文件夹按 ↓ 先入子项、收起或无子项时切到下一结果卡", async () => {
    const user = userEvent.setup();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValueOnce(makePage([makeEntry({ id: "child-1", name: "塔.md" })]))
      .mockResolvedValueOnce(makePage([]));
    const bridge = createBridgeStub({ listFolderEntries });

    render(<Harness hits={[FOLDER_A, FOLDER_B]} bridge={bridge} />);

    const mainA = folderMainButton("folder-a");
    const mainB = folderMainButton("folder-b");

    await user.click(mainA);
    const region = await screen.findByRole("region", {
      name: "文件夹「资料 A」匹配子项",
    });
    const rows = Array.from(
      region.querySelectorAll<HTMLElement>("[data-folder-child]"),
    );
    await waitFor(() => expect(document.activeElement).toBe(rows[0]));

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(mainA);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(rows[0]);

    // 回到主按钮并再次点击收起，此时按 ↓ 应移动到 FOLDER_B
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(mainA);
    await user.click(mainA);
    expect(folderRegion("资料 A")).not.toBeInTheDocument();

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(mainB);

    // 展开无子项的 FOLDER_B：焦点留主按钮且按 ↑/↓ 回到主卡片导航
    await user.click(mainB);
    expect(
      await screen.findByText("没有匹配「测试」的子文件或子文件夹。"),
    ).toBeInTheDocument();
    expect(document.activeElement).toBe(mainB);

    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(mainA);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(mainB);
  });
});

describe("SearchResultFeed 右键快捷操作", () => {
  const SECRET_HIT = makeHit({
    itemId: "secret-1",
    title: "服务器密码",
    hasSecret: true,
    securityLevel: "private",
  });
  const FILE_HIT = makeHit({
    itemId: "file-1",
    title: "设计稿.png",
    primaryType: "image",
    format: "image",
    sourceKind: "file",
  });

  function cardOf(itemId: string): HTMLElement {
    const card = document.querySelector<HTMLElement>(
      `[data-hit-card="${itemId}"]`,
    );
    if (!card) {
      throw new Error(`card ${itemId} is not rendered`);
    }
    return card;
  }

  function stubClipboard(): ReturnType<typeof vi.fn> {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(window.navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    return writeText;
  }

  it("右键密码卡：拦掉系统菜单、卡片左移并把焦点移入复制按钮", async () => {
    render(<Harness hits={[HIT_A, SECRET_HIT]} bridge={createBridgeStub()} />);

    const card = cardOf("secret-1");
    // fireEvent 返回 false 说明事件被 preventDefault：系统右键菜单被拦掉。
    expect(fireEvent.contextMenu(card)).toBe(false);

    const panel = await screen.findByRole("group", {
      name: "服务器密码 的快捷操作",
    });
    expect(card).toHaveClass("is-quick-open");
    const copy = within(panel).getByRole("button", { name: "复制" });
    expect(
      within(panel).queryByRole("button", { name: "打开" }),
    ).not.toBeInTheDocument();
    expect(document.activeElement).toBe(copy);
  });

  it("右键文件卡：弹出打开与定位两个按钮", async () => {
    render(<Harness hits={[HIT_A, FILE_HIT]} bridge={createBridgeStub()} />);

    expect(fireEvent.contextMenu(cardOf("file-1"))).toBe(false);

    const panel = await screen.findByRole("group", {
      name: "设计稿.png 的快捷操作",
    });
    expect(
      within(panel).getByRole("button", { name: "打开" }),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "定位" }),
    ).toBeInTheDocument();
    expect(
      within(panel).queryByRole("button", { name: "复制" }),
    ).not.toBeInTheDocument();
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "打开" }),
    );
  });

  it("没有可用快捷操作的卡片（纯文本）与没有桥接时保留系统右键菜单", () => {
    const { rerender } = render(
      <Harness hits={[HIT_A]} bridge={createBridgeStub()} />,
    );
    expect(fireEvent.contextMenu(cardOf("a"))).toBe(true);
    expect(screen.queryByRole("group")).not.toBeInTheDocument();

    rerender(<Harness hits={[SECRET_HIT]} />);
    expect(fireEvent.contextMenu(cardOf("secret-1"))).toBe(true);
    expect(screen.queryByRole("group")).not.toBeInTheDocument();
  });

  it("Esc 关闭面板并把焦点与键盘游标都还给这张卡", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, SECRET_HIT]} bridge={createBridgeStub()} />);

    const card = cardOf("secret-1");
    fireEvent.contextMenu(card);
    await screen.findByRole("group", { name: "服务器密码 的快捷操作" });

    await user.keyboard("{Escape}");

    expect(
      screen.queryByRole("group", { name: "服务器密码 的快捷操作" }),
    ).not.toBeInTheDocument();
    expect(card).not.toHaveClass("is-quick-open");
    expect(document.activeElement).toBe(card.querySelector("[data-hit-nav]"));
    expect(card).toHaveClass("is-active");
  });

  it("面板内方向键只移动面板按钮，不移动结果卡游标", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, FILE_HIT]} bridge={createBridgeStub()} />);

    const card = cardOf("file-1");
    fireEvent.contextMenu(card);
    const panel = await screen.findByRole("group", {
      name: "设计稿.png 的快捷操作",
    });
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "打开" }),
    );

    await user.keyboard("{ArrowDown}");

    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "定位" }),
    );
    expect(document.querySelectorAll(".hit-card.is-active")).toHaveLength(1);
    expect(card).toHaveClass("is-active");
  });

  it("点击面板外部关闭面板；焦点原本在面板里时还给卡片", async () => {
    render(<Harness hits={[HIT_A, SECRET_HIT]} bridge={createBridgeStub()} />);

    const card = cardOf("secret-1");
    fireEvent.contextMenu(card);
    await screen.findByRole("group", { name: "服务器密码 的快捷操作" });

    fireEvent.mouseDown(document.body);

    await waitFor(() =>
      expect(screen.queryByRole("group")).not.toBeInTheDocument(),
    );
    expect(document.activeElement).toBe(card.querySelector("[data-hit-nav]"));
  });

  it("换一张卡右键：只保留一个面板，焦点落到新面板", async () => {
    render(
      <Harness
        hits={[HIT_A, SECRET_HIT, FILE_HIT]}
        bridge={createBridgeStub()}
      />,
    );

    fireEvent.contextMenu(cardOf("secret-1"));
    await screen.findByRole("group", { name: "服务器密码 的快捷操作" });

    fireEvent.contextMenu(cardOf("file-1"));

    const panel = await screen.findByRole("group", {
      name: "设计稿.png 的快捷操作",
    });
    expect(
      screen.queryByRole("group", { name: "服务器密码 的快捷操作" }),
    ).not.toBeInTheDocument();
    expect(cardOf("secret-1")).not.toHaveClass("is-quick-open");
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "打开" }),
    );
  });

  it("复制把明文写进剪贴板，DOM 与面板里都不出现明文", async () => {
    const writeText = stubClipboard();
    const bridge = createBridgeStub({
      revealSecret: vi
        .fn<DesktopBridge["revealSecret"]>()
        .mockResolvedValue({ secret: "top-secret-999" }),
    });
    render(<Harness hits={[SECRET_HIT]} bridge={bridge} />);

    fireEvent.contextMenu(cardOf("secret-1"));
    const panel = await screen.findByRole("group", {
      name: "服务器密码 的快捷操作",
    });
    fireEvent.click(within(panel).getByRole("button", { name: "复制" }));

    expect(await within(panel).findByRole("status")).toHaveTextContent(
      "已复制密码到剪贴板",
    );
    expect(writeText).toHaveBeenCalledWith("top-secret-999");
    expect(document.body.textContent ?? "").not.toContain("top-secret-999");
  });

  it("focusHitCard 把焦点落到指定条目卡，找不到时返回 false", () => {
    render(<Harness hits={[HIT_A, HIT_B]} />);

    expect(focusHitCard("b")).toBe(true);
    expect(document.activeElement).toBe(navNodes()[1]);
    expect(focusHitCard("missing")).toBe(false);
    expect(focusHitCard("a", null)).toBe(false);
  });

  it("键盘 → 在已聚焦的卡片上打开面板并把焦点移入第一个按钮", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, SECRET_HIT]} bridge={createBridgeStub()} />);

    const card = cardOf("secret-1");
    const trigger = card.querySelector<HTMLElement>("[data-hit-nav]");
    if (!trigger) {
      throw new Error("缺少卡片主按钮");
    }
    trigger.focus();
    expect(document.activeElement).toBe(trigger);

    await user.keyboard("{ArrowRight}");

    const panel = await screen.findByRole("group", {
      name: "服务器密码 的快捷操作",
    });
    expect(card).toHaveClass("is-quick-open");
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "复制" }),
    );
  });

  it("键盘 → 对没有可用快捷操作的卡片不打开面板，带修饰键也不拦截", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, SECRET_HIT]} bridge={createBridgeStub()} />);

    cardOf("a").querySelector<HTMLElement>("[data-hit-nav]")?.focus();
    await user.keyboard("{ArrowRight}");
    expect(screen.queryByRole("group")).not.toBeInTheDocument();

    cardOf("secret-1").querySelector<HTMLElement>("[data-hit-nav]")?.focus();
    await user.keyboard("{Control>}{ArrowRight}{/Control}");
    expect(screen.queryByRole("group")).not.toBeInTheDocument();

    await user.keyboard("{ArrowRight}");
    expect(
      await screen.findByRole("group", { name: "服务器密码 的快捷操作" }),
    ).toBeInTheDocument();
  });

  it("面板已打开时按 → 不重复打开，方向键仍只移动面板按钮", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, FILE_HIT]} bridge={createBridgeStub()} />);

    cardOf("file-1").querySelector<HTMLElement>("[data-hit-nav]")?.focus();
    await user.keyboard("{ArrowRight}");
    const panel = await screen.findByRole("group", {
      name: "设计稿.png 的快捷操作",
    });
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "打开" }),
    );

    await user.keyboard("{ArrowRight}");
    await user.keyboard("{ArrowDown}");

    expect(screen.getAllByRole("group")).toHaveLength(1);
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "定位" }),
    );
  });

  it("另一张卡的面板已打开时按 → 只保留新卡的面板", async () => {
    const user = userEvent.setup();
    render(
      <Harness
        hits={[HIT_A, SECRET_HIT, FILE_HIT]}
        bridge={createBridgeStub()}
      />,
    );

    fireEvent.contextMenu(cardOf("secret-1"));
    await screen.findByRole("group", { name: "服务器密码 的快捷操作" });

    cardOf("file-1").querySelector<HTMLElement>("[data-hit-nav]")?.focus();
    await user.keyboard("{ArrowRight}");

    const panel = await screen.findByRole("group", {
      name: "设计稿.png 的快捷操作",
    });
    expect(
      screen.queryByRole("group", { name: "服务器密码 的快捷操作" }),
    ).not.toBeInTheDocument();
    expect(document.activeElement).toBe(
      within(panel).getByRole("button", { name: "打开" }),
    );
  });
});
