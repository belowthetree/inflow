interface SettingsActionsProps {
  saving: boolean;
  refreshLabel: string;
  disabled?: boolean;
  onRefresh: () => void;
  onClose: () => void;
}

export function SettingsActions({
  saving,
  refreshLabel,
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
        <button type="button" className="text-button" onClick={onClose}>
          取消
        </button>
        <button
          type="submit"
          className="primary-button primary-button-small"
          disabled={saving || disabled}
        >
          {saving ? "保存中…" : "保存设置"}
        </button>
      </div>
    </footer>
  );
}
