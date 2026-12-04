import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { ItemRelationSummary, NarrativeSummary } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import { useItemContext } from "./useItemContext";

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

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

interface Props {
  itemId: string | null;
}

function renderContext(bridge: DesktopBridge, itemId: string | null) {
  return renderHook(({ itemId: id }: Props) => useItemContext(bridge, id), {
    initialProps: { itemId },
  });
}

describe("useItemContext", () => {
  it("没有选中条目时全部留在 idle，不发起读取", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { result } = renderContext(bridge, null);
    await act(async () => {});

    expect(result.current.relations).toEqual([]);
    expect(result.current.relationsState).toBe("idle");
    expect(result.current.relationsError).toBeNull();
    expect(result.current.narratives).toEqual([]);
    expect(result.current.narrativesState).toBe("idle");
    expect(result.current.narrativesError).toBeNull();
    expect(relationsForItem).not.toHaveBeenCalled();
    expect(narrativesForItem).not.toHaveBeenCalled();
  });

  it("并行读取关联与叙事并写入 ready", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { result } = renderContext(bridge, "item-1");

    await waitFor(() => expect(result.current.relationsState).toBe("ready"));
    await waitFor(() => expect(result.current.narrativesState).toBe("ready"));
    expect(result.current.relations).toEqual(relations);
    expect(result.current.relationsError).toBeNull();
    expect(result.current.narratives).toEqual(narratives);
    expect(result.current.narrativesError).toBeNull();
    expect(relationsForItem).toHaveBeenCalledWith("item-1");
    expect(narrativesForItem).toHaveBeenCalledWith("item-1");
  });

  it("关联失败只影响关联，重试只重读关联", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockRejectedValueOnce(new Error("关联读取失败"))
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { result } = renderContext(bridge, "item-1");

    await waitFor(() => expect(result.current.relationsState).toBe("error"));
    expect(result.current.relationsError).toBe("关联读取失败");
    expect(result.current.relations).toEqual([]);
    // 关联失败不阻塞叙事。
    await waitFor(() => expect(result.current.narrativesState).toBe("ready"));
    expect(result.current.narratives).toEqual(narratives);

    act(() => {
      result.current.retryRelations();
    });
    await waitFor(() => expect(result.current.relationsState).toBe("ready"));
    expect(result.current.relations).toEqual(relations);
    expect(result.current.relationsError).toBeNull();
    expect(relationsForItem).toHaveBeenCalledTimes(2);
    expect(narrativesForItem).toHaveBeenCalledTimes(1);
  });

  it("叙事失败只影响叙事，重试只重读叙事", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockRejectedValueOnce(new Error("叙事索引不可用"))
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { result } = renderContext(bridge, "item-1");

    await waitFor(() => expect(result.current.narrativesState).toBe("error"));
    expect(result.current.narrativesError).toBe("叙事索引不可用");
    await waitFor(() => expect(result.current.relationsState).toBe("ready"));

    act(() => {
      result.current.retryNarratives();
    });
    await waitFor(() => expect(result.current.narrativesState).toBe("ready"));
    expect(result.current.narratives).toEqual(narratives);
    expect(narrativesForItem).toHaveBeenCalledTimes(2);
    expect(relationsForItem).toHaveBeenCalledTimes(1);
  });

  it("没有错误消息时使用契约里的兜底文案", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockRejectedValue(new Error(""));
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockRejectedValue(new Error(""));
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { result } = renderContext(bridge, "item-1");

    await waitFor(() => expect(result.current.relationsState).toBe("error"));
    expect(result.current.relationsError).toBe("无法读取关联信息。");
    await waitFor(() => expect(result.current.narrativesState).toBe("error"));
    expect(result.current.narrativesError).toBe("无法读取所属叙事。");
  });

  it("切换条目时作废旧请求，迟到响应不写入", async () => {
    const stale = deferred<ItemRelationSummary[]>();
    const other: ItemRelationSummary[] = [
      {
        relationId: "rel-2",
        otherItemId: "item-3",
        otherTitle: "另一条关联",
        kind: "semantic",
        score: 0.31,
        sharedCategory: null,
        sharedTags: [],
        semanticSimilarity: 0.7,
      },
    ];
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockImplementation((itemId) =>
        itemId === "item-1" ? stale.promise : Promise.resolve(other),
      );
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { result, rerender } = renderContext(bridge, "item-1");
    await waitFor(() =>
      expect(relationsForItem).toHaveBeenCalledWith("item-1"),
    );

    rerender({ itemId: "item-2" });
    await waitFor(() => expect(result.current.relations).toEqual(other));
    expect(result.current.relationsState).toBe("ready");

    // item-1 的迟到响应不得覆盖 item-2 的结果。
    await act(async () => {
      stale.resolve(relations);
    });
    expect(result.current.relations).toEqual(other);
    expect(result.current.relationsState).toBe("ready");

    // 回到未选中：全部回到 idle 与空数组。
    rerender({ itemId: null });
    await waitFor(() => expect(result.current.relationsState).toBe("idle"));
    expect(result.current.relations).toEqual([]);
    expect(result.current.narrativesState).toBe("idle");
    expect(result.current.narratives).toEqual([]);
  });

  it("reloadToken 变化时两路都重读（条目没换但被重新读取）", async () => {
    const relationsForItem = vi
      .fn<DesktopBridge["relationsForItem"]>()
      .mockResolvedValue(relations);
    const narrativesForItem = vi
      .fn<DesktopBridge["narrativesForItem"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ relationsForItem, narrativesForItem });

    const { rerender } = renderHook(
      ({ itemId, token }: { itemId: string | null; token: number }) =>
        useItemContext(bridge, itemId, token),
      { initialProps: { itemId: "item-1", token: 0 } },
    );
    await waitFor(() => expect(relationsForItem).toHaveBeenCalledTimes(1));

    rerender({ itemId: "item-1", token: 1 });
    await waitFor(() => expect(relationsForItem).toHaveBeenCalledTimes(2));
    expect(narrativesForItem).toHaveBeenCalledTimes(2);
  });
});
