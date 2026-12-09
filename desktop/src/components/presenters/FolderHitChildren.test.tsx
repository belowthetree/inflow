import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  FolderEntryDto,
  FolderEntryPageDto,
  HybridSearchHit,
} from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import { FolderHitChildren } from "./FolderHitChildren";

function makeHit(overrides: Partial<HybridSearchHit> = {}): HybridSearchHit {
  return {
    itemId: "folder-1",
    documentId: "doc-folder-1",
    chunkId: "chunk-folder-1",
    title: "项目资料",
    primaryType: "folder",
    category: "文件夹",
    tags: [],
    snippet: "演示文件夹",
    score: 0.8,
    updatedAt: "2026-12-08T10:00:00.000Z",
    sourceLocator: null,
    sourceKind: "folder",
    sourceLocation: "E:\\Demo\\Project",
    cloudPolicy: "local_only",
    securityLevel: "normal",
    hasSecret: false,
    format: "folder",
    ...overrides,
  };
}

function makeEntry(overrides: Partial<FolderEntryDto> = {}): FolderEntryDto {
  return {
    id: "entry-1",
    relativePath: "README.md",
    parentPath: "",
    name: "README.md",
    entryKind: "file",
    extension: "md",
    formatFamily: "doc",
    sizeBytes: 3200,
    childCount: 0,
    mtime: "2026-01-02T03:04:05.000Z",
    depth: 1,
    importanceRank: 1000,
    sampleStatus: "sampled",
    excerpt: "项目入口与快速了解",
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
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function childNames(region: HTMLElement): string[] {
  return Array.from(
    region.querySelectorAll<HTMLElement>(".folder-hit-child-name"),
  ).map((node) => node.textContent ?? "");
}

function childKinds(region: HTMLElement): string[] {
  return Array.from(
    region.querySelectorAll<HTMLElement>(".folder-hit-child-kind"),
  ).map((node) => node.textContent ?? "");
}

function threeEntries(): FolderEntryDto[] {
  return [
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
      excerpt: "## 架构设计\n记录模块职责与交互流程。",
    }),
  ];
}

