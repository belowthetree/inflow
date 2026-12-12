interface SettingsActionsProps {
  saving: boolean;
  refreshLabel: string;
  submitLabel?: string;
  showCancel?: boolean;
  disabled?: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

export function SettingsActions({
  saving,
  refreshLabel,
  submitLabel = "保存设置",
  showCancel = true,
  disabled = false,
  onRefresh,
  onClose,
}: SettingsActionsProps) {
  return (
    <footer className="settings-actions">
      <button
        type="button"
        className="text-button"
        onClick={onRefresh}
        disabled={saving}
      >
        {refreshLabel}
      </button>
      <div className="quick-buttons">
        {showCancel ? (
          <button type="button" className="text-button" onClick={onClose}>
            取消
          </button>
        ) : null}
        <button
          type="submit"
          className="primary-button primary-button-small"
          disabled={saving || disabled}
        >
          {saving ? "保存中…" : submitLabel}
        </button>
      </div>
    </footer>
  );
}
