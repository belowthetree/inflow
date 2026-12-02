import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  LibraryItem,
  SearchItemsResult,
} from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import { useLibrary } from "./useLibrary";

/** 与 useLibrary 内的防抖常量一致；断言“180ms 前不发请求”需要这个数值。 */
const SEARCH_DEBOUNCE_MS = 180;

function makeItem(id: string, title: string, category?: string): LibraryItem {
  return {
    id,
    title,
    primaryType: "note",
    content: `${title}正文`,
    tags: [],
    category,
    format: "text",
    source: { kind: "text", label: "手动输入" },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    saveMode: "inline",
    createdAt: "2026-12-01T10:00:00.000000+00:00",
    updatedAt: "2026-12-01T10:00:00.000000+00:00",
    revision: 1,
  };
}

function page(items: LibraryItem[], query = ""): SearchItemsResult {
  return { items, total: items.length, query };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("useLibrary 视图与类别", () => {
  it("初始进入分类视图、无类别过滤，列表读取保持旧参数形状", async () => {
    const welcome = makeItem("item-welcome", "欢迎", "信息管理");
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([welcome]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(welcome);
    const bridge = createBridgeStub({ searchItems, getItem });

    const { result } = renderHook(() => useLibrary(bridge));

    expect(result.current.view).toBe("categories");
    expect(result.current.category).toBeNull();

    await waitFor(() => expect(result.current.listState).toBe("ready"));
    expect(searchItems).toHaveBeenCalledTimes(1);
    const input = searchItems.mock.calls[0]?.[0];
    expect(input).toEqual({ query: "", limit: 50 });
    expect(input).not.toHaveProperty("category");
    expect(result.current.items.map((item) => item.id)).toEqual([
      "item-welcome",
    ]);
    expect(result.current.total).toBe(1);
  });

  it("类别改变立即重读，关键词仍走 180ms 防抖", async () => {
    vi.useFakeTimers();
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const bridge = createBridgeStub({ searchItems });

    const { result } = renderHook(() => useLibrary(bridge));
    await act(async () => {});
    expect(searchItems).toHaveBeenCalledTimes(1);

    // 类别是显式点选：不等防抖，立刻带 category 重读。
    act(() => {
      result.current.setCategory("架构设计");
    });
    await act(async () => {});
    expect(result.current.category).toBe("架构设计");
    expect(searchItems).toHaveBeenCalledTimes(2);
    expect(searchItems.mock.calls[1]?.[0]).toEqual({
      query: "",
      limit: 50,
      category: "架构设计",
    });

    // 关键词仍然防抖：179ms 不发请求，180ms 才发。
    act(() => {
      result.current.setQuery("周报");
    });
    await act(async () => {});
    expect(searchItems).toHaveBeenCalledTimes(2);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS - 1);
    });
    expect(searchItems).toHaveBeenCalledTimes(2);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(searchItems).toHaveBeenCalledTimes(3);
    expect(searchItems.mock.calls[2]?.[0]).toEqual({
      query: "周报",
      limit: 50,
      category: "架构设计",
    });

    // 清除类别回到旧形状（不再传 category 键）。
    act(() => {
      result.current.setCategory(null);
    });
    await act(async () => {});
    expect(searchItems).toHaveBeenCalledTimes(4);
    expect(searchItems.mock.calls[3]?.[0]).toEqual({
      query: "周报",
      limit: 50,
    });
    expect(result.current.category).toBeNull();
  });

  it("setView 清空关键词，只有进入 all 才清类别", async () => {
    vi.useFakeTimers();
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const bridge = createBridgeStub({ searchItems });

    const { result } = renderHook(() => useLibrary(bridge));
    await act(async () => {});

    act(() => {
      result.current.setCategory("架构设计");
    });
    await act(async () => {});
    act(() => {
      result.current.setQuery("周报");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
    });
    expect(result.current.query).toBe("周报");

    // 切换到叙事视图：关键词清空并立即重读，但类别按契约保留。
    act(() => {
      result.current.setView("narratives");
    });
    await act(async () => {});
    expect(result.current.view).toBe("narratives");
    expect(result.current.query).toBe("");
    expect(result.current.category).toBe("架构设计");
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
      query: "",
      limit: 50,
      category: "架构设计",
    });

    // 进入 all：类别一起清掉，读取回到完整列表。
    act(() => {
      result.current.setView("all");
    });
    await act(async () => {});
    expect(result.current.view).toBe("all");
    expect(result.current.category).toBeNull();
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
      query: "",
      limit: 50,
    });
  });

  it("openItem 回到 all、清类别与关键词，并允许引用目标超出当前页", async () => {
    const listed = [makeItem("item-a", "A"), makeItem("item-b", "B")];
    const pinned = makeItem("item-ref", "引用的条目");
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page(listed));
    const getItem = vi
      .fn<DesktopBridge["getItem"]>()
      .mockImplementation(async (id: string) =>
        id === pinned.id
          ? pinned
          : (listed.find((item) => item.id === id) ?? null),
      );
    const bridge = createBridgeStub({ searchItems, getItem });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setView("narratives");
    });
    act(() => {
      result.current.setCategory("架构设计");
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
        category: "架构设计",
      }),
    );

    act(() => {
      result.current.openItem(pinned.id);
    });

    expect(result.current.view).toBe("all");
    expect(result.current.category).toBeNull();
    expect(result.current.query).toBe("");
    expect(result.current.selectedId).toBe(pinned.id);
    // 引用目标的读取必须按“无类别”的完整列表发起。
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
      query: "",
      limit: 50,
    });
    await waitFor(() =>
      expect(result.current.selectedItem?.id).toBe(pinned.id),
    );
    expect(result.current.detailState).toBe("ready");
  });

  it("captureText 回到 all、清类别/关键词并置顶新条目", async () => {
    const existing = [makeItem("item-a", "A", "架构设计")];
    const created = makeItem("item-new", "新条目", "笔记");
    const captureText = vi
      .fn<DesktopBridge["captureText"]>()
      .mockResolvedValue({ item: created, jobId: null });
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValueOnce(page(existing));
    // 与核心对齐的那次读取已经包含新条目（真实核心收入后即可列出）。
    searchItems.mockResolvedValue(page([created, ...existing]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(created);
    const bridge = createBridgeStub({ captureText, searchItems, getItem });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setCategory("架构设计");
    });
    await waitFor(() => expect(searchItems).toHaveBeenCalledTimes(2));

    await act(async () => {
      await result.current.captureText({ text: "新条目" });
    });

    expect(captureText).toHaveBeenCalledWith({ text: "新条目" });
    expect(result.current.view).toBe("all");
    expect(result.current.category).toBeNull();
    expect(result.current.query).toBe("");
    expect(result.current.selectedId).toBe(created.id);
    expect(result.current.items[0]?.id).toBe(created.id);
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
      query: "",
      limit: 50,
    });
  });

  it("删除与刷新保留当前类别，选中项按既有规则回退", async () => {
    let items = [
      makeItem("item-a", "A", "架构设计"),
      makeItem("item-b", "B", "架构设计"),
    ];
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockImplementation(async (input) => {
        const filtered = input?.category
          ? items.filter((item) => item.category === input.category)
          : items;
        return page(filtered, input?.query ?? "");
      });
    const deleteItem = vi
      .fn<DesktopBridge["deleteItem"]>()
      .mockImplementation(async (id: string) => {
        items = items.filter((item) => item.id !== id);
        return { itemId: id };
      });
    const getItem = vi
      .fn<DesktopBridge["getItem"]>()
      .mockImplementation(
        async (id: string) => items.find((item) => item.id === id) ?? null,
      );
    const bridge = createBridgeStub({ searchItems, deleteItem, getItem });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setCategory("架构设计");
    });
    await waitFor(() => expect(result.current.listState).toBe("ready"));
    expect(result.current.selectedId).toBe("item-a");

    // 刷新：类别不变，请求仍带 category。
    act(() => {
      result.current.refresh();
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
        category: "架构设计",
      }),
    );

    // 删除选中项：类别保留，选中回退到该类别下的首条。
    await act(async () => {
      await result.current.deleteItem("item-a");
    });
    expect(result.current.category).toBe("架构设计");
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
      query: "",
      limit: 50,
      category: "架构设计",
    });
    expect(result.current.items.map((item) => item.id)).toEqual(["item-b"]);
    await waitFor(() => expect(result.current.selectedId).toBe("item-b"));

    // 删除最后一条：选中与详情一起清空，类别仍保留。
    await act(async () => {
      await result.current.deleteItem("item-b");
    });
    expect(result.current.category).toBe("架构设计");
    expect(result.current.items).toEqual([]);
    await waitFor(() => expect(result.current.selectedId).toBeNull());
    expect(result.current.detailState).toBe("idle");
  });

  it("迟到的旧类别响应不得覆盖最新列表", async () => {
    const stalePage = deferred<SearchItemsResult>();
    const freshPage = deferred<SearchItemsResult>();
    const initial = deferred<SearchItemsResult>();
    const aged = makeItem("item-stale", "旧类别结果", "类别A");
    const fresh = makeItem("item-fresh", "新类别结果", "类别B");

    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockReturnValueOnce(initial.promise)
      .mockReturnValueOnce(stalePage.promise)
      .mockReturnValueOnce(freshPage.promise)
      .mockResolvedValue(page([]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(null);
    const bridge = createBridgeStub({ searchItems, getItem });

    const { result } = renderHook(() => useLibrary(bridge));

    act(() => {
      result.current.setCategory("类别A");
    });
    act(() => {
      result.current.setCategory("类别B");
    });

    // 先回来的“类别A”请求已过期：丢弃，不写入列表/选中。
    await act(async () => {
      stalePage.resolve(page([aged]));
    });
    expect(result.current.items).toEqual([]);
    expect(result.current.selectedId).toBeNull();

    await act(async () => {
      freshPage.resolve(page([fresh]));
    });
    expect(result.current.items.map((item) => item.id)).toEqual(["item-fresh"]);
    expect(result.current.listState).toBe("ready");
    expect(result.current.selectedId).toBe("item-fresh");
  });
});
