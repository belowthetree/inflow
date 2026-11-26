interface EmptyStateProps {
  title: string;
  description: string;
  action?: {
    label: string;
    onClick: () => void;
  };
}

export function EmptyState({ title, description, action }: EmptyStateProps) {
  return (
    <div className="empty-state">
      <div className="empty-state-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="22" height="22" fill="none">
          <path
            d="M5 4.75h9.5L19 9.25v10a.75.75 0 0 1-.75.75H5.75A.75.75 0 0 1 5 19.25V5.5a.75.75 0 0 1 .75-.75Z"
            stroke="currentColor"
            strokeWidth="1.4"
          />
          <path
            d="M14 5v5h5M8.5 13h7M8.5 16h4.5"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinecap="round"
          />
        </svg>
      </div>
      <h3>{title}</h3>
      <p>{description}</p>
      {action ? (
        <button type="button" className="ghost-button" onClick={action.onClick}>
          {action.label}
        </button>
      ) : null}
    </div>
  );
}
