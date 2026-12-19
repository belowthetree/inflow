import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { SearchHistoryEntry } from "../bridge/types";
import { createBridgeStub } from "../test/bridgeStub";
import { useSearchHistory } from "./useSearchHistory";

const entry: SearchHistoryEntry = {
  id: "history-1",
  query: "草",
  kind: "instant_click",
  searchMode: "hybrid",
  filters: {},
  sessionId: null,
  clickedItemId: "item-1",
  resultCount: 2,
  pinned: false,
  createdAt: "2026-12-15T01:07:00+08:00",
  updatedAt: "2026-12-15T01:07:00+08:00",
};

function renderHistory(
  listSearchHistory: DesktopBridge["listSearchHistory"],
) {
  const bridge = createBridgeStub({ listSearchHistory });
  return renderHook(() => useSearchHistory(bridge));
}

afterEach(() => {
  vi.useRealTimers();
});

describe("useSearchHistory", () => {
  it("首次加载遇到核心启动竞态时自动重试并显示历史", async () => {
    vi.useFakeTimers();
    const listSearchHistory = vi
      .fn<DesktopBridge["listSearchHistory"]>()
      .mockRejectedValueOnce(
        new DesktopBridgeError("核心状态尚未装配", "core_unavailable"),
      )
      .mockResolvedValueOnce({ entries: [entry], total: 1 });
    const { result } = renderHistory(listSearchHistory);

    await act(async () => {
      await Promise.resolve();
    });
    expect(listSearchHistory).toHaveBeenCalledTimes(1);
    expect(result.current.loading).toBe(true);
    expect(result.current.error).toBeNull();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(100);
    });
    expect(listSearchHistory).toHaveBeenCalledTimes(2);
    expect(result.current.entries).toEqual([entry]);
    expect(result.current.total).toBe(1);
    expect(result.current.loading).toBe(false);
    expect(result.current.error).toBeNull();
  });

  it("首次加载持续不可用时进行有界重试并保留错误状态", async () => {
    vi.useFakeTimers();
    const listSearchHistory = vi
      .fn<DesktopBridge["listSearchHistory"]>()
      .mockRejectedValue(
        new DesktopBridgeError("核心仍不可用", "core_unavailable"),
      );
    const { result } = renderHistory(listSearchHistory);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(3100);
    });
    expect(listSearchHistory).toHaveBeenCalledTimes(6);
    expect(result.current.loading).toBe(false);
    expect(result.current.error).toBe("核心仍不可用");
    expect(vi.getTimerCount()).toBe(0);
  });

  it("核心领域错误不进入启动重试", async () => {
    const listSearchHistory = vi
      .fn<DesktopBridge["listSearchHistory"]>()
      .mockRejectedValue(
        new DesktopBridgeError("请求参数无效", "validation_error"),
      );
    const { result } = renderHistory(listSearchHistory);

    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(listSearchHistory).toHaveBeenCalledTimes(1);
    expect(result.current.error).toBeTruthy();
  });

  it("首次成功后核心不可用仍立即交由手动重试处理", async () => {
    const listSearchHistory = vi
      .fn<DesktopBridge["listSearchHistory"]>()
      .mockResolvedValueOnce({ entries: [entry], total: 1 })
      .mockRejectedValueOnce(
        new DesktopBridgeError("核心连接中断", "core_unavailable"),
      );
    const { result } = renderHistory(listSearchHistory);

    await waitFor(() => expect(result.current.entries).toEqual([entry]));
    await act(async () => {
      await result.current.refresh();
    });
    expect(listSearchHistory).toHaveBeenCalledTimes(2);
    expect(result.current.error).toBe("核心连接中断");
  });
});
