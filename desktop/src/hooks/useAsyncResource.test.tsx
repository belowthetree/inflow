import { useState } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  useAsyncResource,
  useRequestGuard,
  useSaveAction,
} from "./useAsyncResource";
import type { RequestGuard } from "./useAsyncResource";

interface ResourceProps {
  loader: () => Promise<string>;
  enabled?: boolean;
  pollMs?: number;
  keepStateWhileLoading?: boolean;
  invalidateOnDisable?: boolean;
}

function ResourceHarness({
  loader,
  enabled,
  pollMs,
  keepStateWhileLoading,
  invalidateOnDisable,
}: ResourceProps) {
  const resource = useAsyncResource<string>({
    loader,
    initial: "初始",
    errorMessage: "无法读取测试设置。",
    enabled,
    pollMs,
    keepStateWhileLoading,
    invalidateOnDisable,
  });
  return (
    <div>
      <span data-testid="state">{resource.state}</span>
      <span data-testid="data">{resource.data}</span>
      <span data-testid="error">{resource.error ?? ""}</span>
      <button type="button" onClick={resource.refresh}>
        refresh
      </button>
    </div>
  );
}

function GuardHarness({
  guardRef,
}: {
  guardRef: { current: RequestGuard | null };
}) {
  guardRef.current = useRequestGuard();
  return null;
}

function SaveHarness({
  action,
  onError,
}: {
  action: () => Promise<string>;
  onError: (message: string | null) => void;
}) {
  const { saving, run } = useSaveAction({ onError });
  const [result, setResult] = useState("");
  return (
    <div>
      <span data-testid="saving">{String(saving)}</span>
      <span data-testid="result">{result}</span>
      <button
        type="button"
        onClick={() => {
          void run(action, "保存测试设置失败。").then(
            (value) => setResult(value),
            () => setResult("已抛出"),
          );
        }}
      >
        save
      </button>
    </div>
  );
}

afterEach(() => {
  vi.useRealTimers();
});

describe("useRequestGuard", () => {
  it("只有最新序号是当前请求，invalidate 作废在途请求", () => {
    const guardRef: { current: RequestGuard | null } = { current: null };
    render(<GuardHarness guardRef={guardRef} />);
    const guard = guardRef.current;
    if (!guard) {
      throw new Error("guard 未渲染");
    }

    const first = guard.next();
    expect(guard.isCurrent(first)).toBe(true);

    const second = guard.next();
    expect(guard.isCurrent(first)).toBe(false);
    expect(guard.isCurrent(second)).toBe(true);

    guard.invalidate();
    expect(guard.isCurrent(second)).toBe(false);
  });
});

