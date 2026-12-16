import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { t as translate, tPlural, useI18n } from "../i18n";
import {
  captureDroppedPaths,
  formatDroppedCaptureMessage,
} from "../lib/fileDrop";
import { BrandMark } from "../components/BrandMark";
import { startFloatingWindowDrag } from "../platform/tauriWindow";

export interface FloatingBallProps {
  bridge: DesktopBridge;
}

/**
 * 桌面浮窗：96×96 浮窗里的一枚双面片磁贴。
 * - 点击磁贴唤起主窗口；
 * - 按住拖动调用原生窗口拖动（浏览器预览中无操作）；
 * - 文件拖到磁贴上松手即收入，不打开主窗口；
 * - 鼠标悬浮或文件拖入时两片面片张开，移开或松手后合并。
 *
 * 磁贴背景色读「图标与浮窗」设置里桌面浮窗自己的那一份，与应用内图标互不影响。
 * 不再提供「+」快速收入面板：文字收入统一走主窗口。
 */
export function FloatingBall({ bridge }: FloatingBallProps) {
  const { t } = useI18n();
  const [actionError, setActionError] = useState<string | null>(null);
  const [dropActive, setDropActive] = useState(false);
  const [dropNotice, setDropNotice] = useState<string | null>(null);
  const [dropError, setDropError] = useState<string | null>(null);
  // 按下时磁贴收紧，松开恢复。
  const [pulled, setPulled] = useState(false);
  // 指针悬停时磁贴上浮，两片面片张开。
  const [hovered, setHovered] = useState(false);

  const suppressClickRef = useRef(false);
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const isMock = bridge.info.runtime === "mock";

  // 悬浮球也接受文件投放：拖到图标上松手即可收入，不打开主窗口。
  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      return;
    }
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let hideTimer: number | undefined;
    let webview: ReturnType<typeof getCurrentWebview>;
    try {
      webview = getCurrentWebview();
    } catch {
      return;
    }

    const showNotice = (text: string) => {
      setDropNotice(text);
      if (hideTimer !== undefined) {
        window.clearTimeout(hideTimer);
      }
      hideTimer = window.setTimeout(() => {
        setDropNotice(null);
        setDropError(null);
      }, 5000);
    };

    void webview
      .onDragDropEvent((event) => {
        if (disposed) {
          return;
        }
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          setDropActive(true);
        } else if (payload.type === "leave") {
          setDropActive(false);
        } else if (payload.type === "drop") {
          setDropActive(false);
          if (payload.paths.length === 0) {
            return;
          }
          setDropNotice(translate("floating.drop.saving"));
          setDropError(null);
          void captureDroppedPaths(bridge, payload.paths)
            .then((summary) => {
              if (disposed) {
                return;
              }
              const notice = formatDroppedCaptureMessage(summary, true);
              if (summary.captured > 0 && notice) {
                showNotice(notice);
              } else {
                setDropNotice(null);
              }
              if (summary.failed > 0) {
                setDropError(
                  summary.firstError ??
                    tPlural("floating.drop.failedCount", summary.failed),
                );
              }
            })
            .catch((dropFailure: unknown) => {
              if (!disposed) {
                setDropNotice(null);
                setDropError(
                  describeError(dropFailure, translate("floating.drop.error")),
                );
              }
            });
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
          setDropError(
            describeError(listenerError, translate("floating.drop.unavailable")),
          );
        }
      });

    return () => {
      disposed = true;
      if (hideTimer !== undefined) {
        window.clearTimeout(hideTimer);
      }
      unlisten?.();
    };
  }, [bridge]);

  const openMainWindow = async () => {
    if (suppressClickRef.current) {
      suppressClickRef.current = false;
      return;
    }
    setActionError(null);
    try {
      await bridge.openMainWindow();
    } catch (openError) {
      setActionError(describeError(openError, t("floating.error.openMain")));
    }
  };

  const handlePointerDown = (event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) {
      return;
    }
    dragStartRef.current = { x: event.clientX, y: event.clientY };
    setPulled(true);

    // 指针可能在按钮外抬起（尤其是拖动时由系统接管），统一在 window 上收尾。
    const release = () => {
      setPulled(false);
      window.removeEventListener("pointerup", release);
      window.removeEventListener("pointercancel", release);
    };
    window.addEventListener("pointerup", release);
    window.addEventListener("pointercancel", release);

    const handlePointerMove = (moveEvent: PointerEvent) => {
      const start = dragStartRef.current;
      if (!start) {
        return;
      }
      const distance = Math.hypot(
        moveEvent.clientX - start.x,
        moveEvent.clientY - start.y,
      );
      if (distance <= 5) {
        return;
      }

      dragStartRef.current = null;
      setPulled(false);
      suppressClickRef.current = true;
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 400);
      window.removeEventListener("pointermove", handlePointerMove);
      void startFloatingWindowDrag().catch((dragError) => {
        setActionError(describeError(dragError, t("floating.error.drag")));
      });
    };

    const handlePointerUp = () => {
      dragStartRef.current = null;
      window.removeEventListener("pointermove", handlePointerMove);
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp, { once: true });
  };

  return (
    <div className="floating-root">
      <div className="floating-ball-wrap">
        <button
          type="button"
          className={`floating-ball${dropActive ? " is-drop-target" : ""}${
            pulled ? " is-pulled" : ""
          }${hovered ? " is-hover" : ""}`}
          aria-label={t("floating.openMainLabel")}
          title={
            isMock
              ? t("floating.openMainTitleMock")
              : t("floating.openMainTitle")
          }
          onClick={() => void openMainWindow()}
          onPointerDown={handlePointerDown}
          onPointerEnter={() => setHovered(true)}
          onPointerLeave={() => {
            setHovered(false);
            setPulled(false);
          }}
          onPointerCancel={() => setPulled(false)}
        >
          <BrandMark
            size={76}
            surface="floating"
            state={dropActive || hovered ? "open" : "merged"}
            className="floating-mark"
          />
          {dropActive ? (
            <span className="floating-drop-overlay" aria-hidden="true">
              {t("floating.dropHere")}
            </span>
          ) : null}
        </button>
        {dropNotice ? (
          <p className="floating-drop-status" role="status" aria-live="polite">
            {dropNotice}
          </p>
        ) : null}
        {dropError ? (
          <p className="floating-drop-error" role="alert" title={dropError}>
            {dropError}
          </p>
        ) : null}
      </div>
      {actionError ? (
        <p className="floating-inline-error" role="alert" title={actionError}>
          {actionError}
        </p>
      ) : null}
    </div>
  );
}
