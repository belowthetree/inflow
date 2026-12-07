import { useState } from "react";
import {
  VORTEX_BASE_STYLES,
  VORTEX_SETTINGS_LIMITS,
  VORTEX_TRANSITIONS,
  isDefaultVortexSettings,
  resetVortexSettings,
  updateVortexSettings,
  useVortexSettings,
} from "../../lib/vortexSettings";
import { VortexIcon } from "../VortexIcon";

interface AppearanceSettingsSectionProps {
  active: boolean;
  onClose: () => void;
}

function formatMultiplier(value: number): string {
  return `${value.toFixed(2)}×`;
}

function formatSpeed(value: number): string {
  return value === 0 ? "静止 (0.00×)" : `${value.toFixed(2)}×`;
}

function formatPercent(ratio: number): string {
  return `${Math.round(ratio * 100)}%`;
}

export function AppearanceSettingsSection({
  active,
  onClose,
}: AppearanceSettingsSectionProps) {
  const settings = useVortexSettings();
  const [previewHover, setPreviewHover] = useState(false);
  const [previewPress, setPreviewPress] = useState(false);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);

  if (!active) {
    return null;
  }

  const isDefault = isDefaultVortexSettings(settings);
  const fadeActive = settings.base === "edge" || settings.base === "full";

  const handleReset = () => {
    resetVortexSettings();
    setStatusMessage("已恢复默认图标与悬浮球参数。");
  };

  return (
    <div
      id="settings-panel-appearance"
      role="tabpanel"
      aria-labelledby="settings-tab-appearance"
      className="settings-panel"
    >
      <div className="settings-section-heading">
        <div>
          <h3>外观与悬浮球</h3>
          <p>
            实时调整漩涡图标的光点大小、颗粒密度与桌面悬浮球转动速度，主窗口与悬浮球会立即同步生效。
          </p>
        </div>
        <span
          className={`availability-badge${isDefault ? "" : " is-available"}`}
          data-testid="appearance-settings-badge"
        >
          {isDefault ? "默认参数" : "已自定义"}
        </span>
      </div>

      <div className="appearance-preview-grid" aria-label="图标实时预览">
        <div
          className="appearance-preview-card"
          onPointerEnter={() => setPreviewHover(true)}
          onPointerLeave={() => {
            setPreviewHover(false);
            setPreviewPress(false);
          }}
          onPointerDown={() => setPreviewPress(true)}
          onPointerUp={() => setPreviewPress(false)}
          onPointerCancel={() => setPreviewPress(false)}
        >
          <div className="appearance-preview-stage">
            <VortexIcon
              size={84}
              animated
              hover={previewHover}
              press={previewPress}
              className="appearance-preview-canvas"
            />
          </div>
          <div className="appearance-preview-meta">
            <strong>桌面悬浮球</strong>
            <span>悬停或按住可预览加速效果</span>
          </div>
        </div>

        <div className="appearance-preview-card">
          <div className="appearance-preview-stage">
            <VortexIcon
              size={58}
              animated={false}
              className="appearance-preview-canvas"
            />
          </div>
          <div className="appearance-preview-meta">
            <strong>应用内品牌标</strong>
            <span>同步光点大小与密度，保持静止构图</span>
          </div>
        </div>
      </div>

      <div className="appearance-option-grid">
        <div className="appearance-option-row">
          <label htmlFor="vortex-base">图标底色</label>
          <select
            id="vortex-base"
            value={settings.base}
            onChange={(event) => {
              const next = VORTEX_BASE_STYLES.find(
                (style) => style.value === event.target.value,
              );
              if (next) {
                setStatusMessage(null);
                updateVortexSettings({ base: next.value });
              }
            }}
          >
            {VORTEX_BASE_STYLES.map((style) => (
              <option key={style.value} value={style.value}>
                {style.label}
              </option>
            ))}
          </select>
        </div>

        <div className="appearance-option-row">
          <label htmlFor="vortex-transition">底色过渡</label>
          <select
            id="vortex-transition"
            value={settings.transition}
            onChange={(event) => {
              const next = VORTEX_TRANSITIONS.find(
                (mode) => mode.value === event.target.value,
              );
              if (next) {
                setStatusMessage(null);
                updateVortexSettings({ transition: next.value });
              }
            }}
          >
            {VORTEX_TRANSITIONS.map((mode) => (
              <option key={mode.value} value={mode.value}>
                {mode.label}
              </option>
            ))}
          </select>
        </div>
      </div>

      <p className="settings-hint">
        底色与过渡作用于桌面悬浮球和应用内全部品牌标。「磨砂」在悬浮球里没有可模糊的桌面背景，只显示为半透明圆片；「自适应」按应用主题取反色（浅色主题墨底、深色主题白底），悬浮球读不到壁纸亮度。
      </p>

      <div className="appearance-slider-list">
        <div className="appearance-slider-row">
          <div className="appearance-slider-head">
            <label htmlFor="vortex-dot-size">图标光点大小</label>
            <output
              htmlFor="vortex-dot-size"
              className="appearance-slider-value"
              data-testid="vortex-dot-size-value"
            >
              {formatMultiplier(settings.dotSize)}
            </output>
          </div>
          <input
            id="vortex-dot-size"
            type="range"
            min={VORTEX_SETTINGS_LIMITS.dotSize.min}
            max={VORTEX_SETTINGS_LIMITS.dotSize.max}
            step={VORTEX_SETTINGS_LIMITS.dotSize.step}
            value={settings.dotSize}
            aria-label="图标光点大小"
            onChange={(event) => {
              setStatusMessage(null);
              updateVortexSettings({ dotSize: Number(event.target.value) });
            }}
          />
          <div className="appearance-slider-scale" aria-hidden="true">
            <span>纤细 {formatMultiplier(VORTEX_SETTINGS_LIMITS.dotSize.min)}</span>
            <span>默认 1.00×</span>
            <span>饱满 {formatMultiplier(VORTEX_SETTINGS_LIMITS.dotSize.max)}</span>
          </div>
        </div>

        <div className="appearance-slider-row">
          <div className="appearance-slider-head">
            <label htmlFor="vortex-density">图标光点密度</label>
            <output
              htmlFor="vortex-density"
              className="appearance-slider-value"
              data-testid="vortex-density-value"
            >
              {settings.density} 颗
            </output>
          </div>
          <input
            id="vortex-density"
            type="range"
            min={VORTEX_SETTINGS_LIMITS.density.min}
            max={VORTEX_SETTINGS_LIMITS.density.max}
            step={VORTEX_SETTINGS_LIMITS.density.step}
            value={settings.density}
            aria-label="图标光点密度"
            onChange={(event) => {
              setStatusMessage(null);
              updateVortexSettings({ density: Number(event.target.value) });
            }}
          />
          <div className="appearance-slider-scale" aria-hidden="true">
            <span>稀疏 {VORTEX_SETTINGS_LIMITS.density.min} 颗</span>
            <span>默认 200 颗</span>
            <span>绵密 {VORTEX_SETTINGS_LIMITS.density.max} 颗</span>
          </div>
        </div>

        <div className="appearance-slider-row">
          <div className="appearance-slider-head">
            <label htmlFor="vortex-float-speed">浮窗转动速度</label>
            <output
              htmlFor="vortex-float-speed"
              className="appearance-slider-value"
              data-testid="vortex-float-speed-value"
            >
              {formatSpeed(settings.floatSpeed)}
            </output>
          </div>
          <input
            id="vortex-float-speed"
            type="range"
            min={VORTEX_SETTINGS_LIMITS.floatSpeed.min}
            max={VORTEX_SETTINGS_LIMITS.floatSpeed.max}
            step={VORTEX_SETTINGS_LIMITS.floatSpeed.step}
            value={settings.floatSpeed}
            aria-label="浮窗转动速度"
            onChange={(event) => {
              setStatusMessage(null);
              updateVortexSettings({ floatSpeed: Number(event.target.value) });
            }}
          />
          <div className="appearance-slider-scale" aria-hidden="true">
            <span>静止 0.00×</span>
            <span>默认 3.00×</span>
            <span>疾速 {formatMultiplier(VORTEX_SETTINGS_LIMITS.floatSpeed.max)}</span>
          </div>
        </div>

        <div className="appearance-slider-row">
          <div className="appearance-slider-head">
            <label htmlFor="vortex-fade-start">渐隐起点</label>
            <output
              htmlFor="vortex-fade-start"
              className="appearance-slider-value"
              data-testid="vortex-fade-start-value"
            >
              {formatPercent(settings.fadeStart)}
            </output>
          </div>
          <input
            id="vortex-fade-start"
            type="range"
            min={VORTEX_SETTINGS_LIMITS.fadeStart.min}
            max={VORTEX_SETTINGS_LIMITS.fadeStart.max}
            step={VORTEX_SETTINGS_LIMITS.fadeStart.step}
            value={settings.fadeStart}
            aria-label="渐隐起点"
            aria-describedby={
              fadeActive ? undefined : "vortex-fade-start-hint"
            }
            disabled={!fadeActive}
            onChange={(event) => {
              setStatusMessage(null);
              updateVortexSettings({ fadeStart: Number(event.target.value) });
            }}
          />
          <div className="appearance-slider-scale" aria-hidden="true">
            <span>靠内 {formatPercent(VORTEX_SETTINGS_LIMITS.fadeStart.min)}</span>
            <span>默认 {formatPercent(VORTEX_SETTINGS_LIMITS.fadeStart.defaultValue)}</span>
            <span>靠外 {formatPercent(VORTEX_SETTINGS_LIMITS.fadeStart.max)}</span>
          </div>
          {fadeActive ? null : (
            <p className="settings-hint" id="vortex-fade-start-hint">
              只在「底渐隐」「整体渐隐」下生效
            </p>
          )}
        </div>
      </div>

      <p className="settings-hint">
        调整会即时保存在本机并同步到桌面悬浮球；应用内静态品牌标仅跟随光点大小与密度变化。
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
