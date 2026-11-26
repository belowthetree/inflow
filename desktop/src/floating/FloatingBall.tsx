import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import type { FormEvent, PointerEvent as ReactPointerEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { captureDroppedPaths } from "../lib/fileDrop";
import {
  resizeFloatingWindow,
  startFloatingWindowDrag,
} from "../platform/tauriWindow";

export interface FloatingBallProps {
  bridge: DesktopBridge;
}

type Mode = "ball" | "capture";
type SaveStatus = "idle" | "saving" | "saved" | "error";

/**
 * 悬浮球基础交互：
 * - 点击球体唤起主窗口；
 * - 拖动球体调用原生窗口拖动（浏览器预览中无操作）；
 * - “+”展开快速文本收入面板，保存后收起为球。
 *
 * 窗口展开尺寸由 Tauri 原生 setSize 调整，权限见 capabilities/floating.json。
 */
export function FloatingBall({ bridge }: FloatingBallProps) {
  const [mode, setMode] = useState<Mode>("ball");
  const [draft, setDraft] = useState("");
  const [saveStatus, setSaveStatus] = useState<SaveStatus>("idle");
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [dropActive, setDropActive] = useState(false);
  const [dropNotice, setDropNotice] = useState<string | null>(null);
  const [dropError, setDropError] = useState<string | null>(null);

  const suppressClickRef = useRef(false);
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const isMock = bridge.info.runtime === "mock";

  // 悬浮球也接受文件投放：拖到球体上松手即可收入，不打开主窗口。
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
          setDropNotice("正在收入…");
          setDropError(null);
          void captureDroppedPaths(bridge, payload.paths)
            .then((summary) => {
              if (disposed) {
                return;
              }
              if (summary.captured > 0) {
                showNotice(`已收入 ${summary.captured} 个文件`);
              } else {
                setDropNotice(null);
              }
              if (summary.failed > 0) {
                setDropError(
                  summary.firstError ??
                    `${summary.failed} 个文件收入失败。`,
                );
              }
            })
            .catch((dropFailure: unknown) => {
              if (!disposed) {
                setDropNotice(null);
                setDropError(
                  describeError(dropFailure, "文件收入失败，请稍后重试。"),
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
          setDropError(describeError(listenerError, "悬浮球拖放暂不可用。"));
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
      setActionError(describeError(openError, "无法打开主窗口。"));
      setMode("capture");
      await resizeFloatingWindow(true).catch(() => undefined);
    }
  };

  const setExpanded = async (expanded: boolean) => {
    setMode(expanded ? "capture" : "ball");
    if (!expanded) {
      setSaveStatus("idle");
      setError(null);
      setActionError(null);
    }
    try {
      await resizeFloatingWindow(expanded);
    } catch (resizeError) {
      setError(describeError(resizeError, "无法调整悬浮窗大小。"));
      setMode("capture");
    }
  };

  const handlePointerDown = (event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) {
      return;
    }
    dragStartRef.current = { x: event.clientX, y: event.clientY };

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
      suppressClickRef.current = true;
      window.setTimeout(() => {
        suppressClickRef.current = false;
      }, 400);
      window.removeEventListener("pointermove", handlePointerMove);
      void startFloatingWindowDrag().catch((dragError) => {
        setActionError(describeError(dragError, "无法移动悬浮球。"));
      });
    };

    const handlePointerUp = () => {
      dragStartRef.current = null;
      window.removeEventListener("pointermove", handlePointerMove);
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp, { once: true });
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (saveStatus === "saving") {
      return;
    }

    const text = draft.trim();
    if (!text) {
      setSaveStatus("error");
      setError("请输入要保存的内容。");
      return;
    }

    setSaveStatus("saving");
    setError(null);
    try {
      await bridge.captureText({ text });
      setDraft("");
      setSaveStatus("saved");
    } catch (captureError) {
      setSaveStatus("error");
      setError(describeError(captureError, "收入失败，请稍后重试。"));
    }
  };

  const dropFeedback = (
    <>
      {dropNotice ? (
        <p className="floating-drop-status" role="status" aria-live="polite">
          {dropNotice}
        </p>
      ) : null}
      {dropError ? (
        <p
          className="floating-drop-error"
          role="alert"
          title={dropError}
        >
          {dropError}
        </p>
      ) : null}
    </>
  );

  if (mode === "ball") {
    return (
      <div className="floating-root">
        <div className="floating-ball-wrap">
          <button
            type="button"
            className={`floating-ball${dropActive ? " is-drop-target" : ""}`}
            aria-label="打开 InfoWorld 主窗口"
            title={
              isMock
                ? "开发模式：打开主窗口（仅内存数据）"
                : "打开 InfoWorld 主窗口，按住拖动；也可把文件拖到这里收入"
            }
            onClick={() => void openMainWindow()}
            onPointerDown={handlePointerDown}
          >
            <span className="floating-ball-mark" aria-hidden="true">
              IW
            </span>
            <span className="floating-ball-label" aria-hidden="true">
              信息库
            </span>
          </button>
          <button
            type="button"
            className="floating-quick-button"
            aria-label="快速收入文本"
            title="快速收入文本"
            onClick={() => void setExpanded(true)}
          >
            +
          </button>
          {dropActive ? (
            <span className="floating-drop-overlay" aria-hidden="true">
              松开收入
            </span>
          ) : null}
        </div>
        {dropFeedback}
        {actionError ? (
          <p className="floating-inline-error" role="alert" title={actionError}>
            {actionError}
          </p>
        ) : null}
      </div>
    );
  }

  const savedMessage = isMock
    ? "已保存（仅当前窗口内存）"
    : "已收入信息库";
  const corePending = !isMock && !bridge.info.persistence;
  const memoryNotice = isMock
    ? "数据仅保存在当前窗口内存中，不会与主窗口同步，也不会写入磁盘。"
    : "本地核心服务尚未连接，当前无法保存数据；请完成核心接入后重试。";

  return (
    <div className="floating-root">
      <form
        className="quick-capture"
        onSubmit={handleSubmit}
        aria-label="快速收入"
      >
        <div className="quick-header">
          <span className="quick-title">快速收入</span>
          <span
            className={`mode-pill${
              !bridge.info.persistence ? " mode-pill-dev" : ""
            }`}
          >
            {isMock ? "开发模式" : corePending ? "核心未连接" : "本地核心"}
          </span>
          <button
            type="button"
            className="quick-close"
            aria-label="收起快速收入"
            title="收起"
            onClick={() => void setExpanded(false)}
          >
            ×
          </button>
        </div>

        {!bridge.info.persistence ? (
          <p className="quick-note">{memoryNotice}</p>
        ) : null}

        <label className="sr-only" htmlFor="quick-capture-text">
          快速收入内容
        </label>
        <textarea
          id="quick-capture-text"
          className="quick-textarea"
          rows={5}
          placeholder="输入或粘贴要保存的文本…"
          value={draft}
          autoFocus
          onChange={(event) => {
            setDraft(event.target.value);
            if (saveStatus === "saved" || saveStatus === "error") {
              setSaveStatus("idle");
              setError(null);
            }
          }}
        />

        <div className="quick-actions">
          <span className="quick-status" role="status" aria-live="polite">
            {saveStatus === "saving" ? "保存中…" : null}
            {saveStatus === "saved" ? savedMessage : null}
          </span>
          <div className="quick-buttons">
            <button
              type="button"
              className="text-button"
              onClick={() => void openMainWindow()}
            >
              主窗口
            </button>
            <button
              type="submit"
              className="primary-button primary-button-small"
              disabled={saveStatus === "saving"}
            >
              保存
            </button>
          </div>
        </div>

        {error ? (
          <p className="field-error" role="alert">
            {error}
          </p>
        ) : null}
        {dropFeedback}
        {actionError ? (
          <p className="field-error" role="alert">
            {actionError}
          </p>
        ) : null}
      </form>
    </div>
  );
}
