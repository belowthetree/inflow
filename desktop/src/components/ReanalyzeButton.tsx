import type { MouseEvent } from "react";
import type { ItemReanalyzeEntry } from "../hooks/useItemReanalyze";

export function ReanalyzeIcon({
  spinning = false,
  size = 13,
}: {
  spinning?: boolean;
  size?: number;
}) {
  return (
    <svg
      className={spinning ? "reanalyze-icon is-spinning" : "reanalyze-icon"}
      viewBox="0 0 16 16"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M13.2 8a5.2 5.2 0 1 1-1.45-3.6L13.5 6" />
      <path d="M13.5 2.8V6h-3.2" />
    </svg>
  );
}

export interface ReanalyzeButtonProps {
  itemTitle: string;
  entry?: ItemReanalyzeEntry;
  /** `icon` 用于紧凑卡片右上角图标按钮；`pill` 用于带文字胶囊按钮。 */
  variant?: "icon" | "pill";
  className?: string;
  disabled?: boolean;
  onClick: () => void;
}

/**
 * 统一的「重新分析」触发按钮（始终渲染为单个 `<button>`，便于作为卡片主按钮的直接兄弟节点）。
 */
export function ReanalyzeButton({
  itemTitle,
  entry,
  variant = "icon",
  className = "",
  disabled = false,
  onClick,
}: ReanalyzeButtonProps) {
  const status = entry?.status;
  const pending = status === "pending";
  const done = status === "queued" || status === "active";
  const labelText = pending
    ? "提交中…"
    : done
      ? (entry?.message ?? "已加入分析")
      : "重新分析";
  const titleAttr =
    status === "error"
      ? `重新分析失败（${itemTitle}），点击重试：${entry?.message ?? ""}`
      : `${labelText}：${itemTitle}`;

  const handleClick = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    onClick();
  };

  return (
    <button
      type="button"
      className={[
        className,
        pending ? "is-pending" : "",
        done ? "is-queued" : "",
        status === "error" ? "is-error" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      aria-label={variant === "icon" ? `重新分析：${itemTitle}` : undefined}
      aria-busy={pending || undefined}
      title={titleAttr}
      disabled={disabled || pending}
      onClick={handleClick}
    >
      <ReanalyzeIcon spinning={pending} size={variant === "pill" ? 12 : 13} />
      {variant === "pill" ? <span>{labelText}</span> : null}
    </button>
  );
}

/** 卡片内联状态/错误反馈条（仅在失败或紧凑图标按钮触发成功时渲染）。 */
export function ReanalyzeFeedback({
  entry,
  showSuccess = false,
  className = "",
}: {
  entry?: ItemReanalyzeEntry;
  showSuccess?: boolean;
  className?: string;
}) {
  if (!entry) {
    return null;
  }
  if (entry.status === "error" && entry.message) {
    return (
      <p
        className={`card-reanalyze-error${className ? ` ${className}` : ""}`}
        role="alert"
      >
        {entry.message}
      </p>
    );
  }
  if (
    showSuccess &&
    (entry.status === "queued" || entry.status === "active") &&
    entry.message
  ) {
    return (
      <p
        className={`card-reanalyze-status${className ? ` ${className}` : ""}`}
        role="status"
      >
        {entry.message}
      </p>
    );
  }
  return null;
}
