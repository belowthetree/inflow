import { useI18n } from "../i18n";

interface ErrorNoticeProps {
  message: string;
  onRetry?: () => void;
  retryLabel?: string;
  compact?: boolean;
}

export function ErrorNotice({
  message,
  onRetry,
  retryLabel,
  compact = false,
}: ErrorNoticeProps) {
  const { t } = useI18n();
  return (
    <div
      className={`error-notice${compact ? " error-notice-compact" : ""}`}
      role="alert"
    >
      <span className="error-notice-mark" aria-hidden="true">
        !
      </span>
      <span className="error-notice-message">{message}</span>
      {onRetry ? (
        <button type="button" className="text-button" onClick={onRetry}>
          {retryLabel ?? t("shell.retry")}
        </button>
      ) : null}
    </div>
  );
}
