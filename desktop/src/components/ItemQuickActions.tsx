import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import { useI18n } from "../i18n";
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
  const { t } = useI18n();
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
      setError(t("lib.quickActions.clipboardUnavailable"));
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
        return t("lib.quickActions.secretCopied");
      },
      (failure) =>
        failure instanceof ClipboardUnavailableError
          ? t("lib.quickActions.clipboardUnavailable")
          : secretErrorText(failure),
    );
  };

  const openItem = () => {
    void run(
      "open",
      async () => {
        await bridge.openItemWithDefaultApp({ itemId });
        return t(
          isMock ? "lib.quickActions.openMock" : "lib.quickActions.openDone",
        );
      },
      (failure) => describeError(failure, t("lib.quickActions.openError")),
    );
  };

  const revealItem = () => {
    const macos = isMacOS();
    void run(
      "reveal",
      async () => {
        await bridge.revealItemInFileManager({ itemId });
        if (macos) {
          return t(
            isMock
              ? "lib.quickActions.revealMock.macos"
              : "lib.quickActions.revealDone.macos",
          );
        }
        return t(
          isMock
            ? "lib.quickActions.revealMock.windows"
            : "lib.quickActions.revealDone.windows",
        );
      },
      (failure) =>
        describeError(
          failure,
          t(
            macos
              ? "lib.quickActions.revealError.macos"
              : "lib.quickActions.revealError.windows",
          ),
        ),
    );
  };

  const openWebpage = () => {
    void run(
      "openUrl",
      async () => {
        await bridge.openItemUrl({ itemId });
        return t(
          isMock
            ? "lib.quickActions.openUrlMock"
            : "lib.quickActions.openUrlDone",
        );
      },
      (failure) => describeError(failure, t("lib.quickActions.openUrlError")),
    );
  };

  const copyWebpageUrl = () => {
    if (!sourceUrl) return;
    const clipboard = navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setStatus(null);
      setError(t("lib.quickActions.clipboardUnavailable"));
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
        return t("lib.quickActions.urlCopied");
      },
      (failure) =>
        failure instanceof ClipboardUnavailableError
          ? t("lib.quickActions.clipboardUnavailable")
          : describeError(failure, t("lib.quickActions.urlCopyError")),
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
      aria-label={t("lib.quickActions.aria", { title })}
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
          {t(pending === "copy" ? "lib.quickActions.copying" : "lib.copy")}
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
            {t(
              pending === "open"
                ? "lib.quickActions.opening"
                : "lib.quickActions.open",
            )}
          </button>
          <button
            type="button"
            className="item-quick-action"
            aria-busy={pending === "reveal"}
            onClick={revealItem}
          >
            {t(
              pending === "reveal"
                ? "lib.quickActions.revealing"
                : "lib.quickActions.reveal",
            )}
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
            {t(
              pending === "openUrl"
                ? "lib.quickActions.opening"
                : "lib.quickActions.openWebpage",
            )}
          </button>
          <button
            type="button"
            className="item-quick-action"
            aria-busy={pending === "copyUrl"}
            onClick={copyWebpageUrl}
          >
            {t(
              pending === "copyUrl"
                ? "lib.quickActions.copying"
                : "lib.quickActions.copyLink",
            )}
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
