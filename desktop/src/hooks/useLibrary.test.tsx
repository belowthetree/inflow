import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  HybridSearchHit,
  HybridSearchResult,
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
    hasSecret: false,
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

function makeHit(
  itemId: string,
  title: string,
  overrides: Partial<HybridSearchHit> = {},
): HybridSearchHit {
  return {
    itemId,
    documentId: `doc-${itemId}`,
    chunkId: `chunk-${itemId}-0`,
    title,
    primaryType: "note",
    category: null,
    tags: [],
    snippet: `${title} 的命中片段`,
    score: 0.812,
    updatedAt: "2026-12-01T10:00:00.000000+00:00",
    sourceLocator: null,
    cloudPolicy: "local_only",
    securityLevel: "normal",
    hasSecret: false,
    ...overrides,
  };
}

function hybridResult(
  hits: HybridSearchHit[],
  overrides: Partial<HybridSearchResult> = {},
): HybridSearchResult {
  return {
    query: "",
    mode: "hybrid",
    count: hits.length,
    degraded: false,
    degradedReason: null,
    hits,
    ...overrides,
  };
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

  it("captureSecret 走同一刷新路径：回到 all 并置顶选中密码条目", async () => {
    const existing = [makeItem("item-a", "A", "架构设计")];
    const created = {
      ...makeItem("item-secret", "银行登录", "笔记"),
      hasSecret: true,
      securityLevel: "private" as const,
    };
    const captureSecret = vi
      .fn<DesktopBridge["captureSecret"]>()
      .mockResolvedValue({ item: created, jobId: null });
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValueOnce(page(existing));
    searchItems.mockResolvedValue(page([created, ...existing]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(created);
    const bridge = createBridgeStub({ captureSecret, searchItems, getItem });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setCategory("架构设计");
    });
    await waitFor(() => expect(searchItems).toHaveBeenCalledTimes(2));

    await act(async () => {
      await result.current.captureSecret({
        description: "银行登录",
        secret: "s3cret-pass",
      });
    });

    expect(captureSecret).toHaveBeenCalledWith({
      description: "银行登录",
      secret: "s3cret-pass",
    });
    expect(result.current.view).toBe("all");
    expect(result.current.category).toBeNull();
    expect(result.current.query).toBe("");
    expect(result.current.selectedId).toBe(created.id);
    expect(result.current.items[0]?.id).toBe(created.id);
    expect(result.current.items[0]?.hasSecret).toBe(true);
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

describe("useLibrary 检索方式与标签过滤", () => {
  it("默认仍是关键词模式：只调 searchItems，hits 与 degraded 保持 null", async () => {
    const listed = [makeItem("item-a", "A")];
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page(listed));
    const searchHybrid = vi.fn<DesktopBridge["searchHybrid"]>();
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));

    expect(result.current.searchMode).toBe("keyword");
    expect(result.current.tags).toEqual([]);
    await waitFor(() => expect(result.current.listState).toBe("ready"));
    expect(searchItems.mock.calls[0]?.[0]).toEqual({ query: "", limit: 50 });
    expect(searchHybrid).not.toHaveBeenCalled();
    expect(result.current.hits).toBeNull();
    expect(result.current.degraded).toBeNull();

    // 关键词模式下的搜索仍然只走 searchItems。
    act(() => {
      result.current.setQuery("周报");
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "周报",
        limit: 50,
      }),
    );
    expect(searchHybrid).not.toHaveBeenCalled();
  });

  it("混合 / 语义模式走 searchHybrid，并按 itemId 去重条目与计数", async () => {
    // 同一个条目命中两个 chunk：命中列表保留两段，条目与计数只算一次。
    const hits = [
      makeHit("item-a", "A", { chunkId: "chunk-a-0", score: 0.91 }),
      makeHit("item-a", "A", { chunkId: "chunk-a-1", score: 0.72 }),
      makeHit("item-b", "B", { chunkId: "chunk-b-0", score: 0.53 }),
    ];
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue(hybridResult(hits));
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setSearchMode("hybrid");
    });
    act(() => {
      result.current.setQuery("检索");
    });

    await waitFor(() => expect(searchHybrid).toHaveBeenCalledTimes(1));
    expect(searchHybrid.mock.calls[0]?.[0]).toEqual({
      query: "检索",
      limit: 20,
      mode: "hybrid",
    });
    // 命中与计数由同一次响应写入：等状态落地再断言，避免只等到“调用已发出”。
    await waitFor(() => expect(result.current.hits).toEqual(hits));
    expect(result.current.items.map((item) => item.id)).toEqual([
      "item-a",
      "item-b",
    ]);
    expect(result.current.total).toBe(2);
    expect(result.current.degraded).toBeNull();
    await waitFor(() => expect(result.current.selectedId).toBe("item-a"));

    // 切到语义模式：mode 换成 vector，仍是 limit 20，立即重读（不防抖）。
    act(() => {
      result.current.setSearchMode("semantic");
    });
    await waitFor(() => expect(searchHybrid).toHaveBeenCalledTimes(2));
    expect(searchHybrid.mock.calls[1]?.[0]).toEqual({
      query: "检索",
      limit: 20,
      mode: "vector",
    });
  });

  it("空关键词忽略检索方式：仍走 searchItems，hits 归零", async () => {
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([makeItem("item-a", "A")]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue(hybridResult([makeHit("item-a", "A")]));
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    // 语义模式下清空关键词：回到列表读取，不调 searchHybrid。
    act(() => {
      result.current.setSearchMode("semantic");
    });
    await waitFor(() => expect(searchItems).toHaveBeenCalledTimes(2));
    expect(searchItems.mock.calls[1]?.[0]).toEqual({ query: "", limit: 50 });
    expect(searchHybrid).not.toHaveBeenCalled();
    expect(result.current.hits).toBeNull();

    // 有关键词才换通道。
    act(() => {
      result.current.setQuery("检索");
    });
    await waitFor(() => expect(result.current.hits).not.toBeNull());
    expect(searchHybrid).toHaveBeenCalledTimes(1);

    // 再次清空关键词：hits 必须回到 null（界面回到条目列表）。
    act(() => {
      result.current.setQuery("");
    });
    await waitFor(() => expect(result.current.hits).toBeNull());
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
      }),
    );
  });

  it("把降级标记映射成原因，缺省原因用 vector_index_unavailable", async () => {
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValueOnce(
        hybridResult([makeHit("item-a", "A")], {
          degraded: true,
          degradedReason: "embedding_unavailable",
        }),
      )
      .mockResolvedValue(
        hybridResult([], { degraded: true, degradedReason: null }),
      );
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setSearchMode("hybrid");
    });
    act(() => {
      result.current.setQuery("检索");
    });
    await waitFor(() =>
      expect(result.current.degraded).toEqual({ reason: "embedding_unavailable" }),
    );
    // 降级结果仍是真实答案：命中照常保留。
    expect(result.current.hits).toHaveLength(1);

    act(() => {
      result.current.setSearchMode("semantic");
    });
    await waitFor(() =>
      expect(result.current.degraded).toEqual({
        reason: "vector_index_unavailable",
      }),
    );
  });

  it("标签透传给关键词与混合两条通道，空标签不新增字段", async () => {
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue(hybridResult([makeHit("item-a", "A")]));
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    // 去空白、去重后立即按标签重读（不防抖）。
    act(() => {
      result.current.setTags([" 架构 ", "架构", "入门"]);
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
        tags: ["架构", "入门"],
      }),
    );
    expect(result.current.tags).toEqual(["架构", "入门"]);

    // 混合通道同样带标签过滤。
    act(() => {
      result.current.setSearchMode("hybrid");
    });
    act(() => {
      result.current.setQuery("周报");
    });
    await waitFor(() => expect(searchHybrid).toHaveBeenCalledTimes(1));
    expect(searchHybrid.mock.calls[0]?.[0]).toEqual({
      query: "周报",
      limit: 20,
      mode: "hybrid",
      tags: ["架构", "入门"],
    });

    // 清空标签：两条通道都回到旧参数形状（不出现 tags 键）。
    act(() => {
      result.current.setTags([]);
    });
    await waitFor(() => expect(searchHybrid).toHaveBeenCalledTimes(2));
    expect(searchHybrid.mock.calls[1]?.[0]).toEqual({
      query: "周报",
      limit: 20,
      mode: "hybrid",
    });

    act(() => {
      result.current.setSearchMode("keyword");
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "周报",
        limit: 50,
      }),
    );
  });

  it("searchHybrid 失败进入错误态，不静默回退到关键词结果", async () => {
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([makeItem("item-a", "A")]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockRejectedValue(new DesktopBridgeError("查询不能为空。", "invalid_query"));
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setSearchMode("semantic");
    });
    await waitFor(() => expect(searchItems).toHaveBeenCalledTimes(2));
    const keywordCalls = searchItems.mock.calls.length;

    act(() => {
      result.current.setQuery("检索");
    });
    await waitFor(() => expect(result.current.listState).toBe("error"));

    expect(searchHybrid).toHaveBeenCalledTimes(1);
    expect(result.current.listError).toBe("查询不能为空。");
    // 没有静默回退：失败后不再补一次 searchItems。
    expect(searchItems.mock.calls.length).toBe(keywordCalls);
    // 命中列表形态保留（空命中 + 错误），不伪造命中，也不留旧条目。
    expect(result.current.hits).toEqual([]);
    expect(result.current.items).toEqual([]);
    expect(result.current.total).toBe(0);
  });

  it("检索方式与标签变化立即重读并清掉引用定位", async () => {
    const listed = [makeItem("item-a", "A"), makeItem("item-b", "B")];
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page(listed));
    const bridge = createBridgeStub({ searchItems });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    // 引用目标不在列表里：pinned 仍然生效。
    act(() => {
      result.current.openItem("item-ref");
    });
    expect(result.current.selectedId).toBe("item-ref");

    // 标签变化清掉 pinned：选中项按列表规则回到首条。
    act(() => {
      result.current.setTags(["架构"]);
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
        tags: ["架构"],
      }),
    );
    await waitFor(() => expect(result.current.selectedId).toBe("item-a"));

    // 检索方式变化同样立即重读（不等待 180ms 防抖）。
    const callsBeforeMode = searchItems.mock.calls.length;
    act(() => {
      result.current.setSearchMode("hybrid");
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.length).toBe(callsBeforeMode + 1),
    );
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
      query: "",
      limit: 50,
      tags: ["架构"],
    });
  });

  it("进入叙事视图清空标签过滤，检索方式保留", async () => {
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const bridge = createBridgeStub({ searchItems });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setTags(["架构"]);
    });
    act(() => {
      result.current.setSearchMode("semantic");
    });
    await waitFor(() => expect(result.current.tags).toEqual(["架构"]));
    expect(result.current.searchMode).toBe("semantic");

    act(() => {
      result.current.setView("narratives");
    });
    await waitFor(() => expect(result.current.tags).toEqual([]));
    expect(result.current.view).toBe("narratives");
    expect(result.current.searchMode).toBe("semantic");
  });
});

