import { getIconPalette, useIconSettings } from "../lib/iconSettings";
import type { IconBackground, IconSurface } from "../lib/iconSettings";

/**
 * InfoWorld 品牌标：两片重叠的面片——前片是左下角的方片，后片是右上的竖版长片（文件）。
 *
 * 与应用图标母版 `desktop/src-tauri/icons/icon.svg` 是同一套几何（1024 画布），
 * 应用内品牌标、Agent 头像与桌面浮窗共用这一份图形。纯色平涂，没有渐变、投影和发光。
 * 背景色来自设置（`iconSettings`）：应用内图标与桌面浮窗各读各的，也可以用 `background` 直接指定。
 */
export type BrandMarkState = "merged" | "open";

export interface BrandMarkProps {
  /** 渲染边长（像素）。 */
  size?: number;
  className?: string;
  /** 背景色；省略时读 `surface` 对应的那份设置。 */
  background?: IconBackground;
  /** 读哪一份设置：应用内图标（默认）或桌面浮窗。 */
  surface?: IconSurface;
  /** `merged` 两片按原位重叠；`open` 两片沿对角线拉开（悬浮、拖入文件时）。 */
  state?: BrandMarkState;
  /** 无障碍名称；省略时按装饰性图形处理（`aria-hidden`）。 */
  label?: string;
}

/** 后片（右上，竖版长片）。 */
const BACK = { x: 408, y: 228, width: 384, height: 544, rx: 36 } as const;
/** 前片（左下，方片）。 */
const FRONT = { x: 232, y: 396, width: 400, height: 400, rx: 48 } as const;
const TILE_RADIUS = 232;

export function BrandMark({
  size = 48,
  className,
  background,
  surface = "app",
  state = "merged",
  label,
}: BrandMarkProps) {
  const settings = useIconSettings();
  const resolved = background ?? settings[surface];
  const palette = getIconPalette(resolved);
  const classes = [
    "iw-mark",
    state === "open" ? "is-open" : null,
    className ?? null,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <svg
      className={classes}
      viewBox="0 0 1024 1024"
      width={size}
      height={size}
      role={label ? "img" : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      focusable="false"
      data-state={state}
      data-background={resolved}
      data-surface={surface}
    >
      <rect
        className="iw-tile"
        width="1024"
        height="1024"
        rx={TILE_RADIUS}
        fill={palette.tile}
      />
      {palette.edge ? (
        <rect
          className="iw-edge"
          x="4"
          y="4"
          width="1016"
          height="1016"
          rx="228"
          fill="none"
          stroke={palette.edge}
          strokeWidth="8"
        />
      ) : null}
      <rect
        className="iw-plane iw-plane-back"
        x={BACK.x}
        y={BACK.y}
        width={BACK.width}
        height={BACK.height}
        rx={BACK.rx}
        fill={palette.back}
      />
      <rect
        className="iw-plane iw-plane-front"
        x={FRONT.x}
        y={FRONT.y}
        width={FRONT.width}
        height={FRONT.height}
        rx={FRONT.rx}
        fill={palette.front}
      />
    </svg>
  );
}
