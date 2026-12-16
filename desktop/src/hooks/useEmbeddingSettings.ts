import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError, DesktopBridgeError } from "../bridge/DesktopBridge";
import type {
  EmbeddingDownloadProgress,
  EmbeddingPage,
  EmbeddingRebuildProgress,
  EmbeddingSettingsInput,
  EmbeddingVectorStatus,
} from "../bridge/types";
import { t } from "../i18n";
import { useAsyncResource, useSaveAction } from "./useAsyncResource";

/** 向量检索设置分区的完整控制器。 */
export interface EmbeddingSettingsController {
  page: EmbeddingPage | null;
  state: "idle" | "loading" | "ready" | "error";
  error: string | null;
  saving: boolean;
  downloading: boolean;
  progress: EmbeddingDownloadProgress | null;
  rebuilding: boolean;
  rebuildProgress: EmbeddingRebuildProgress | null;
  notice: string | null;
  setNotice: (notice: string | null) => void;
  save: (input: EmbeddingSettingsInput) => Promise<void>;
  download: (modelId: string) => Promise<void>;
  cancelDownload: () => Promise<void>;
  deleteModel: (modelId: string) => Promise<void>;
  verifyModel: (modelId: string) => Promise<boolean>;
  rebuild: () => Promise<void>;
  refresh: () => void;
}

const INACTIVE_PROGRESS: EmbeddingDownloadProgress = {
  active: false,
  modelId: "",
  downloadedBytes: 0,
  totalBytes: 0,
  file: "",
  filesDone: 0,
  filesTotal: 0,
};

const PROGRESS_POLL_MS = 500;

/**
 * 向量检索设置：读取 embedding 页、保存设置、下载内置模型并轮询进度、
 * 删除/校验模型与重建向量索引。
 *
 * 下载/重建都是阻塞命令：调用方只 await 一次，进度由独立的 progress 命令
 * 轮询；关闭设置或卸载后轮询立即停止，迟到结果不再写入 React 状态。
 */
