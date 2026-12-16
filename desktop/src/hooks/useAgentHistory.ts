import { useCallback, useEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { AgentSessionSummary } from "../bridge/types";
import { t } from "../i18n";

export type AgentHistoryState = "idle" | "loading" | "ready" | "error";

export interface AgentHistoryOptions {
  /** 历史按钮与下拉面板所在的容器；用于点击外部与 Esc 关闭。 */
  containerRef?: RefObject<HTMLElement | null>;
}

export interface AgentHistoryController {
  historyOpen: boolean;
  historyState: AgentHistoryState;
  sessions: AgentSessionSummary[];
  historyError: string | null;
  loadedSessionId: string | null;
  /** 供流式完成回调判断是否刷新（读取最新值，不触发重渲染）。 */
  isOpen: () => boolean;
  open: () => void;
  toggle: () => void;
  close: () => void;
  reload: () => Promise<void>;
  markLoaded: (sessionId: string | null) => void;
  /** 打开面板并显示“无法加载历史会话”的具体错误。 */
  reportLoadError: (error: unknown) => void;
}

/**
 * 历史会话的列表、加载状态与当前载入的会话。
 *
 * 只负责会话列表与面板开关；把会话消息写进对话区、切换前停止正在生成的运行
 * 属于面板的组合逻辑，留在 `AgentPanel` 里，避免本 hook 反向依赖流式状态。
 */
export function useAgentHistory(
  bridge: DesktopBridge,
  options: AgentHistoryOptions = {},
): AgentHistoryController {
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyState, setHistoryState] = useState<AgentHistoryState>("idle");
  const [sessions, setSessions] = useState<AgentSessionSummary[]>([]);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [loadedSessionId, setLoadedSessionId] = useState<string | null>(null);
  const historyOpenRef = useRef(false);
  const containerRef = options.containerRef;

  useEffect(() => {
    historyOpenRef.current = historyOpen;
  }, [historyOpen]);

  useEffect(() => {
    if (!historyOpen) {
      return;
    }
    const handlePointerDown = (event: MouseEvent) => {
      if (!containerRef?.current?.contains(event.target as Node)) {
        setHistoryOpen(false);
      }
    };
    const handleKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        setHistoryOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [containerRef, historyOpen]);

  const reload = useCallback(async () => {
    setHistoryState("loading");
    setHistoryError(null);
    try {
      const list = await bridge.listAgentSessions({ limit: 30, offset: 0 });
      setSessions(list.sessions);
      setHistoryState("ready");
    } catch (loadError) {
      setHistoryState("error");
      setHistoryError(describeError(loadError, t("agent.history.readFailed")));
    }
  }, [bridge]);

  const open = useCallback(() => {
    setHistoryOpen(true);
    void reload();
  }, [reload]);

  const close = useCallback(() => {
    setHistoryOpen(false);
  }, []);

  const toggle = useCallback(() => {
    if (historyOpenRef.current) {
      setHistoryOpen(false);
    } else {
      open();
    }
  }, [open]);

  const isOpen = useCallback(() => historyOpenRef.current, []);

  const markLoaded = useCallback((sessionId: string | null) => {
    setLoadedSessionId(sessionId);
  }, []);

  const reportLoadError = useCallback((error: unknown) => {
    setHistoryOpen(true);
    setHistoryState("error");
    setHistoryError(describeError(error, t("agent.history.loadFailed")));
  }, []);

  return {
    historyOpen,
    historyState,
    sessions,
    historyError,
    loadedSessionId,
    isOpen,
    open,
    toggle,
    close,
    reload,
    markLoaded,
    reportLoadError,
  };
}
