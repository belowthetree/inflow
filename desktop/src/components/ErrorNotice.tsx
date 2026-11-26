interface ErrorNoticeProps {
  message: string;
  onRetry?: () => void;
  retryLabel?: string;
  compact?: boolean;
}

export function ErrorNotice({
  message,
  onRetry,
  retryLabel = "重试",
  compact = false,
}: ErrorNoticeProps) {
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
          {retryLabel}
        </button>
      ) : null}
    </div>
  );
}
