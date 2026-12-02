import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { CategorySummary, NarrativeSummary } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import type { LibraryView } from "./useLibrary";
import { useLibraryCollections } from "./useLibraryCollections";

const categories: CategorySummary[] = [
  { name: "信息管理", count: 2 },
  { name: "架构设计", count: 1 },
];

const narratives: NarrativeSummary[] = [
  {
    id: "narrative-1",
    title: "桌面壳与信息管家的架构取舍",
    purposeKey: "architecture_review",
    purpose: "用于讨论职责边界。",
    summary: "叙事摘要",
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
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

interface Props {
  enabled: boolean;
  view: LibraryView;
}

function renderCollections(
  bridge: DesktopBridge,
  initialProps: Props = { enabled: true, view: "categories" },
) {
  return renderHook(
    ({ enabled, view }: Props) => useLibraryCollections(bridge, enabled, view),
    { initialProps },
  );
}

describe("useLibraryCollections", () => {
  it("禁用时不读取任何集合，两个资源都留在 idle", () => {
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result } = renderCollections(bridge, {
      enabled: false,
      view: "categories",
    });

    expect(result.current.categories).toEqual([]);
    expect(result.current.categoriesState).toBe("idle");
    expect(result.current.narratives).toEqual([]);
    expect(result.current.narrativesState).toBe("idle");
    expect(listCategories).not.toHaveBeenCalled();
    expect(listNarratives).not.toHaveBeenCalled();
  });

  it("从禁用切到启用时才读取分类", async () => {
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result, rerender } = renderCollections(bridge, {
      enabled: false,
      view: "categories",
    });
    await act(async () => {});
    expect(listCategories).not.toHaveBeenCalled();
    expect(result.current.categoriesState).toBe("idle");

    rerender({ enabled: true, view: "categories" });
    await waitFor(() => expect(result.current.categoriesState).toBe("ready"));
    expect(listCategories).toHaveBeenCalledTimes(1);
    expect(result.current.categories).toEqual(categories);
    expect(listNarratives).not.toHaveBeenCalled();
  });

  it("启用分类视图时只读分类；切到叙事视图才读最近 200 条", async () => {
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result, rerender } = renderCollections(bridge, {
      enabled: false,
      view: "categories",
    });

    rerender({ enabled: true, view: "categories" });
    await waitFor(() => expect(result.current.categoriesState).toBe("ready"));
    expect(result.current.categories).toEqual(categories);
    expect(result.current.categoriesError).toBeNull();
    expect(listCategories).toHaveBeenCalledTimes(1);
    expect(listNarratives).not.toHaveBeenCalled();
    expect(result.current.narrativesState).toBe("idle");

    rerender({ enabled: true, view: "narratives" });
    await waitFor(() => expect(result.current.narrativesState).toBe("ready"));
    expect(result.current.narratives).toEqual(narratives);
    expect(result.current.narrativesError).toBeNull();
    expect(listNarratives).toHaveBeenCalledWith({ limit: 200, offset: 0 });
    // 视图切换不重复读分类。
    expect(listCategories).toHaveBeenCalledTimes(1);
  });

  it("分类失败与叙事失败互不阻塞", async () => {
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockRejectedValue(new Error("分类快照读取失败"));
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result } = renderCollections(bridge, {
      enabled: true,
      view: "narratives",
    });

    await waitFor(() => expect(result.current.categoriesState).toBe("error"));
    expect(result.current.categoriesError).toBe("分类快照读取失败");
    expect(result.current.categories).toEqual([]);
    await waitFor(() => expect(result.current.narrativesState).toBe("ready"));
    expect(result.current.narratives).toEqual(narratives);
    expect(result.current.narrativesError).toBeNull();

    const failingNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockRejectedValue(new Error("叙事索引不可用"));
    const healthyCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const other = createBridgeStub({
      listCategories: healthyCategories,
      listNarratives: failingNarratives,
    });

    const second = renderCollections(other, {
      enabled: true,
      view: "narratives",
    });
    await waitFor(() =>
      expect(second.result.current.narrativesState).toBe("error"),
    );
    expect(second.result.current.narrativesError).toBe("叙事索引不可用");
    expect(second.result.current.narratives).toEqual([]);
    await waitFor(() =>
      expect(second.result.current.categoriesState).toBe("ready"),
    );
    expect(second.result.current.categories).toEqual(categories);
  });

  it("refresh 总是刷分类，只在叙事视图刷叙事", async () => {
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result, rerender } = renderCollections(bridge, {
      enabled: true,
      view: "categories",
    });
    await waitFor(() => expect(result.current.categoriesState).toBe("ready"));
    expect(listNarratives).not.toHaveBeenCalled();

    act(() => {
      result.current.refresh();
    });
    await waitFor(() => expect(listCategories).toHaveBeenCalledTimes(2));
    expect(listNarratives).not.toHaveBeenCalled();

    rerender({ enabled: true, view: "narratives" });
    await waitFor(() => expect(result.current.narrativesState).toBe("ready"));
    expect(listNarratives).toHaveBeenCalledTimes(1);

    act(() => {
      result.current.refresh();
    });
    await waitFor(() => expect(listCategories).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(listNarratives).toHaveBeenCalledTimes(2));

    // 单独刷新入口不依赖当前视图。
    act(() => {
      result.current.refreshNarratives();
    });
    await waitFor(() => expect(listNarratives).toHaveBeenCalledTimes(3));
    act(() => {
      result.current.refreshCategories();
    });
    await waitFor(() => expect(listCategories).toHaveBeenCalledTimes(4));
  });

  it("禁用时 refresh 不发起请求", async () => {
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result } = renderCollections(bridge, {
      enabled: false,
      view: "narratives",
    });

    act(() => {
      result.current.refresh();
    });
    expect(listCategories).not.toHaveBeenCalled();
    expect(listNarratives).not.toHaveBeenCalled();
  });

  it("禁用后迟到的分类响应不得写入", async () => {
    const pending = deferred<CategorySummary[]>();
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockReturnValue(pending.promise);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockResolvedValue(narratives);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result, rerender } = renderCollections(bridge, {
      enabled: true,
      view: "categories",
    });
    await waitFor(() => expect(listCategories).toHaveBeenCalledTimes(1));

    rerender({ enabled: false, view: "categories" });
    await act(async () => {
      pending.resolve(categories);
    });

    expect(result.current.categories).toEqual([]);
    expect(result.current.categoriesError).toBeNull();
  });

  it("切走叙事视图后迟到的叙事响应不得写入", async () => {
    const pending = deferred<NarrativeSummary[]>();
    const listCategories = vi
      .fn<DesktopBridge["listCategories"]>()
      .mockResolvedValue(categories);
    const listNarratives = vi
      .fn<DesktopBridge["listNarratives"]>()
      .mockReturnValue(pending.promise);
    const bridge = createBridgeStub({ listCategories, listNarratives });

    const { result, rerender } = renderCollections(bridge, {
      enabled: true,
      view: "narratives",
    });
    await waitFor(() => expect(listNarratives).toHaveBeenCalledTimes(1));

    rerender({ enabled: true, view: "categories" });
    await act(async () => {
      pending.resolve(narratives);
    });

    expect(result.current.narratives).toEqual([]);
    expect(result.current.narrativesError).toBeNull();
  });
});
