import {
  type MouseEvent as ReactMouseEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { CloudPolicy } from "../bridge/types";
import { CaptureToast } from "../components/CaptureToast";
import type { CaptureToastState } from "../hooks/useCaptureToast";
import { t as translate, useI18n } from "../i18n";
import type { CaptureNoticeTone } from "../lib/captureFeedback";

interface CaptureOverlayAppProps {
  bridge: DesktopBridge;
}

interface CaptureOverlayUpdatePayload {
  mode?: string;
  seq?: number;
  tone?: string;
  title?: string;
  message?: string;
  itemId?: string | null;
  token?: number;
  previewText?: string;
  charCount?: number;
  detectedKind?: string;
  sourceAppName?: string;
  sourceProcess?: string;
}

interface SelectionOverlayState {
  seq: number;
  token: number;
  previewText: string;
  charCount: number;
  detectedKind: "webpage" | "text";
  sourceAppName: string;
  sourceProcess: string;
  phase: "idle" | "menu" | "submitting" | "confirmed" | "error";
  savedItemId?: string;
  errorText?: string;
}

function normalizeTone(tone?: string): CaptureNoticeTone {
  if (tone === "success" || tone === "error" || tone === "info") {
    return tone;
  }
  return "info";
}

/**
 * 共享非激活采集浮窗：
 * - 接收桌面壳推送的 `capture-overlay:update` 与 `capture-overlay:hide`；
 * - 按 `seq` 单调去重（包括 hide 后），吞掉冷启动重放中的过期消息；
 * - 承载 `toast` 外部采集反馈与 `selection` 划词操作胶囊，悬停暂停自动隐藏。
 */
export function CaptureOverlayApp({ bridge }: CaptureOverlayAppProps) {
  const { t } = useI18n();
  const [toast, setToast] = useState<CaptureToastState | null>(null);
  const [selection, setSelection] = useState<SelectionOverlayState | null>(null);
  const [hovered, setHovered] = useState(false);
  const lastSeqRef = useRef(0);
  const selectionSeqRef = useRef(0);
  const activeSeqRef = useRef(0);
  const openingRef = useRef(false);
  const confirmingRef = useRef(false);

  useEffect(() => {
    if (bridge.info.runtime !== "tauri") {
      return;
    }
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    void import("@tauri-apps/api/event")
      .then(async ({ listen }) => {
        if (disposed) {
          return;
        }
        const stopUpdate = await listen<CaptureOverlayUpdatePayload>(
          "capture-overlay:update",
          (event) => {
            const payload = event.payload;
            if (
              disposed ||
              !payload ||
              typeof payload.seq !== "number" ||
              !Number.isFinite(payload.seq) ||
              payload.seq <= lastSeqRef.current
            ) {
              return;
            }
            if (payload.mode === "toast") {
              lastSeqRef.current = payload.seq;
              selectionSeqRef.current = 0;
              activeSeqRef.current = payload.seq;
              confirmingRef.current = false;
              setHovered(false);
              setSelection(null);
              setToast({
                id: payload.seq,
                tone: normalizeTone(payload.tone),
                title: payload.title ?? "",
                message: payload.message ?? "",
                itemId: payload.itemId ?? undefined,
              });
              return;
            }
            if (
              payload.mode === "selection" &&
              typeof payload.token === "number"
            ) {
              lastSeqRef.current = payload.seq;
              selectionSeqRef.current = payload.seq;
              activeSeqRef.current = payload.seq;
              confirmingRef.current = false;
              setHovered(false);
              setToast(null);
              setSelection({
                seq: payload.seq,
                token: payload.token,
                previewText: payload.previewText ?? "",
                charCount: payload.charCount ?? 0,
                detectedKind:
                  payload.detectedKind === "webpage" ? "webpage" : "text",
                sourceAppName: payload.sourceAppName ?? "",
                sourceProcess: payload.sourceProcess ?? "",
                phase: "idle",
              });
            }
          },
        );
        if (disposed) {
          stopUpdate();
          return;
        }
        unlisteners.push(stopUpdate);

        const stopHide = await listen<unknown>("capture-overlay:hide", () => {
          if (disposed) {
            return;
          }
          confirmingRef.current = false;
          selectionSeqRef.current = 0;
          activeSeqRef.current = 0;
          setHovered(false);
          setToast(null);
          setSelection(null);
        });
        if (disposed) {
          stopHide();
          return;
        }
        unlisteners.push(stopHide);
      })
      .catch(() => {
        // 非 Tauri 运行时忽略。
      });

    return () => {
      disposed = true;
      for (const stop of unlisteners) {
        stop();
      }
    };
  }, [bridge.info.runtime]);

  const handleOpenItem = useCallback(
    (itemId: string) => {
      openingRef.current = true;
      confirmingRef.current = false;
      selectionSeqRef.current = 0;
      activeSeqRef.current = 0;
      setHovered(false);
      setToast(null);
      setSelection(null);
      void bridge.openCapturedItemInMain(itemId).catch(() => {});
    },
    [bridge],
  );

  const handleDismiss = useCallback(() => {
    if (openingRef.current) {
      openingRef.current = false;
      return;
    }
    confirmingRef.current = false;
    selectionSeqRef.current = 0;
    activeSeqRef.current = 0;
    setHovered(false);
    setToast(null);
    setSelection(null);
    void bridge.dismissCaptureOverlay().catch(() => {});
  }, [bridge]);

  const handleConfirm = useCallback(
    async (cloudPolicy?: CloudPolicy) => {
      if (!selection || confirmingRef.current) {
        return;
      }
      confirmingRef.current = true;
      const targetSeq = selection.seq;
      const targetToken = selection.token;
      setSelection((prev) =>
        prev && prev.seq === targetSeq
          ? { ...prev, phase: "submitting", errorText: undefined }
          : prev,
      );
      try {
        const result = await bridge.confirmSelectionCapture(
          targetToken,
          cloudPolicy,
        );
        if (selectionSeqRef.current !== targetSeq) {
          return;
        }
        setSelection((prev) =>
          prev && prev.seq === targetSeq
            ? { ...prev, phase: "confirmed", savedItemId: result.item.id }
            : prev,
        );
      } catch (err) {
        if (selectionSeqRef.current !== targetSeq) {
          return;
        }
        confirmingRef.current = false;
        setSelection((prev) =>
          prev && prev.seq === targetSeq
            ? {
                ...prev,
                phase: "error",
                errorText: describeError(
                  err,
                  translate("capture.notice.failTitle"),
                ),
              }
            : prev,
        );
      }
    },
    [bridge, selection],
  );

  const handleExcludeApp = useCallback(async () => {
    if (!selection || !selection.sourceProcess || confirmingRef.current) {
      return;
    }
    confirmingRef.current = true;
    const targetSeq = selection.seq;
    const processName = selection.sourceProcess;
    setSelection((prev) =>
      prev && prev.seq === targetSeq
        ? { ...prev, phase: "submitting", errorText: undefined }
        : prev,
    );
    try {
      await bridge.excludeSelectionApp(processName);
      if (selectionSeqRef.current !== targetSeq) {
        return;
      }
      confirmingRef.current = false;
      selectionSeqRef.current = 0;
      activeSeqRef.current = 0;
      setHovered(false);
      setSelection(null);
    } catch (err) {
      if (selectionSeqRef.current !== targetSeq) {
        return;
      }
      confirmingRef.current = false;
      setSelection((prev) =>
        prev && prev.seq === targetSeq
          ? {
              ...prev,
              phase: "error",
              errorText: describeError(
                err,
                translate("overlay.error.operationFailed"),
              ),
            }
          : prev,
      );
    }
  }, [bridge, selection]);

  useEffect(() => {
    if (!toast && !selection) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        if (selection?.phase === "menu") {
          setSelection((prev) => (prev ? { ...prev, phase: "idle" } : prev));
          return;
        }
        handleDismiss();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [toast, selection, handleDismiss]);

  useEffect(() => {
    if (selection?.phase !== "confirmed" || hovered) {
      return;
    }
    const timer = window.setTimeout(() => {
      handleDismiss();
    }, 1500);
    return () => {
      window.clearTimeout(timer);
    };
  }, [selection?.phase, selection?.seq, hovered, handleDismiss]);

  const handleMouseEnter = useCallback(() => {
    setHovered(true);
    const seq = activeSeqRef.current > 0 ? activeSeqRef.current : undefined;
    void bridge.setCaptureOverlayHover(true, seq).catch(() => {});
  }, [bridge]);

  const handleMouseLeave = useCallback(() => {
    setHovered(false);
    const seq = activeSeqRef.current > 0 ? activeSeqRef.current : undefined;
    void bridge.setCaptureOverlayHover(false, seq).catch(() => {});
  }, [bridge]);

  const preventMouseDownFocus = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      event.preventDefault();
    },
    [],
  );

  const isSelection = selection !== null;

  return (
    <main
      className={`capture-overlay-stage${isSelection ? " is-selection" : ""}`}
      onClick={(event) => {
        if (isSelection && event.target === event.currentTarget) {
          handleDismiss();
        }
      }}
    >
      {selection ? (
        <div
          key={`selection-${selection.seq}`}
          className="capture-overlay-slot is-selection"
          data-testid="capture-overlay-slot"
          onMouseEnter={handleMouseEnter}
          onMouseLeave={handleMouseLeave}
          onMouseDown={preventMouseDownFocus}
        >
          <div
            className="selection-pill"
            data-testid="selection-pill"
            role="toolbar"
            aria-label={t("overlay.toolbarLabel")}
          >
            {selection.phase === "idle" ? (
              <>
                <button
                  type="button"
                  className="selection-pill-btn is-primary"
                  data-testid="selection-confirm"
                  title={selection.previewText || undefined}
                  onMouseDown={preventMouseDownFocus}
                  onClick={() => void handleConfirm()}
                >
                  {selection.detectedKind === "webpage"
                    ? t("overlay.action.savePage")
                    : t("overlay.action.save")}
                </button>
                <span className="selection-pill-divider" aria-hidden="true" />
                <button
                  type="button"
                  className="selection-pill-btn is-icon"
                  data-testid="selection-more"
                  aria-label={t("overlay.action.more")}
                  aria-expanded={false}
                  onMouseDown={preventMouseDownFocus}
                  onClick={() =>
                    setSelection((prev) =>
                      prev ? { ...prev, phase: "menu" } : prev,
                    )
                  }
                >
                  ···
                </button>
              </>
            ) : selection.phase === "menu" ? (
              <>
                <button
                  type="button"
                  className="selection-pill-btn is-compact"
                  data-testid="selection-confirm-local"
                  onMouseDown={preventMouseDownFocus}
                  onClick={() => void handleConfirm("local_only")}
                >
                  {t("overlay.action.localOnly")}
                </button>
                {selection.sourceProcess ? (
                  <>
                    <span className="selection-pill-divider" aria-hidden="true" />
                    <button
                      type="button"
                      className="selection-pill-btn is-compact"
                      data-testid="selection-exclude-app"
                      title={selection.sourceAppName || selection.sourceProcess}
                      onMouseDown={preventMouseDownFocus}
                      onClick={() => void handleExcludeApp()}
                    >
                      {t("overlay.action.disableHere")}
                    </button>
                  </>
                ) : null}
                <span className="selection-pill-divider" aria-hidden="true" />
                <button
                  type="button"
                  className="selection-pill-btn is-icon"
                  data-testid="selection-menu-back"
                  aria-label={t("overlay.action.back")}
                  onMouseDown={preventMouseDownFocus}
                  onClick={() =>
                    setSelection((prev) =>
                      prev ? { ...prev, phase: "idle" } : prev,
                    )
                  }
                >
                  ×
                </button>
              </>
            ) : selection.phase === "submitting" ? (
              <span className="selection-pill-status" role="status">
                {t("overlay.status.saving")}
              </span>
            ) : selection.phase === "confirmed" ? (
              <>
                <span className="selection-pill-status" role="status">
                  <span
                    className="selection-pill-dot is-success"
                    aria-hidden="true"
                  />
                  {t("overlay.status.saved")}
                </span>
                <span className="selection-pill-divider" aria-hidden="true" />
                <button
                  type="button"
                  className="selection-pill-btn is-compact"
                  data-testid="selection-view-item"
                  onMouseDown={preventMouseDownFocus}
                  onClick={() => handleOpenItem(selection.savedItemId ?? "")}
                >
                  {t("shell.view")}
                </button>
              </>
            ) : (
              <>
                <span className="selection-pill-status is-error" role="alert">
                  <span
                    className="selection-pill-dot is-error"
                    aria-hidden="true"
                  />
                  <span className="selection-pill-error-text">
                    {selection.errorText || t("capture.notice.failTitle")}
                  </span>
                </span>
                <span className="selection-pill-divider" aria-hidden="true" />
                <button
                  type="button"
                  className="selection-pill-btn is-icon"
                  aria-label={t("overlay.action.close")}
                  onMouseDown={preventMouseDownFocus}
                  onClick={handleDismiss}
                >
                  ×
                </button>
              </>
            )}
          </div>
        </div>
      ) : toast ? (
        <div
          key={`toast-${toast.id}`}
          className="capture-overlay-slot"
          data-testid="capture-overlay-slot"
          onMouseEnter={handleMouseEnter}
          onMouseLeave={handleMouseLeave}
          onMouseDown={preventMouseDownFocus}
        >
          <CaptureToast
            toast={toast}
            variant="inline"
            onDismiss={handleDismiss}
            onOpenItem={handleOpenItem}
          />
        </div>
      ) : null}
    </main>
  );
}
