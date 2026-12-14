import { useCallback, useEffect, useRef, useState } from "react";
import type { CaptureNotice } from "../lib/captureFeedback";

export type CaptureToastState = CaptureNotice & { id: number };

export type ShowCaptureToastInput = CaptureNotice & {
  /** 自动消失毫秒数；传 `null` 则常驻直到新通知替换或手动关闭。 */
  durationMs?: number | null;
};

export interface CaptureToastController {
  toast: CaptureToastState | null;
  showToast: (input: ShowCaptureToastInput) => void;
  dismissToast: () => void;
}

const DEFAULT_SUCCESS_DURATION_MS = 4000;
const DEFAULT_ERROR_DURATION_MS = 6000;

function resolveDurationMs(input: ShowCaptureToastInput): number | null {
  if (input.durationMs !== undefined) {
    return input.durationMs;
  }
  if (input.tone === "success") {
    return DEFAULT_SUCCESS_DURATION_MS;
  }
  if (input.tone === "error") {
    return DEFAULT_ERROR_DURATION_MS;
  }
  return null;
}

/**
 * 捕获结果 Tips 状态管理：
 * - 单一队列语义：新提醒替换旧提醒并重新计算自动关闭计时；
 * - 回调引用始终稳定，便于透传至各输入口而无需反复重绑监听器；
 * - 不写 `localStorage` 与 `console`，组件卸载或隐藏时清理定时器。
 */
export function useCaptureToast(): CaptureToastController {
  const [toast, setToast] = useState<CaptureToastState | null>(null);
  const idRef = useRef(0);
  const timerRef = useRef<number | null>(null);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const dismissToast = useCallback(() => {
    clearTimer();
    setToast(null);
  }, [clearTimer]);

  const showToast = useCallback(
    (input: ShowCaptureToastInput) => {
      clearTimer();
      const nextId = ++idRef.current;
      const { durationMs: _ignored, ...notice } = input;
      setToast({ ...notice, id: nextId });

      const timeoutMs = resolveDurationMs(input);
      if (timeoutMs !== null && timeoutMs > 0) {
        timerRef.current = window.setTimeout(() => {
          timerRef.current = null;
          setToast((current) =>
            current && current.id === nextId ? null : current,
          );
        }, timeoutMs);
      }
    },
    [clearTimer],
  );

  useEffect(() => {
    return () => {
      clearTimer();
    };
  }, [clearTimer]);

  return { toast, showToast, dismissToast };
}
