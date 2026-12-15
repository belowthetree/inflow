import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import { isMacOS } from "../lib/platform";
import { secretErrorText } from "../lib/secretErrors";

export interface ItemQuickActionsProps {
  itemId: string;
  /** 条目标题：写进面板的无障碍名称。 */
  title: string;
  /** 密码条目：提供「复制」。 */
  hasSecret: boolean;
  /** 本机文件 / 文件夹条目：提供「打开」「定位」。 */
  isLocalPath: boolean;
  /** 已校验的 HTTP(S) 网页条目链接：提供「打开网页」「复制链接」。 */
  sourceUrl?: string | null;
  bridge: DesktopBridge;
  /** 关闭面板（Esc）；焦点还原由调用方负责。 */
  onClose: () => void;
}

type ActionId = "copy" | "open" | "reveal" | "openUrl" | "copyUrl";

const CLIPBOARD_UNAVAILABLE_TEXT = "无法访问剪贴板，请打开详情后手动复制。";

/** 剪贴板不可用（未授权或 WebView 无剪贴板）：与解密失败区分开，给不同文案。 */
class ClipboardUnavailableError extends Error {}

/**
 * 卡片右键弹出的快捷操作面板：密码 → 复制；本机文件 / 文件夹 → 打开、定位。
 *
 * 面板弹出即把焦点移入第一个按钮；Esc 关闭（不冒泡到窗口级 Esc），
 * ↑/↓ 在按钮间移动。
 *
 * 安全边界（密码）：明文只存在于 `copySecret` 的局部变量里，写进剪贴板后随作用域
 * 丢弃——不渲染、不进组件 state、不写 URL / `localStorage` / 日志 / 错误文案。
 */
