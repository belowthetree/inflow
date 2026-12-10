import { act, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { HybridSearchHit, HybridSearchResult } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import { useSearchWorkspace } from "./useSearchWorkspace";

function makeHit(itemId: string, title: string): HybridSearchHit {
  return {
    itemId,
    documentId: `doc-${itemId}`,
    chunkId: `chunk-${itemId}`,
    title,
    primaryType: "note",
    category: null,
    tags: [],
    snippet: `${title} 摘要`,
    score: 0.9,
    updatedAt: "2026-12-10T10:00:00.000Z",
    sourceLocator: null,
    cloudPolicy: "cloud_allowed",
    securityLevel: "normal",
    hasSecret: false,
  };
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

function WorkspaceHarness({ bridge }: { bridge: DesktopBridge }) {
  const ws = useSearchWorkspace(bridge);
  return (
    <div>
      <input
        aria-label="查询"
        value={ws.query}
        onChange={(e) => ws.setQuery(e.target.value)}
      />
      <button type="button" onClick={() => void ws.submitToAgent()}>
        提交Agent
      </button>
      <span data-testid="stage">{ws.stage}</span>
      <span data-testid="hits">{ws.hits.map((h) => h.itemId).join(",")}</span>
    </div>
  );
}

describe("useSearchWorkspace Agent 提交前等待普通检索", () => {
  it("防抖尚未触发时直接提交 Agent，会先完成普通搜索再把结果传给 agentStart且不重复检索", async () => {
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue({
        query: "塔",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [makeHit("folder-tower", "model")],
      });
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-1", sessionId: "session-1" });
    const agentEvents = vi.fn<DesktopBridge["agentEvents"]>().mockResolvedValue({
      runId: "run-1",
      cursor: 1,
      events: [],
      done: true,
      result: {
        sessionId: "session-1",
        mode: "llm",
        status: "answered",
        answer: "完成",
        steps: 1,
        citations: [],
      },
    });
    const bridge = createBridgeStub({
      searchHybrid,
      agentStart,
      agentEvents,
    });

    const { fireEvent } = await import("@testing-library/react");
    render(<WorkspaceHarness bridge={bridge} />);

    fireEvent.change(screen.getByLabelText("查询"), {
      target: { value: "塔" },
    });
    // 立即提交 Agent（早于 180ms 防抖计时器触发）。
    fireEvent.click(screen.getByRole("button", { name: "提交Agent" }));

    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    expect(searchHybrid).toHaveBeenCalledTimes(1);
    expect(agentStart.mock.calls[0]?.[0]?.searchContext?.liveHitItemIds).toEqual([
      "folder-tower",
    ]);

    // 等过防抖窗口，不应重复触发同一查询的 searchHybrid。
    await new Promise((resolve) => setTimeout(resolve, 240));
    expect(searchHybrid).toHaveBeenCalledTimes(1);
  });

  it("普通检索仍在进行中时提交 Agent，会等待其在途结果完成后再调用 agentStart", async () => {
    const pendingSearch = deferred<HybridSearchResult>();
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockReturnValue(pendingSearch.promise);
    const agentStart = vi
      .fn<DesktopBridge["agentStart"]>()
      .mockResolvedValue({ runId: "run-2", sessionId: "session-2" });
    const agentEvents = vi.fn<DesktopBridge["agentEvents"]>().mockResolvedValue({
      runId: "run-2",
      cursor: 1,
      events: [],
      done: true,
      result: {
        sessionId: "session-2",
        mode: "llm",
        status: "answered",
        answer: "完成",
        steps: 1,
        citations: [],
      },
    });
    const bridge = createBridgeStub({
      searchHybrid,
      agentStart,
      agentEvents,
    });

    const { fireEvent } = await import("@testing-library/react");
    render(<WorkspaceHarness bridge={bridge} />);

    fireEvent.change(screen.getByLabelText("查询"), {
      target: { value: "塔" },
    });
    // 等待 180ms 防抖发出在途 searchHybrid 请求。
    await waitFor(() => expect(searchHybrid).toHaveBeenCalledTimes(1));

    // 在途搜索尚未 resolve 时提交 Agent。
    fireEvent.click(screen.getByRole("button", { name: "提交Agent" }));
    expect(agentStart).not.toHaveBeenCalled();

    await act(async () => {
      pendingSearch.resolve({
        query: "塔",
        mode: "hybrid",
        count: 1,
        degraded: false,
        degradedReason: null,
        hits: [makeHit("folder-in-flight", "model")],
      });
    });

    await waitFor(() => expect(agentStart).toHaveBeenCalledTimes(1));
    expect(searchHybrid).toHaveBeenCalledTimes(1);
    expect(agentStart.mock.calls[0]?.[0]?.searchContext?.liveHitItemIds).toEqual([
      "folder-in-flight",
    ]);
  });
});