export function useEmbeddingSettings(
  bridge: DesktopBridge,
  enabled: boolean,
): EmbeddingSettingsController {
  const resource = useAsyncResource<EmbeddingPage | null>({
    loader: () => bridge.getEmbeddingPage(),
    initial: null,
    errorMessage: t("hook.embedding.loadFailed"),
    enabled,
    invalidateOnDisable: true,
  });
  const { data: page, state, error, setData, setError, markReady, refresh } =
    resource;
  const { saving, run } = useSaveAction({ onError: setError });
  const [downloading, setDownloading] = useState(false);
  const [progress, setProgress] = useState<EmbeddingDownloadProgress | null>(
    null,
  );
  const [rebuilding, setRebuilding] = useState(false);
  const [rebuildProgress, setRebuildProgress] =
    useState<EmbeddingRebuildProgress | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const pollTimerRef = useRef<number | null>(null);
  const rebuildPollTimerRef = useRef<number | null>(null);
  const downloadPollingRef = useRef(false);
  const rebuildPollingRef = useRef(false);

  const stopPolling = useCallback(() => {
    downloadPollingRef.current = false;
    if (pollTimerRef.current !== null) {
      window.clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const stopRebuildPolling = useCallback(() => {
    rebuildPollingRef.current = false;
    if (rebuildPollTimerRef.current !== null) {
      window.clearTimeout(rebuildPollTimerRef.current);
      rebuildPollTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      stopPolling();
      stopRebuildPolling();
    };
  }, [stopPolling, stopRebuildPolling]);

  const pollProgress = useCallback(() => {
    downloadPollingRef.current = true;
    const tick = () => {
      if (!mountedRef.current || !downloadPollingRef.current) {
        return;
      }
      void bridge
        .embeddingModelDownloadProgress()
        .then((next) => {
          if (!mountedRef.current || !downloadPollingRef.current) {
            return;
          }
          setProgress((current) => {
            if (next.active) {
              return next;
            }
            return current?.modelId ? current : next;
          });
          // 阻塞命令可能还没在核心侧开始，第一拍 active=false；保留初始 modelId，
          // 由 download 的 finally 统一清空，避免进度条和取消按钮在起跳瞬间闪失。
          pollTimerRef.current = window.setTimeout(tick, PROGRESS_POLL_MS);
        })
        .catch(() => {
          // 进度读取失败不终止下载本身：下一拍继续尝试，最终结果以
          // downloadEmbeddingModel 的 resolve/reject 为准。
          if (mountedRef.current && downloadPollingRef.current) {
            pollTimerRef.current = window.setTimeout(tick, PROGRESS_POLL_MS);
          }
        });
    };
    tick();
  }, [bridge]);

  const pollRebuildProgress = useCallback(() => {
    rebuildPollingRef.current = true;
    const tick = () => {
      if (!mountedRef.current || !rebuildPollingRef.current) {
        return;
      }
      void bridge
        .getVectorRebuildProgress()
        .then((next) => {
          if (!mountedRef.current || !rebuildPollingRef.current) {
            return;
          }
          setRebuildProgress(next);
          // 与下载相同：重建命令的第一拍可能尚未置 active，继续轮询，
          // 由 rebuild 的 finally 停止。
          rebuildPollTimerRef.current = window.setTimeout(
            tick,
            PROGRESS_POLL_MS,
          );
        })
        .catch(() => {
          // 重建本身的 resolve/reject 才是最终结果；进度读取失败继续重试。
          if (mountedRef.current && rebuildPollingRef.current) {
            rebuildPollTimerRef.current = window.setTimeout(
              tick,
              PROGRESS_POLL_MS,
            );
          }
        });
    };
    tick();
  }, [bridge]);

  const save = useCallback(
    async (input: EmbeddingSettingsInput) => {
      await run(async () => {
        const next = await bridge.saveEmbeddingSettings(input);
        setData(next);
        markReady();
        setNotice(t("hook.embedding.savedNotice"));
      }, t("hook.embedding.saveFailed"));
    },
    [bridge, markReady, run, setData],
  );

  const download = useCallback(
    async (modelId: string) => {
      setNotice(null);
      setError(null);
      setDownloading(true);
      setProgress({ ...INACTIVE_PROGRESS, active: true, modelId });
      pollProgress();
      try {
        await bridge.downloadEmbeddingModel(modelId);
        if (!mountedRef.current) {
          return;
        }
        const next = await bridge.getEmbeddingPage();
        if (!mountedRef.current) {
          return;
        }
        setData(next);
        markReady();
        setNotice(t("hook.embedding.downloadedNotice", { modelId }));
      } catch (failure) {
        if (!mountedRef.current) {
          return;
        }
        const code =
          failure instanceof DesktopBridgeError ? failure.code : "";
        if (code === "llm_cancelled") {
          setNotice(t("hook.embedding.downloadCancelledNotice"));
        } else {
          setError(describeError(failure, t("hook.embedding.downloadFailed")));
        }
      } finally {
        if (mountedRef.current) {
          setDownloading(false);
          setProgress(null);
        }
        stopPolling();
      }
    },
    [bridge, markReady, pollProgress, setData, setError, stopPolling],
  );

  const cancelDownload = useCallback(async () => {
    try {
      const result = await bridge.cancelEmbeddingModelDownload();
      if (!result.cancelled) {
        setNotice(t("hook.embedding.noActiveDownload"));
      }
    } catch (failure) {
      setError(
        describeError(failure, t("hook.embedding.cancelDownloadFailed")),
      );
    }
  }, [bridge, setError]);

  const deleteModel = useCallback(
    async (modelId: string) => {
      await run(async () => {
        const models = await bridge.deleteEmbeddingModel(modelId);
        const current = page;
        if (current) {
          setData({ ...current, models });
        } else {
          setData(await bridge.getEmbeddingPage());
        }
        markReady();
        setNotice(t("hook.embedding.deletedNotice", { modelId }));
      }, t("hook.embedding.deleteFailed"));
    },
    [bridge, markReady, page, run, setData],
  );

  const verifyModel = useCallback(
    async (modelId: string): Promise<boolean> => {
      try {
        const verified = await bridge.verifyEmbeddingModel(modelId);
        setNotice(
          verified
            ? t("hook.embedding.verifyPassed", { modelId })
            : t("hook.embedding.verifyFailedNotice", { modelId }),
        );
        return verified;
      } catch (failure) {
        setError(describeError(failure, t("hook.embedding.verifyFailed")));
        return false;
      }
    },
    [bridge, setError],
  );

  const rebuild = useCallback(async () => {
    setRebuilding(true);
    setError(null);
    setNotice(null);
    setRebuildProgress({ active: true, completedChunks: 0, totalChunks: 0 });
    pollRebuildProgress();
    try {
      const vector: EmbeddingVectorStatus = await bridge.rebuildVectorIndex();
      if (!mountedRef.current) {
        return;
      }
      setData((current) => (current ? { ...current, vector } : current));
      markReady();
      setNotice(t("hook.embedding.rebuiltNotice"));
    } catch (failure) {
      if (mountedRef.current) {
        setError(describeError(failure, t("hook.embedding.rebuildFailed")));
      }
    } finally {
      stopRebuildPolling();
      if (mountedRef.current) {
        setRebuilding(false);
        setRebuildProgress((current) =>
          current
            ? { ...current, active: false, completedChunks: current.totalChunks }
            : null,
        );
      }
    }
  }, [
    bridge,
    markReady,
    pollRebuildProgress,
    setData,
    setError,
    stopRebuildPolling,
  ]);

  return {
    page,
    state,
    error,
    saving,
    downloading,
    progress,
    rebuilding,
    rebuildProgress,
    notice,
    setNotice,
    save,
    download,
    cancelDownload,
    deleteModel,
    verifyModel,
    rebuild,
    refresh,
  };
}
