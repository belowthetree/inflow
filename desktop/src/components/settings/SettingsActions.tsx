import { useI18n } from "../../i18n";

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
  submitLabel,
  showCancel = true,
  disabled = false,
  onRefresh,
  onClose,
}: SettingsActionsProps) {
  const { t } = useI18n();
  const resolvedSubmitLabel = submitLabel ?? t("settings.actions.save");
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
            {t("settings.actions.cancel")}
          </button>
        ) : null}
        <button
          type="submit"
          className="primary-button primary-button-small"
          disabled={saving || disabled}
        >
          {saving ? t("settings.actions.saving") : resolvedSubmitLabel}
        </button>
      </div>
    </footer>
  );
}
