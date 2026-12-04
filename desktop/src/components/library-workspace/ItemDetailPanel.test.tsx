import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  ItemRelationSummary,
  LibraryItem,
  NarrativeSummary,
} from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import { ItemDetailPanel } from "./ItemDetailPanel";

function item(overrides: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: "item-1",
    title: "测试条目",
    primaryType: "note",
    content: "正文",
    tags: [],
    source: { kind: "text", label: "手动输入", location: "inline:item-1" },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    hasSecret: false,
    saveMode: "inline",
    createdAt: "2026-11-26T12:00:00.000000+00:00",
    updatedAt: "2026-11-26T12:00:00.000000+00:00",
    revision: 1,
    ...overrides,
  };
}

const relations: ItemRelationSummary[] = [
  {
    relationId: "rel-1",
    otherItemId: "item-2",
    otherTitle: "架构取舍",
    kind: "shared_tags",
    score: 0.42,
    sharedCategory: "架构",
    sharedTags: ["设计"],
    semanticSimilarity: 0.82,
  },
];

const narratives: NarrativeSummary[] = [
  {
    id: "narrative-1",
    title: "架构取舍的来龙去脉",
    purposeKey: "architecture_review",
    purpose: "用于讨论职责边界。",
    summary: "两条信息记录了同一个架构决策。",
    status: "active",
    origin: "pipeline",
    algorithmVersion: 1,
    revision: 2,
    itemIds: ["item-1", "item-2"],
    createdAt: "2026-12-01T09:00:00.000000+00:00",
    updatedAt: "2026-12-01T10:00:00.000000+00:00",
  },
];

describe("ItemDetailPanel", () => {
  it("把桥接读到的关联与叙事传给详情", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    render(
      <ItemDetailPanel
        bridge={bridge}
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );

    expect(await screen.findByText("架构取舍")).toBeInTheDocument();
    expect(await screen.findByText("架构取舍的来龙去脉")).toBeInTheDocument();
    expect(screen.getByText("用于讨论职责边界。")).toBeInTheDocument();
    expect(relationsForItem).toHaveBeenCalledWith("item-1");
    expect(narrativesForItem).toHaveBeenCalledWith("item-1");
  });

  it("纠错缺省走 bridge.updateItem 并把写后条目回传", async () => {
    const user = userEvent.setup();
    const updateItem = vi
      .fn<DesktopBridge["updateItem"]>()
      .mockImplementation(async (input) =>
        item({
          category: input.category,
          tags: input.tags ?? [],
          revision: input.expectedRevision + 1,
        }),
      );
    const bridge = createBridgeStub({ updateItem });
    const onItemUpdated = vi.fn();

    render(
      <ItemDetailPanel
        bridge={bridge}
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        onItemUpdated={onItemUpdated}
      />,
    );
    await waitFor(() =>
      expect(screen.getByText("暂无关联")).toBeInTheDocument(),
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.type(screen.getByLabelText("分类"), "文档");
    await user.type(screen.getByLabelText("标签（空格分隔）"), "PDF 报告");
    await user.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() =>
      expect(updateItem).toHaveBeenCalledWith({
        itemId: "item-1",
        expectedRevision: 1,
        category: "文档",
        tags: ["PDF", "报告"],
      }),
    );
    expect(onItemUpdated).toHaveBeenCalledWith(
      expect.objectContaining({ id: "item-1", revision: 2, category: "文档" }),
    );
    expect(
      await screen.findByText("已保存，流水线不会再覆盖此分类"),
    ).toBeInTheDocument();
  });

  it("调用方提供的 onUpdateItem 与 editable 覆盖缺省行为", async () => {
    const user = userEvent.setup();
    const updateItem = vi.fn<DesktopBridge["updateItem"]>();
    const onUpdateItem = vi
      .fn()
      .mockResolvedValue(item({ category: "自定义", revision: 2 }));
    const bridge = createBridgeStub({ updateItem });

    const { rerender } = render(
      <ItemDetailPanel
        bridge={bridge}
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        onUpdateItem={onUpdateItem}
      />,
    );

    await user.click(screen.getByRole("button", { name: "编辑分类与标签" }));
    await user.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(onUpdateItem).toHaveBeenCalledTimes(1));
    expect(updateItem).not.toHaveBeenCalled();

    rerender(
      <ItemDetailPanel
        bridge={bridge}
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        editable={false}
      />,
    );
    expect(
      screen.queryByRole("button", { name: "编辑分类与标签" }),
    ).not.toBeInTheDocument();
  });

  it("同一条目被重新读取后关联与叙事也重读一次", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { rerender } = render(
      <ItemDetailPanel
        bridge={bridge}
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );
    await waitFor(() => expect(relationsForItem).toHaveBeenCalledTimes(1));

    // 同 id、新的对象（例如后台任务完成后调用方重读了详情）。
    rerender(
      <ItemDetailPanel
        bridge={bridge}
        item={item({ revision: 2 })}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );
    await waitFor(() => expect(relationsForItem).toHaveBeenCalledTimes(2));
    expect(narrativesForItem).toHaveBeenCalledTimes(2);
  });

  it("密码条目缺省走 bridge.revealSecret 显示明文", async () => {
    const user = userEvent.setup();
    const revealSecret = vi
      .fn<DesktopBridge["revealSecret"]>()
      .mockResolvedValue({ secret: "bridge-secret" });
    const bridge = createBridgeStub({ revealSecret });

    render(
      <ItemDetailPanel
        bridge={bridge}
        item={item({ hasSecret: true })}
        state="ready"
        error={null}
        onRetry={() => {}}
      />,
    );

    await user.click(screen.getByRole("button", { name: "显示密码" }));

    expect(await screen.findByText("bridge-secret")).toBeInTheDocument();
    expect(revealSecret).toHaveBeenCalledWith("item-1");
  });

  it("云策略切换缺省走 bridge.updateItem 并回传写后条目", async () => {
    const user = userEvent.setup();
    const updateItem = vi
      .fn<DesktopBridge["updateItem"]>()
      .mockImplementation(async (input) =>
        item({
          cloudPolicy: "cloud_allowed",
          revision: input.expectedRevision + 1,
        }),
      );
    const bridge = createBridgeStub({ updateItem });
    const onItemUpdated = vi.fn();

    render(
      <ItemDetailPanel
        bridge={bridge}
        item={item()}
        state="ready"
        error={null}
        onRetry={() => {}}
        onItemUpdated={onItemUpdated}
      />,
    );

    await user.click(
      screen.getByRole("checkbox", { name: "允许云端模型处理这条内容" }),
    );

    await waitFor(() =>
      expect(updateItem).toHaveBeenCalledWith({
        itemId: "item-1",
        expectedRevision: 1,
        cloudPolicy: "cloud_allowed",
      }),
    );
    expect(onItemUpdated).toHaveBeenCalledWith(
      expect.objectContaining({ id: "item-1", cloudPolicy: "cloud_allowed" }),
    );
  });
});
