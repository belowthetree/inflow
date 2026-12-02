import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Dispatch, SetStateAction } from "react";
import { describeError } from "../bridge/DesktopBridge";

/** 读取型资源的四种状态；与各设置/数据 hook 原有的字面量联合类型一致。 */
export type AsyncState = "idle" | "loading" | "ready" | "error";

/**
 * 在途请求序号：只有最新一次请求的结果可以写回状态。
 *
 * 关闭设置面板、保存覆盖读取等场景需要主动作废在途请求时调用 `invalidate`。
 */
export interface RequestGuard {
  /** 开始一次新请求并返回它的序号。 */
  next(): number;
  /** 该序号是否仍是当前请求（迟到响应返回 false）。 */
  isCurrent(id: number): boolean;
  /** 作废所有在途请求，语义等价于“再开一次请求但不关心结果”。 */
  invalidate(): void;
}

export function useRequestGuard(): RequestGuard {
  const requestRef = useRef(0);
  const next = useCallback(() => {
    requestRef.current += 1;
    return requestRef.current;
  }, []);
  const isCurrent = useCallback(
    (id: number) => id === requestRef.current,
    [],
  );
  const invalidate = useCallback(() => {
    requestRef.current += 1;
  }, []);
  return useMemo(
    () => ({ next, isCurrent, invalidate }),
    [invalidate, isCurrent, next],
  );
}

export interface AsyncResource<T> {
  data: T;
  state: AsyncState;
  error: string | null;
  /** 重新读取一次；Promise 在结果写入或按序号丢弃后完成。 */
  load: () => Promise<void>;
  /** 忽略结果地重新读取，供 onClick 等同步入口使用。 */
  refresh: () => void;
  /** 外部写入（保存成功等）直接替换数据，不改变 state。 */
  setData: Dispatch<SetStateAction<T>>;
  /** 外部流程写入错误文案；保存失败与 load 共用同一个错误槽位。 */
  setError: (message: string | null) => void;
  /** 外部写入成功后置为 ready；不碰 error（错误已在流程开始时清空）。 */
  markReady: () => void;
  /** 资源实际使用的序号守卫，保存等流程可用它作废在途读取。 */
  guard: RequestGuard;
}

export interface AsyncResourceOptions<T> {
  loader: () => Promise<T>;
  initial: T;
  /** 传给 describeError 的兜底文案。 */
  errorMessage: string;
  /** 为 false 时不自动读取（设置面板关闭时保持 idle）。默认 true。 */
  enabled?: boolean;
  /** 轮询间隔；0/undefined 表示不轮询。 */
  pollMs?: number;
  /** 轮询时保持 ready 而不是回到 loading（首轮或重试仍显示 loading）。 */
  keepStateWhileLoading?: boolean;
  /** 关闭/卸载时作废在途请求：迟到的读取结果不再写入状态。 */
  invalidateOnDisable?: boolean;
  /** 复用外部守卫（保存流程需要主动作废在途读取时传入）。 */
  guard?: RequestGuard;
}

/**
 * 读取型资源的通用状态机：loading/ready/error、迟到响应丢弃、可选轮询。
 *
 * 保留各 hook 原有语义：每次 load 先置 loading 并清空错误，成功后写入数据并
 * 置 ready，失败只写 describeError 文案；序号过期（关闭面板、保存覆盖读取、
 * 重复刷新）的响应一律丢弃。`loader`/`errorMessage` 通过 ref 取最新值，因此
 * 调用方可以直接传内联箭头函数而不必 useCallback。
 */
export function useAsyncResource<T>(
  options: AsyncResourceOptions<T>,
): AsyncResource<T> {
  const [data, setData] = useState<T>(options.initial);
  const [state, setState] = useState<AsyncState>("idle");
  const [error, setError] = useState<string | null>(null);

  // 无条件创建内部守卫以保持 hooks 调用顺序稳定；传入外部守卫时它不参与请求。
  const internalGuard = useRequestGuard();
  const guard = options.guard ?? internalGuard;

  const latestRef = useRef({
    loader: options.loader,
    errorMessage: options.errorMessage,
    keepStateWhileLoading: options.keepStateWhileLoading ?? false,
  });

  useEffect(() => {
    latestRef.current = {
      loader: options.loader,
      errorMessage: options.errorMessage,
      keepStateWhileLoading: options.keepStateWhileLoading ?? false,
    };
  });

  const load = useCallback(async () => {
    const requestId = guard.next();
    const { keepStateWhileLoading } = latestRef.current;
    setState((current) =>
      keepStateWhileLoading && current === "ready" ? current : "loading",
    );
    setError(null);
    try {
      const next = await latestRef.current.loader();
      if (!guard.isCurrent(requestId)) {
        return;
      }
      setData(next);
      setState("ready");
    } catch (loadError) {
      if (!guard.isCurrent(requestId)) {
        return;
      }
      setState("error");
      setError(describeError(loadError, latestRef.current.errorMessage));
    }
  }, [guard]);

  const refresh = useCallback(() => {
    void load();
  }, [load]);

  const markReady = useCallback(() => setState("ready"), []);

  const enabled = options.enabled ?? true;
  const pollMs = options.pollMs ?? 0;
  const invalidateOnDisable = options.invalidateOnDisable ?? false;

  useEffect(() => {
    if (!enabled) {
      return undefined;
    }
    void load();
    const interval =
      pollMs > 0 ? window.setInterval(refresh, pollMs) : null;
    return () => {
      if (interval !== null) {
        window.clearInterval(interval);
      }
      if (invalidateOnDisable) {
        // 关闭面板或卸载后，迟到的读取结果不能再写入状态。
        guard.invalidate();
      }
    };
  }, [enabled, guard, invalidateOnDisable, load, pollMs, refresh]);

  return {
    data,
    state,
    error,
    load,
    refresh,
    setData,
    setError,
    markReady,
    guard,
  };
}

export interface SaveAction {
  saving: boolean;
  run<R>(action: () => Promise<R>, errorMessage: string): Promise<R>;
}

export interface SaveActionOptions {
  /**
   * 错误文案的去处：开始时收到 null（清空上一次错误），失败时收到
   * describeError 的结果。保存失败仍会向上抛出，由调用方决定是否吞掉。
   */
  onError?: (message: string | null) => void;
}

/**
 * 保存流程的 saving 标志与错误处理。
 *
 * 与各 hook 原有保存语义一致：同步置 saving、清空错误，失败写 describeError
 * 文案并重新抛出，成功时由 action 自己更新数据/状态（见 AsyncResource.markReady）。
 */
export function useSaveAction(
  options: SaveActionOptions = {},
): SaveAction {
  const [saving, setSaving] = useState(false);
  const onErrorRef = useRef(options.onError);

  useEffect(() => {
    onErrorRef.current = options.onError;
  }, [options.onError]);

  const run = useCallback(
    async <R,>(action: () => Promise<R>, errorMessage: string): Promise<R> => {
      setSaving(true);
      onErrorRef.current?.(null);
      try {
        return await action();
      } catch (failure) {
        onErrorRef.current?.(describeError(failure, errorMessage));
        throw failure;
      } finally {
        setSaving(false);
      }
    },
    [],
  );

  return { saving, run };
}