describe("useAsyncResource", () => {
  it("enabled 为 false 时不读取，打开后读取并进入 ready", async () => {
    const loader = vi.fn<() => Promise<string>>().mockResolvedValue("已加载");

    const { rerender } = render(
      <ResourceHarness loader={loader} enabled={false} />,
    );
    expect(screen.getByTestId("state")).toHaveTextContent("idle");
    expect(screen.getByTestId("data")).toHaveTextContent("初始");
    expect(loader).not.toHaveBeenCalled();

    rerender(<ResourceHarness loader={loader} enabled />);
    expect(screen.getByTestId("state")).toHaveTextContent("loading");

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("ready"),
    );
    expect(screen.getByTestId("data")).toHaveTextContent("已加载");
    expect(screen.getByTestId("error")).toHaveTextContent("");
  });

  it("读取失败写入 describeError 文案，刷新后恢复", async () => {
    const loader = vi
      .fn<() => Promise<string>>()
      .mockRejectedValueOnce(new Error("核心连接中断"))
      .mockResolvedValueOnce("已恢复");

    render(<ResourceHarness loader={loader} enabled />);

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("error"),
    );
    expect(screen.getByTestId("error")).toHaveTextContent("核心连接中断");

    await userEvent.click(screen.getByRole("button", { name: "refresh" }));

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("ready"),
    );
    expect(screen.getByTestId("error")).toHaveTextContent("");
    expect(screen.getByTestId("data")).toHaveTextContent("已恢复");
  });

  it("无文案的异常回落到调用方给的兜底文案", async () => {
    const loader = vi
      .fn<() => Promise<string>>()
      .mockRejectedValueOnce(undefined);

    render(<ResourceHarness loader={loader} enabled />);

    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("error"),
    );
    expect(screen.getByTestId("error")).toHaveTextContent(
      "无法读取测试设置。",
    );
  });

  it("关闭后迟到的读取结果被丢弃", async () => {
    let resolveLoad!: (value: string) => void;
    const loader = vi.fn<() => Promise<string>>().mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          resolveLoad = resolve;
        }),
    );

    const { rerender } = render(
      <ResourceHarness loader={loader} enabled invalidateOnDisable />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("state")).toHaveTextContent("loading"),
    );

    rerender(
      <ResourceHarness loader={loader} enabled={false} invalidateOnDisable />,
    );
    await act(async () => {
      resolveLoad("迟到的数据");
    });

    expect(screen.getByTestId("state")).toHaveTextContent("loading");
    expect(screen.getByTestId("data")).toHaveTextContent("初始");
  });

  it("重复刷新时只采纳最新一次读取", async () => {
    const pending: Array<(value: string) => void> = [];
    const loader = vi.fn<() => Promise<string>>().mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          pending.push(resolve);
        }),
    );

    render(<ResourceHarness loader={loader} enabled />);
    await waitFor(() => expect(loader).toHaveBeenCalledTimes(1));

    await userEvent.click(screen.getByRole("button", { name: "refresh" }));
    expect(loader).toHaveBeenCalledTimes(2);

    await act(async () => {
      pending[1]?.("最新数据");
    });
    expect(screen.getByTestId("data")).toHaveTextContent("最新数据");

    await act(async () => {
      pending[0]?.("过期数据");
    });
    expect(screen.getByTestId("data")).toHaveTextContent("最新数据");
  });

  it("按 pollMs 轮询，并在 keepStateWhileLoading 时保持 ready", async () => {
    vi.useFakeTimers();
    const pending: Array<(value: string) => void> = [];
    const loader = vi.fn<() => Promise<string>>().mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          pending.push(resolve);
        }),
    );

    render(
      <ResourceHarness loader={loader} enabled pollMs={1000} keepStateWhileLoading />,
    );
    await act(async () => {
      pending[0]?.("第一版");
    });
    expect(screen.getByTestId("state")).toHaveTextContent("ready");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
    });
    expect(loader).toHaveBeenCalledTimes(2);
    // 轮询期间保持 ready，不回落到 loading。
    expect(screen.getByTestId("state")).toHaveTextContent("ready");
    expect(screen.getByTestId("data")).toHaveTextContent("第一版");

    await act(async () => {
      pending[1]?.("第二版");
    });
    expect(screen.getByTestId("data")).toHaveTextContent("第二版");
    expect(screen.getByTestId("state")).toHaveTextContent("ready");
  });
});

describe("useSaveAction", () => {
  it("保存中置 saving，成功后返回结果并清空错误", async () => {
    let resolveSave!: (value: string) => void;
    const action = vi.fn<() => Promise<string>>().mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          resolveSave = resolve;
        }),
    );
    const onError = vi.fn();

    render(<SaveHarness action={action} onError={onError} />);
    await userEvent.click(screen.getByRole("button", { name: "save" }));

    expect(screen.getByTestId("saving")).toHaveTextContent("true");
    expect(onError).toHaveBeenCalledWith(null);

    await act(async () => {
      resolveSave("已保存");
    });

    await waitFor(() =>
      expect(screen.getByTestId("saving")).toHaveTextContent("false"),
    );
    expect(screen.getByTestId("result")).toHaveTextContent("已保存");
    expect(onError).toHaveBeenCalledTimes(1);
  });

  it("保存失败写入 describeError 文案并重新抛出", async () => {
    const action = vi
      .fn<() => Promise<string>>()
      .mockRejectedValueOnce(new Error("核心拒绝保存"))
      .mockRejectedValueOnce(undefined);
    const onError = vi.fn();

    render(<SaveHarness action={action} onError={onError} />);
    await userEvent.click(screen.getByRole("button", { name: "save" }));

    await waitFor(() =>
      expect(screen.getByTestId("result")).toHaveTextContent("已抛出"),
    );
    expect(screen.getByTestId("saving")).toHaveTextContent("false");
    expect(onError).toHaveBeenLastCalledWith("核心拒绝保存");

    await userEvent.click(screen.getByRole("button", { name: "save" }));

    await waitFor(() =>
      expect(onError).toHaveBeenLastCalledWith("保存测试设置失败。"),
    );
    expect(screen.getByTestId("saving")).toHaveTextContent("false");
  });
});