export function ItemQuickActions({
  itemId,
  title,
  hasSecret,
  isLocalPath,
  sourceUrl = null,
  bridge,
  onClose,
}: ItemQuickActionsProps) {
  const [pending, setPending] = useState<ActionId | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const requestRef = useRef(0);
  const isMock = bridge.info.runtime === "mock";

  // 面板弹出即把焦点移入第一个按钮；卸载时作废在途请求，迟到结果不再写进已关闭的面板。
  useEffect(() => {
    rootRef.current?.querySelector<HTMLButtonElement>("button")?.focus();
    return () => {
      requestRef.current += 1;
    };
  }, []);

  const run = async (
    action: ActionId,
    task: () => Promise<string>,
    mapError: (failure: unknown) => string,
  ) => {
    if (pending !== null) {
      return;
    }
    const requestId = ++requestRef.current;
    setPending(action);
    setStatus(null);
    setError(null);
    try {
      const message = await task();
      if (requestRef.current !== requestId) {
        return;
      }
      setStatus(message);
    } catch (failure) {
      if (requestRef.current !== requestId) {
        return;
      }
      setError(mapError(failure));
    } finally {
      if (requestRef.current === requestId) {
        setPending(null);
      }
    }
  };

  const copySecret = () => {
    const clipboard = navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setStatus(null);
      setError(CLIPBOARD_UNAVAILABLE_TEXT);
      return;
    }
    void run(
      "copy",
      async () => {
        const revealed = await bridge.revealSecret(itemId);
        try {
          await clipboard.writeText(revealed.secret);
        } catch {
          // 只报「无法复制」，不把明文拼进错误文案。
          throw new ClipboardUnavailableError();
        }
        return "已复制密码到剪贴板";
      },
      (failure) =>
        failure instanceof ClipboardUnavailableError
          ? CLIPBOARD_UNAVAILABLE_TEXT
          : secretErrorText(failure),
    );
  };

  const openItem = () => {
    void run(
      "open",
      async () => {
        await bridge.openItemWithDefaultApp({ itemId });
        return isMock
          ? "开发预览模式：未真正打开本机文件"
          : "已用系统默认程序打开";
      },
      (failure) => describeError(failure, "无法打开该文件。"),
    );
  };

  const revealItem = () => {
    const macos = isMacOS();
    void run(
      "reveal",
      async () => {
        await bridge.revealItemInFileManager({ itemId });
        if (macos) {
          return isMock
            ? "开发预览模式：未真正打开访达"
            : "已在访达中显示";
        }
        return isMock
          ? "开发预览模式：未真正打开资源管理器"
          : "已在资源管理器中定位";
      },
      (failure) =>
        describeError(
          failure,
          macos ? "无法在访达中显示。" : "无法在资源管理器中定位。",
        ),
    );
  };

  const openWebpage = () => {
    void run(
      "openUrl",
      async () => {
        await bridge.openItemUrl({ itemId });
        return isMock
          ? "开发预览模式：未真正打开网页"
          : "已在默认浏览器中打开";
      },
      (failure) => describeError(failure, "无法在默认浏览器中打开该网页。"),
    );
  };

  const copyWebpageUrl = () => {
    if (!sourceUrl) return;
    const clipboard = navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setStatus(null);
      setError("无法访问剪贴板，请打开详情后手动复制。");
      return;
    }
    void run(
      "copyUrl",
      async () => {
        try {
          await clipboard.writeText(sourceUrl);
        } catch {
          throw new ClipboardUnavailableError();
        }
        return "已复制网页链接";
      },
      (failure) =>
        failure instanceof ClipboardUnavailableError
          ? "无法访问剪贴板，请打开详情后手动复制。"
          : describeError(failure, "复制网页链接失败。"),
    );
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      // 面板内的 Esc 只关面板：不冒泡到窗口级 Esc（快速搜索浮窗会直接隐藏）。
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
      return;
    }
    const buttons = Array.from(
      event.currentTarget.querySelectorAll<HTMLButtonElement>("button"),
    );
    if (buttons.length === 0) {
      return;
    }
    // 方向键归面板内部，不移动结果卡游标。
    event.preventDefault();
    event.stopPropagation();
    const index = buttons.indexOf(
      document.activeElement as HTMLButtonElement,
    );
    const delta = event.key === "ArrowDown" ? 1 : -1;
    buttons[(index + delta + buttons.length) % buttons.length]?.focus();
  };

  return (
    <div
      ref={rootRef}
      className="item-quick-actions"
      role="group"
      aria-label={`${title} 的快捷操作`}
      data-hit-quick-actions=""
      onKeyDown={handleKeyDown}
    >
      {hasSecret ? (
        <button
          type="button"
          className="item-quick-action"
          aria-busy={pending === "copy"}
          onClick={copySecret}
        >
          {pending === "copy" ? "复制中…" : "复制"}
        </button>
      ) : null}
      {isLocalPath ? (
        <>
          <button
            type="button"
            className="item-quick-action"
            aria-busy={pending === "open"}
            onClick={openItem}
          >
            {pending === "open" ? "打开中…" : "打开"}
          </button>
          <button
            type="button"
            className="item-quick-action"
            aria-busy={pending === "reveal"}
            onClick={revealItem}
          >
            {pending === "reveal" ? "定位中…" : "定位"}
          </button>
        </>
      ) : null}
      {!hasSecret && sourceUrl ? (
        <>
          <button
            type="button"
            className="item-quick-action"
            aria-busy={pending === "openUrl"}
            onClick={openWebpage}
          >
            {pending === "openUrl" ? "打开中…" : "打开网页"}
          </button>
          <button
            type="button"
            className="item-quick-action"
            aria-busy={pending === "copyUrl"}
            onClick={copyWebpageUrl}
          >
            {pending === "copyUrl" ? "复制中…" : "复制链接"}
          </button>
        </>
      ) : null}
      {status ? (
        <p className="item-quick-action-status" role="status">
          {status}
        </p>
      ) : null}
      {error ? (
        <p className="item-quick-action-error" role="alert">
          {error}
        </p>
      ) : null}
    </div>
  );
}
