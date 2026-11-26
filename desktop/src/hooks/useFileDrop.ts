import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";
import { MAX_DROP_FILES, captureDroppedPaths } from "../lib/fileDrop";

export interface FileDropController {
  /** 拖动文件悬停在窗口上时显示投放提示层。 */
  active: boolean;
  message: string | null;
  error: string | null;
  /** 收入显式选中的绝对路径（拖放或原生文件选择器共用）。 */
  capturePaths: (paths: string[]) => Promise<void>;
}

/**
 * 主窗口的原生文件收入。
 *
 * 拖放事件由 Tauri 提供；文件选择器返回的也是同一类绝对路径。两条路径都
 * 复用 `captureDroppedPaths` 逐个调用桥接层，因此错误提示与数量限制一致。
 * 只在 Tauri/真实核心模式下注册监听；浏览器 Mock 预览不涉及本机路径。
 */
export function useFileDrop(
  bridge: DesktopBridge,
  onCaptured: (items: LibraryItem[]) => void,
): FileDropController {
  const [active, setActive] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const onCapturedRef = useRef(onCaptured);
  const busyRef = useRef(false);
  const disposedRef = useRef(false);

  useEffect(() => {
    onCapturedRef.current = onCaptured;
  }, [onCaptured]);

  const capturePaths = useCallback(
    async (paths: string[]) => {
      if (busyRef.current || paths.length === 0) {
        return;
      }
      busyRef.current = true;
      setMessage("正在收入文件…");
      setError(null);
      try {
        const summary = await captureDroppedPaths(bridge, paths);
        if (disposedRef.current) {
          return;
        }
        if (summary.captured > 0) {
          const skippedHint =
            summary.skipped > 0
              ? `（已忽略超出的 ${summary.skipped} 个）`
              : "";
          setMessage(
            `已收入 ${summary.captured} 个文件，后台解析中${skippedHint}`,
          );
          onCapturedRef.current(summary.items);
        } else {
          setMessage(null);
        }
        if (summary.failed > 0) {
          setError(
            summary.firstError ??
              `${summary.failed} 个文件收入失败，请稍后重试。`,
          );
        } else if (summary.captured === 0 && summary.skipped > 0) {
          setError(`一次最多收入 ${MAX_DROP_FILES} 个文件。`);
        }
      } catch (captureError: unknown) {
        if (!disposedRef.current) {
          setError(describeError(captureError, "文件收入失败，请稍后重试。"));
        }
      } finally {
        busyRef.current = false;
      }
    },
    [bridge],
  );

  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      return;
    }

    disposedRef.current = false;
    let unlisten: (() => void) | undefined;
    let webview: ReturnType<typeof getCurrentWebview>;
    try {
      webview = getCurrentWebview();
    } catch {
      // 浏览器预览或测试环境没有 Tauri webview；拖放能力不可用即可。
      return;
    }

    void webview
      .onDragDropEvent((event) => {
        if (disposedRef.current) {
          return;
        }
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          setActive(true);
        } else if (payload.type === "leave") {
          setActive(false);
        } else if (payload.type === "drop") {
          setActive(false);
          void capturePaths(payload.paths);
        }
      })
      .then((stopListening) => {
        if (disposedRef.current) {
          stopListening();
        } else {
          unlisten = stopListening;
        }
      })
      .catch((listenerError: unknown) => {
        if (!disposedRef.current) {
          setError(describeError(listenerError, "文件拖放暂不可用。"));
        }
      });

    return () => {
      disposedRef.current = true;
      unlisten?.();
    };
  }, [bridge, capturePaths]);

  return { active, message, error, capturePaths };
}
