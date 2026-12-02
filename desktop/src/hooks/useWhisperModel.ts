import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  WhisperDownloadProgress,
  WhisperModelStatus,
} from "../bridge/types";
import { useAsyncResource } from "./useAsyncResource";

export type WhisperModelState = "idle" | "loading" | "ready" | "error";

export interface WhisperModelController {
  status: WhisperModelStatus | null;
  state: WhisperModelState;
  error: string | null;
  /** 下载/导入/指定路径正在进行，按钮据此禁用。 */
  busy: boolean;
  progress: WhisperDownloadProgress | null;
  /** 最近一次成功操作或取消请求的提示。 */
  notice: string | null;
  refresh: () => void;
  download: (profileId: string) => Promise<void>;
  cancelDownload: () => Promise<void>;
  importModel: (path: string) => Promise<void>;
  usePath: (path: string) => Promise<void>;
}

const PROGRESS_POLL_MS = 1000;

/**
 * whisper.cpp 模型获取的状态机。
 *
 * 下载、导入、路径校验全部经 `DesktopBridge` 落到核心；界面只轮询进度并
 * 显示安全状态（名称/大小/可用性），不直接读写文件、不拼接 URL。下载被取消
 * 或失败时如实显示核心错误，不伪造“已安装”。
 */
export function useWhisperModel(
  bridge: DesktopBridge,
  enabled: boolean,
  onModelChanged?: () => void,
): WhisperModelController {
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<WhisperDownloadProgress | null>(
    null,
  );
  const [notice, setNotice] = useState<string | null>(null);
  const pollRef = useRef<number | null>(null);

  const model = useAsyncResource<WhisperModelStatus | null>({
    loader: () => bridge.getWhisperModelStatus(),
    initial: null,
    errorMessage: "无法读取 whisper 模型状态。",
    enabled,
  });
  const {
    setData: setStatus,
    setError,
    markReady,
    refresh,
  } = model;

  const stopPolling = useCallback(() => {
    if (pollRef.current !== null) {
      window.clearInterval(pollRef.current);
      pollRef.current = null;
    }
  }, []);

  useEffect(() => {
    if (!enabled) {
      return undefined;
    }
    // 关闭面板或卸载时停止下载进度轮询（进度轮询只由下载启动）。
    return stopPolling;
  }, [enabled, stopPolling]);

  useEffect(() => stopPolling, [stopPolling]);

  const startPolling = useCallback(() => {
    if (pollRef.current !== null) {
      return;
    }
    pollRef.current = window.setInterval(() => {
      void bridge
        .whisperModelDownloadProgress()
        .then(setProgress)
        .catch(() => {
          // 进度轮询失败不覆盖主状态的错误；下载本身仍会给出最终结果。
        });
    }, PROGRESS_POLL_MS);
  }, [bridge]);

  const run = useCallback(
    async (
      action: () => Promise<WhisperModelStatus>,
      successMessage: string,
    ) => {
      setBusy(true);
      setError(null);
      setNotice(null);
      try {
        const next = await action();
        setStatus(next);
        markReady();
        setNotice(successMessage);
        onModelChanged?.();
      } catch (failure) {
        setError(describeError(failure, "模型操作失败。"));
      } finally {
        setBusy(false);
        stopPolling();
        setProgress(null);
      }
    },
    [markReady, onModelChanged, setError, setStatus, stopPolling],
  );

  const download = useCallback(
    async (profileId: string) => {
      startPolling();
      setProgress({
        active: true,
        profileId,
        downloadedBytes: 0,
        totalBytes: 0,
      });
      await run(
        () => bridge.downloadWhisperModel(profileId),
        "模型已下载、校验并启用。",
      );
    },
    [bridge, run, startPolling],
  );

  const cancelDownload = useCallback(async () => {
    try {
      const result = await bridge.cancelWhisperModelDownload();
      setNotice(
        result.cancelled
          ? "已请求取消下载；已下载的部分会保留以便续传。"
          : "当前没有正在进行的模型下载。",
      );
    } catch (cancelError) {
      setError(describeError(cancelError, "无法取消模型下载。"));
    }
  }, [bridge, setError]);

  const importModel = useCallback(
    async (path: string) => {
      await run(
        () => bridge.importWhisperModel(path),
        "模型已导入受管目录并启用。",
      );
    },
    [bridge, run],
  );

  const usePath = useCallback(
    async (path: string) => {
      await run(
        () => bridge.setWhisperModelPath(path),
        "已校验并启用该模型文件。",
      );
    },
    [bridge, run],
  );

  return {
    status: model.data,
    state: model.state,
    error: model.error,
    busy,
    progress,
    notice,
    refresh,
    download,
    cancelDownload,
    importModel,
    usePath,
  };
}
