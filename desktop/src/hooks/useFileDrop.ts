import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";
import { MAX_DROP_FILES, captureDroppedPaths } from "../lib/fileDrop";

export interface FileDropController {
  /** 拖动文件悬停在窗口上时显示投放提示层。 */
  active: boolean;
  message: string | null;
  error: string | null;
}

/**
 * 主窗口的原生文件拖放收入。
 *
 * 只在 Tauri/真实核心模式下注册监听；浏览器 Mock 预览不涉及本机路径。
 * 拖放事件由 Tauri 提供，路径来自用户显式投放，随后逐个调用桥接层。
 */
export function useFileDrop(
  bridge: DesktopBridge,
  onCaptured: (items: LibraryItem[]) => void,
): FileDropController {
  const [active, setActive] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const onCapturedRef = useRef(onCaptured);

  useEffect(() => {
    onCapturedRef.current = onCaptured;
  }, [onCaptured]);

  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      return;
    }

    let disposed = false;
    let unlisten: (() => void) | undefined;
    let busy = false;

    const handleDrop = (paths: string[]) => {
      if (busy || paths.length === 0) {
        return;
      }
      busy = true;
      setMessage("正在收入文件…");
      setError(null);
      void captureDroppedPaths(bridge, paths)
        .then((summary) => {
          if (disposed) {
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
        })
        .catch((captureError: unknown) => {
          if (!disposed) {
            setError(describeError(captureError, "文件收入失败，请稍后重试。"));
          }
        })
        .finally(() => {
          busy = false;
        });
    };

    void getCurrentWebview()
      .onDragDropEvent((event) => {
        if (disposed) {
          return;
        }
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          setActive(true);
        } else if (payload.type === "leave") {
          setActive(false);
        } else if (payload.type === "drop") {
          setActive(false);
          handleDrop(payload.paths);
        }
      })
      .then((stopListening) => {
        if (disposed) {
          stopListening();
        } else {
          unlisten = stopListening;
        }
      })
      .catch((listenerError: unknown) => {
        if (!disposed) {
          setError(describeError(listenerError, "文件拖放暂不可用。"));
        }
      });

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [bridge]);

  return { active, message, error };
}
