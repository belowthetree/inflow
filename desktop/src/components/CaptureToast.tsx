import type { CaptureToastState } from "../hooks/useCaptureToast";
import { useI18n } from "../i18n";
import type { CaptureNoticeTone } from "../lib/captureFeedback";

export interface CaptureToastProps {
  toast: CaptureToastState | null;
  /** `floating` 用于主窗口顶部悬浮；`inline` 用于全局快捷搜索流内弹出避免透明窗口裁切。 */
  variant: "floating" | "inline";
  onDismiss: () => void;
  onOpenItem?: (itemId: string) => void;
}

function ToneIcon({ tone }: { tone: CaptureNoticeTone }) {
  if (tone === "success") {
    return (
      <svg
        viewBox="0 0 20 20"
        width="14"
        height="14"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.1"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
      >
        <path d="m4.5 10.2 3.6 3.6 7.4-7.6" />
      </svg>
    );
  }
  if (tone === "error") {
    return (
      <svg
        viewBox="0 0 20 20"
        width="14"
        height="14"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.1"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
      >
        <path d="M10 5.5v5.5" />
        <circle cx="10" cy="14.2" r="0.9" fill="currentColor" stroke="none" />
      </svg>
    );
  }
  return <span className="capture-toast-dot" aria-hidden="true" />;
}

/**
 * 信息添加结果提醒 Tips（主窗口顶部悬浮 / 快捷搜索浮窗流内卡片共用）。
 */
export function CaptureToast({
  toast,
  variant,
  onDismiss,
  onOpenItem,
}: CaptureToastProps) {
  const { t } = useI18n();
  if (!toast) {
    return null;
  }

  const isError = toast.tone === "error";
  const canOpen = toast.tone === "success" && Boolean(toast.itemId && onOpenItem);

  return (
    <div className={`capture-toast-host is-${variant}`}>
      <div
        key={toast.id}
        className={`capture-toast is-${toast.tone}`}
        data-testid="capture-toast"
        data-tone={toast.tone}
        role={isError ? "alert" : "status"}
        aria-live={isError ? "assertive" : "polite"}
      >
        <span className="capture-toast-badge" aria-hidden="true">
          <ToneIcon tone={toast.tone} />
        </span>

        <div className="capture-toast-body">
          <strong className="capture-toast-title">{toast.title}</strong>
          <span className="capture-toast-message">{toast.message}</span>
        </div>

        <div className="capture-toast-actions">
          {canOpen ? (
            <button
              type="button"
              className="capture-toast-action"
              onClick={() => {
                onOpenItem?.(toast.itemId!);
                onDismiss();
              }}
            >
              {t("lib.toast.view")}
            </button>
          ) : null}
          <button
            type="button"
            className="capture-toast-close"
            aria-label={t("lib.toast.close")}
            title={t("lib.toast.close")}
            onClick={onDismiss}
          >
            ×
          </button>
        </div>
      </div>
    </div>
  );
}