describe("FolderHitChildren 文件夹匹配子项展开区", () => {
  it("按当前搜索词查询整份快照（不传 parentPath），加载后展示 dir/file、名称与相对路径", async () => {
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(makePage(threeEntries()));
    const bridge = createBridgeStub({ listFolderEntries });

    render(<FolderHitChildren bridge={bridge} hit={makeHit()} query="  设计  " />);

    // 初次渲染为加载态
    expect(
      screen.getByText("正在检索文件夹匹配子项…"),
    ).toBeInTheDocument();

    const region = await screen.findByRole("region", {
      name: "文件夹「项目资料」匹配子项",
    });
    expect(
      await within(region).findByText("匹配「设计」的子项"),
    ).toBeInTheDocument();

    expect(listFolderEntries).toHaveBeenCalledTimes(1);
    expect(listFolderEntries).toHaveBeenCalledWith({
      itemId: "folder-1",
      search: "设计",
      limit: 12,
      sort: "importance",
    });

    expect(childKinds(region)).toEqual(["文件", "文件夹", "文件"]);
    expect(childNames(region)).toEqual(["README.md", "docs", "design.md"]);
    expect(within(region).getByText("docs/design.md")).toBeInTheDocument();
    expect(
      within(region).getByText("## 架构设计 记录模块职责与交互流程。"),
    ).toBeInTheDocument();
    expect(within(region).getByText("共 3 项")).toBeInTheDocument();
  });

  it("空查询时省略 search 字段，空结果显示独立空态", async () => {
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(makePage([]));
    const bridge = createBridgeStub({ listFolderEntries });

    render(<FolderHitChildren bridge={bridge} hit={makeHit()} query="   " />);

    expect(
      await screen.findByText("该文件夹暂无可展示的子项。"),
    ).toBeInTheDocument();
    expect(listFolderEntries).toHaveBeenCalledWith({
      itemId: "folder-1",
      search: undefined,
      limit: 12,
      sort: "importance",
    });
    expect(screen.getByText("文件夹内容")).toBeInTheDocument();
  });

  it("total 超过 12 时最多渲染 12 项并明示只显示前 12 项", async () => {
    const entries = Array.from({ length: 13 }, (_, index) =>
      makeEntry({
        id: `entry-${index}`,
        relativePath: `file-${index}.md`,
        name: `file-${index}.md`,
        excerpt: undefined,
      }),
    );
    const bridge = createBridgeStub({
      listFolderEntries: vi
        .fn<DesktopBridge["listFolderEntries"]>()
        .mockResolvedValue(makePage(entries, 20)),
    });

    render(<FolderHitChildren bridge={bridge} hit={makeHit()} query="file" />);

    const region = await screen.findByRole("region", {
      name: "文件夹「项目资料」匹配子项",
    });
    await within(region).findByText(
      "共 20 项，仅显示前 12 项",
    );
    expect(region.querySelectorAll(".folder-hit-child")).toHaveLength(12);
    expect(
      within(region).getByText(
        "仅显示前 12 项（共 20 项），可继续输入关键词缩小范围。",
      ),
    ).toBeInTheDocument();
  });

  it("长摘要截断展示，无摘要的条目不多渲染摘要节点", async () => {
    const longExcerpt = "架构说明".repeat(40);
    const bridge = createBridgeStub({
      listFolderEntries: vi
        .fn<DesktopBridge["listFolderEntries"]>()
        .mockResolvedValue(
          makePage([
            makeEntry({ excerpt: longExcerpt }),
            makeEntry({
              id: "entry-2",
              relativePath: "cover.png",
              name: "cover.png",
              excerpt: undefined,
            }),
          ]),
        ),
    });

    render(<FolderHitChildren bridge={bridge} hit={makeHit()} query="架构" />);

    const region = await screen.findByRole("region", {
      name: "文件夹「项目资料」匹配子项",
    });
    const excerpts = Array.from(
      region.querySelectorAll<HTMLElement>(".folder-hit-child-excerpt"),
    );
    expect(excerpts).toHaveLength(1);
    expect(excerpts[0]?.textContent).toHaveLength(121);
    expect(excerpts[0]?.textContent?.endsWith("…")).toBe(true);
  });

  it("读取失败展示真实错误并可重试恢复", async () => {
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockRejectedValueOnce(new Error("磁盘未就绪"))
      .mockResolvedValueOnce(makePage(threeEntries()));
    const bridge = createBridgeStub({ listFolderEntries });
    const user = userEvent.setup();

    render(<FolderHitChildren bridge={bridge} hit={makeHit()} query="设计" />);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("磁盘未就绪");
    expect(listFolderEntries).toHaveBeenCalledTimes(1);

    await user.click(within(alert).getByRole("button", { name: "重试" }));

    expect(
      await screen.findByText("项目入口与快速了解"),
    ).toBeInTheDocument();
    expect(listFolderEntries).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("查询变化会丢弃迟到响应，新查询只展示自己的结果", async () => {
    const first = deferred<FolderEntryPageDto>();
    const second = deferred<FolderEntryPageDto>();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    const bridge = createBridgeStub({ listFolderEntries });

    const { rerender } = render(
      <FolderHitChildren bridge={bridge} hit={makeHit()} query="旧词" />,
    );
    expect(
      screen.getByText("正在检索文件夹匹配子项…"),
    ).toBeInTheDocument();

    rerender(
      <FolderHitChildren bridge={bridge} hit={makeHit()} query="新词" />,
    );
    expect(listFolderEntries).toHaveBeenCalledTimes(2);
    expect(listFolderEntries).toHaveBeenLastCalledWith({
      itemId: "folder-1",
      search: "新词",
      limit: 12,
      sort: "importance",
    });

    await act(async () => {
      second.resolve(
        makePage([makeEntry({ id: "new", name: "new.md", relativePath: "new.md" })]),
      );
    });
    expect(
      await screen.findByText("项目入口与快速了解"),
    ).toBeInTheDocument();

    // 旧查询的响应现在才到：不得覆盖新查询的结果。
    await act(async () => {
      first.resolve(
        makePage([
          makeEntry({
            id: "old",
            name: "old.md",
            relativePath: "old.md",
            excerpt: "旧查询摘要",
          }),
        ]),
      );
    });
    expect(screen.queryByText("old.md")).not.toBeInTheDocument();
    expect(screen.queryByText("旧查询摘要")).not.toBeInTheDocument();
    expect(screen.getByText("项目入口与快速了解")).toBeInTheDocument();
  });

  it("卸载后到达的响应不再写入任何状态", async () => {
    const pending = deferred<FolderEntryPageDto>();
    const bridge = createBridgeStub({
      listFolderEntries: vi
        .fn<DesktopBridge["listFolderEntries"]>()
        .mockReturnValue(pending.promise),
    });

    const { unmount } = render(
      <FolderHitChildren bridge={bridge} hit={makeHit()} query="设计" />,
    );
    unmount();

    await act(async () => {
      pending.resolve(makePage(threeEntries()));
    });
    expect(bridge.listFolderEntries).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("README.md")).not.toBeInTheDocument();
  });

  it("子项行可聚焦（tabIndex=-1）并标记所属文件夹；加载结束时回调 onSettled", async () => {
    const onSettled = vi.fn();
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockResolvedValue(makePage(threeEntries()));
    const bridge = createBridgeStub({ listFolderEntries });

    render(
      <FolderHitChildren
        bridge={bridge}
        hit={makeHit()}
        query="设计"
        onSettled={onSettled}
      />,
    );

    const region = await screen.findByRole("region", {
      name: "文件夹「项目资料」匹配子项",
    });
    await within(region).findByText("design.md");

    const rows = Array.from(
      region.querySelectorAll<HTMLElement>("[data-folder-child]"),
    );
    expect(rows).toHaveLength(3);
    expect(rows.map((row) => row.tabIndex)).toEqual([-1, -1, -1]);
    expect(region).toHaveAttribute("data-folder-children", "folder-1");

    expect(onSettled).toHaveBeenCalledTimes(1);
    expect(onSettled.mock.calls[0]?.[0]).toBe(region);
  });

  it("加载失败时同样回调 onSettled（结果流据此放弃落焦）", async () => {
    const onSettled = vi.fn();
    const bridge = createBridgeStub({
      listFolderEntries: vi
        .fn<DesktopBridge["listFolderEntries"]>()
        .mockRejectedValue(new Error("磁盘未就绪")),
    });

    render(
      <FolderHitChildren
        bridge={bridge}
        hit={makeHit()}
        query="设计"
        onSettled={onSettled}
      />,
    );

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("磁盘未就绪");
    expect(onSettled).toHaveBeenCalledTimes(1);
    expect(onSettled.mock.calls[0]?.[0]).toBe(
      screen.getByRole("region", { name: "文件夹「项目资料」匹配子项" }),
    );
  });
});