describe("useLibrary 纠错回填与可见性", () => {
  it("applyUpdatedItem 用写后条目替换详情与列表条目，不重新读取核心", async () => {
    const original = makeItem("item-a", "原标题", "旧分类");
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([original]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(original);
    const bridge = createBridgeStub({ searchItems, getItem });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.selectedItem?.id).toBe("item-a"));

    const updated: LibraryItem = {
      ...original,
      title: "新标题",
      category: "新分类",
      tags: ["新标签"],
      revision: 2,
    };
    act(() => {
      result.current.applyUpdatedItem(updated);
    });

    expect(result.current.selectedItem).toEqual(updated);
    expect(result.current.items[0]).toMatchObject({
      id: "item-a",
      title: "新标题",
      category: "新分类",
      tags: ["新标签"],
      revision: 2,
    });
    expect(getItem).toHaveBeenCalledTimes(1);
    expect(searchItems).toHaveBeenCalledTimes(1);
  });

  it("applyUpdatedItem 同步命中列表里同 id 的命中", async () => {
    const hit = makeHit("item-a", "旧标题", { category: "旧分类", tags: ["旧"] });
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue(hybridResult([hit]));
    const bridge = createBridgeStub({ searchItems, searchHybrid });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));
    act(() => {
      result.current.setSearchMode("hybrid");
    });
    act(() => {
      result.current.setQuery("检索");
    });
    await waitFor(() => expect(result.current.hits).toHaveLength(1));

    act(() => {
      result.current.applyUpdatedItem({
        ...makeItem("item-a", "新标题"),
        category: "新分类",
        tags: ["新标签"],
      });
    });

    expect(result.current.hits?.[0]).toMatchObject({
      itemId: "item-a",
      title: "新标题",
      category: "新分类",
      tags: ["新标签"],
    });
  });

  it("applyUpdatedItem 原地升级为 webpage 时整体替换字段并清除残留 linkedWebpages", async () => {
    const legacyNote: LibraryItem = {
      ...makeItem("item-link", "example.com/guide", "参考"),
      primaryType: "note",
      format: "text",
      linkedWebpages: [
        {
          itemId: "child-1",
          url: "https://example.com/guide",
          title: "example.com/guide",
          fetched: false,
        },
      ],
    };
    const hit = {
      ...makeHit("item-link", "example.com/guide"),
      primaryType: "note",
      linkedWebpages: legacyNote.linkedWebpages,
    };
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([legacyNote]));
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue(hybridResult([hit]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(legacyNote);
    const bridge = createBridgeStub({ searchItems, searchHybrid, getItem });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.selectedItem?.id).toBe("item-link"));
    act(() => {
      result.current.setSearchMode("hybrid");
    });
    act(() => {
      result.current.setQuery("guide");
    });
    await waitFor(() => expect(result.current.hits).toHaveLength(1));

    const promoted: LibraryItem = {
      ...makeItem("item-link", "example.com/guide"),
      primaryType: "webpage",
      format: "html",
      category: undefined,
      tags: [],
      source: {
        kind: "url",
        label: "example.com",
        location: "https://example.com/guide",
      },
    };
    act(() => {
      result.current.applyUpdatedItem(promoted);
    });

    expect(result.current.selectedItem?.primaryType).toBe("webpage");
    expect(result.current.selectedItem?.linkedWebpages).toBeUndefined();
    expect(result.current.items[0].primaryType).toBe("webpage");
    expect(result.current.items[0].linkedWebpages).toBeUndefined();
    expect(result.current.hits?.[0]).toMatchObject({
      itemId: "item-link",
      primaryType: "webpage",
      sourceKind: "url",
      sourceUrl: "https://example.com/guide",
    });
    expect(result.current.hits?.[0].linkedWebpages).toBeUndefined();
  });

  it("openItem 与 captureText 清掉标签过滤，目标不会被过滤隐藏", async () => {
    const searchItems = vi
      .fn<DesktopBridge["searchItems"]>()
      .mockResolvedValue(page([]));
    const getItem = vi.fn<DesktopBridge["getItem"]>().mockResolvedValue(null);
    const captureText = vi
      .fn<DesktopBridge["captureText"]>()
      .mockResolvedValue({ item: makeItem("item-new", "新条目"), jobId: null });
    const bridge = createBridgeStub({ searchItems, getItem, captureText });

    const { result } = renderHook(() => useLibrary(bridge));
    await waitFor(() => expect(result.current.listState).toBe("ready"));

    act(() => {
      result.current.setTags(["架构"]);
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
        tags: ["架构"],
      }),
    );

    act(() => {
      result.current.openItem("item-ref");
    });
    await waitFor(() => expect(result.current.tags).toEqual([]));
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({ query: "", limit: 50 });

    act(() => {
      result.current.setTags(["入门"]);
    });
    await waitFor(() =>
      expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({
        query: "",
        limit: 50,
        tags: ["入门"],
      }),
    );

    await act(async () => {
      await result.current.captureText({ text: "新条目" });
    });
    expect(result.current.tags).toEqual([]);
    expect(searchItems.mock.calls.at(-1)?.[0]).toEqual({ query: "", limit: 50 });
  });
});
