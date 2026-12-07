import { useState } from "react";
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
    setStatusMessage("已恢复默认背景色。");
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
          <h3>图标与浮窗</h3>
          <p>
            分别设置应用内图标与桌面浮窗的背景色。两处互不影响，改完立即生效。
          </p>
        </div>
        <span
          className={`availability-badge${isDefault ? "" : " is-available"}`}
          data-testid="icon-settings-badge"
        >
          {isDefault ? "默认设置" : "已自定义"}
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
                aria-label={`${surface.label}背景色`}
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
                      className="icon-swatch-chip"
                      style={{ background: option.tile }}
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

      <p className="settings-hint">
        背景色是本机界面偏好，只保存在这台电脑上，不会随信息库同步。桌面浮窗读不到壁纸颜色，请选一个在常见壁纸上都看得清的背景色。
      </p>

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
          恢复默认
        </button>
        <div className="settings-actions-right">
          <button type="button" className="primary-button" onClick={onClose}>
            完成
          </button>
        </div>
      </div>
    </div>
  );
}
