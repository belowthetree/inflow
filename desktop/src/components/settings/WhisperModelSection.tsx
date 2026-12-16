import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { displayWhisperProfileLabel, useI18n } from "../../i18n";
import { ErrorNotice } from "../ErrorNotice";
import type { WhisperModelForm } from "./useWhisperModelForm";

function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) {
    return `${(bytes / 1024 ** 3).toFixed(1)} GiB`;
  }
  if (bytes >= 1024 ** 2) {
    return `${Math.round(bytes / 1024 ** 2)} MiB`;
  }
  if (bytes >= 1024) {
    return `${Math.round(bytes / 1024)} KiB`;
  }
  return `${bytes} B`;
}

interface WhisperModelSectionProps {
  whisper: WhisperModelController;
  /** 草稿与选择状态由设置对话框持有，关闭再打开时保持原值。 */
  form: WhisperModelForm;
}

export function WhisperModelSection({
  whisper,
  form,
}: WhisperModelSectionProps) {
  const { t, locale } = useI18n();
  const {
    activeProfileId,
    onSelectProfile,
    modelPathDraft,
    onModelPathChange,
    modelPickerError,
    onPickModel,
  } = form;
  return (
    <section
      className="settings-section"
      aria-labelledby="whisper-model-title"
    >
      <div className="settings-section-title">
        <h4 id="whisper-model-title">{t("settings.whisper.title")}</h4>
        <span className="settings-badge settings-badge-muted">
          {t("settings.whisper.badge")}
        </span>
      </div>
      <p className="settings-hint">{t("settings.whisper.hint")}</p>

      {whisper.state === "loading" ? (
        <p className="settings-loading" role="status">
          {t("settings.whisper.loading")}
        </p>
      ) : null}
      {whisper.error ? (
        <ErrorNotice
          compact
          message={whisper.error}
          onRetry={whisper.refresh}
        />
      ) : null}

      {whisper.status ? (
        <>
          <dl
            className="storage-summary"
            aria-label={t("settings.whisper.statusAria")}
          >
            <div>
              <dt>{t("settings.whisper.asrStatusLabel")}</dt>
              <dd>
                {whisper.status.available
                  ? t("settings.whisper.available")
                  : t("settings.whisper.unavailable")}{" "}
                · {whisper.status.engine} · {whisper.status.mode}
              </dd>
            </div>
            <div>
              <dt>{t("settings.whisper.configuredModelLabel")}</dt>
              <dd>
                {whisper.status.model
                  ? t("settings.whisper.configuredModelValue", {
                      name: whisper.status.model.name,
                      size: formatBytes(whisper.status.model.sizeBytes),
                      origin:
                        whisper.status.model.origin === "managed"
                          ? t("settings.whisper.origin.managed")
                          : t("settings.whisper.origin.custom"),
                    })
                  : t("settings.whisper.unconfigured")}
              </dd>
            </div>
            <div>
              <dt>{t("settings.whisper.detailLabel")}</dt>
              <dd>{whisper.status.detail}</dd>
            </div>
          </dl>

          <div className="settings-grid">
            <label className="settings-field">
              <span>{t("settings.whisper.catalogLabel")}</span>
              <select
                aria-label={t("settings.whisper.catalogAria")}
                value={activeProfileId}
                disabled={whisper.busy}
                onChange={(event) => onSelectProfile(event.target.value)}
              >
                {whisper.status.profiles.map((profile) => (
                  <option key={profile.id} value={profile.id}>
                    {displayWhisperProfileLabel(profile, locale)}
                  </option>
                ))}
              </select>
            </label>
            <div className="settings-field">
              <span>{t("settings.whisper.downloadSectionLabel")}</span>
              <div className="quick-buttons">
                <button
                  type="button"
                  className="primary-button primary-button-small"
                  aria-label={t("settings.whisper.downloadAria")}
                  disabled={whisper.busy || !activeProfileId}
                  onClick={() => void whisper.download(activeProfileId)}
                >
                  {whisper.busy
                    ? t("settings.whisper.downloading")
                    : t("settings.whisper.download")}
                </button>
                <button
                  type="button"
                  className="text-button"
                  aria-label={t("settings.whisper.cancelAria")}
                  disabled={!whisper.busy}
                  onClick={() => void whisper.cancelDownload()}
                >
                  {t("settings.whisper.cancel")}
                </button>
              </div>
            </div>
          </div>

          {whisper.progress?.active ? (
            <p className="settings-hint" role="status">
              {t("settings.whisper.downloaded", {
                downloaded: formatBytes(whisper.progress.downloadedBytes),
                total: formatBytes(whisper.progress.totalBytes),
              })}
            </p>
          ) : null}

          <label className="settings-field settings-field-wide">
            <span>{t("settings.whisper.localPathLabel")}</span>
            <input
              aria-label={t("settings.whisper.localPathLabel")}
              placeholder={t("settings.whisper.localPathPlaceholder")}
              value={modelPathDraft}
              disabled={whisper.busy}
              onChange={(event) => onModelPathChange(event.target.value)}
            />
          </label>
          <div className="quick-buttons">
            <button
              type="button"
              className="text-button"
              aria-label={t("settings.whisper.usePathAria")}
              disabled={whisper.busy || !modelPathDraft.trim()}
              onClick={() => void whisper.usePath(modelPathDraft)}
            >
              {t("settings.whisper.usePath")}
            </button>
            <button
              type="button"
              className="text-button"
              aria-label={t("settings.whisper.importAria")}
              disabled={whisper.busy}
              onClick={onPickModel}
            >
              {t("settings.whisper.import")}
            </button>
          </div>
          {modelPickerError ? (
            <p className="field-error" role="alert">
              {modelPickerError}
            </p>
          ) : null}
          {whisper.notice ? (
            <p className="settings-saved" role="status">
              {whisper.notice}
            </p>
          ) : null}
        </>
      ) : null}
    </section>
  );
}
