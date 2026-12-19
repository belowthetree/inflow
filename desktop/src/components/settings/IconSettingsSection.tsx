import { useState } from "react";
import { useI18n } from "../../i18n";
import {
  ICON_BACKGROUNDS,
  ICON_SURFACES,
  isDefaultIconSettings,
  resetIconSettings,
  updateIconSettings,
  useIconSettings,
} from "../../lib/iconSettings";
import type { IconBackground, IconSurface } from "../../lib/iconSettings";
import { BrandMark } from "../BrandMark";

interface IconSettingsSectionProps {
  active: boolean;
  onClose: () => void;
}

/**
 * 「图标与浮窗」分区：应用内图标与桌面浮窗各自的背景色。
 *
 * 两份设置互相独立，只写本机 localStorage（纯界面偏好，不经过核心），
 * 改完立即同步到主窗口与桌面浮窗。
 */
export function IconSettingsSection({
  active,
  onClose,
}: IconSettingsSectionProps) {
  const { t } = useI18n();
  const settings = useIconSettings();
  const [statusMessage, setStatusMessage] = useState<string | null>(null);

  if (!active) {
    return null;
  }

  const isDefault = isDefaultIconSettings(settings);

  const handlePick = (surface: IconSurface, background: IconBackground) => {
    setStatusMessage(null);
    updateIconSettings({ [surface]: background });
  };

  const handleReset = () => {
    resetIconSettings();
    setStatusMessage(t("settings.icon.resetNotice"));
  };

  return (
    <div
      id="settings-panel-icon"
      role="tabpanel"
      aria-labelledby="settings-tab-icon"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>{t("settings.icon.title")}</h3>
          <p>{t("settings.icon.subtitle")}</p>
        </div>
        <span
          className={`availability-badge${isDefault ? "" : " is-available"}`}
          data-testid="icon-settings-badge"
        >
          {isDefault
            ? t("settings.icon.badge.default")
            : t("settings.icon.badge.customized")}
        </span>
      </div>

      <div className="icon-surface-list">
        {ICON_SURFACES.map((surface) => (
          <section
            key={surface.value}
            className="icon-surface-card"
            aria-labelledby={`icon-surface-${surface.value}`}
          >
            <div className="icon-surface-preview" aria-hidden="true">
              <BrandMark size={72} surface={surface.value} />
            </div>
            <div className="icon-surface-body">
              <h4 id={`icon-surface-${surface.value}`}>{surface.label}</h4>
              <p>{surface.hint}</p>
              <div
                className="icon-swatch-group"
                role="radiogroup"
                aria-label={t("settings.icon.swatchGroupAria", {
                  surface: surface.label,
                })}
              >
                {ICON_BACKGROUNDS.map((option) => (
                  <label
                    key={option.value}
                    className={`icon-swatch${
                      settings[surface.value] === option.value ? " is-selected" : ""
                    }`}
                  >
                    <input
                      type="radio"
                      name={`icon-background-${surface.value}`}
                      value={option.value}
                      checked={settings[surface.value] === option.value}
                      data-testid={`icon-background-${surface.value}-${option.value}`}
                      onChange={() => handlePick(surface.value, option.value)}
                    />
                    <span
                      className={`icon-swatch-chip${
                        option.value === "transparent" ? " is-transparent" : ""
                      }`}
                      style={{ backgroundColor: option.tile }}
                      aria-hidden="true"
                    />
                    <span className="icon-swatch-label">{option.label}</span>
                  </label>
                ))}
              </div>
            </div>
          </section>
        ))}
      </div>

      <p className="settings-hint">{t("settings.icon.hint")}</p>

      {statusMessage ? (
        <p className="settings-saved" role="status">
          {statusMessage}
        </p>
      ) : null}

      <div className="settings-actions">
        <button
          type="button"
          className="ghost-button"
          disabled={isDefault}
          onClick={handleReset}
        >
          {t("common.resetDefaults")}
        </button>
        <div className="settings-actions-right">
          <button type="button" className="primary-button" onClick={onClose}>
            {t("common.done")}
          </button>
        </div>
      </div>
    </div>
  );
}
