import { useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties } from "react";
import {
  useVortexSettings,
  type VortexBaseStyle,
  type VortexTransition,
} from "../lib/vortexSettings";

/**
 * 漩涡图标：三原色药丸颗粒从外缘向中心汇聚，越靠近中心越小。
 *
 * - 待机：颗粒匀速向中心流动；悬停 ×2.8、按下 ×3.4、拖入 ×5（再乘「速度」参数）。
 * - 拖入：每 0.72 秒吞咽一次（整体加速、亮核鼓胀、光环内收）；松手：整体猛吸一下再回到常速。
 * - 底色随主题：浅色主题白底、深色主题墨底；「自适应」则反过来（浅色主题墨底、深色主题白底）。
 * - 底色款式与白 ↔ 黑 过渡方式来自设置（`vortexSettings`），也可以用 props 覆盖。
 * - `prefers-reduced-motion` 或 `animated={false}` 时画静止帧，不跑动画循环。
 *
 * 画在 100×100 的坐标系里（圆底半径 43），实际像素 = size × devicePixelRatio（上限 3）。
 * 没有 2D 上下文（如 jsdom）时静默不画，不抛错。
 */

export type VortexTheme = "light" | "dark";

export interface VortexParams {
  /** 颗粒数 */
  density: number;
  /** 整体大小倍数 */
  size: number;
  /** 外侧光点大小倍数 */
  outer: number;
  /** 内侧光点大小倍数 */
  inner: number;
  /** 速度倍数 */
  speed: number;
  /** 底色与描边的不透明度，0–1 */
  opacity: number;
}

/** 默认参数（2026-12-06 用户给定的一组）。 */
export const VORTEX_DEFAULTS: VortexParams = {
  density: 200,
  size: 1,
  outer: 1,
  inner: 0.6,
  speed: 3,
  opacity: 1,
};

export interface VortexIconProps {
  /** 显示边长（CSS 像素），默认 88 */
  size?: number;
  /** 主题；不传时读 `<html data-theme>` 并跟随它变化 */
  theme?: VortexTheme;
  /** 鼠标悬停：汇聚加快 */
  hover?: boolean;
  /** 按下：再快一点 */
  press?: boolean;
  /** 文件拖入：加速并周期性吞咽 */
  drop?: boolean;
  /** 是否跑动画循环；false 时画静止帧 */
  animated?: boolean;
  /** 覆盖默认参数 */
  params?: Partial<VortexParams>;
  /** 底色款式；不传时用设置里的「图标底色」 */
  base?: VortexBaseStyle;
  /** 白 ↔ 黑 过渡方式；不传时用设置里的「底色过渡」 */
  transition?: VortexTransition;
  /** 渐隐起点（半径比例）；不传时用设置里的值 */
  fadeStart?: number;
  className?: string;
}

const TAU = Math.PI * 2;
const DEG = Math.PI / 180;
const RD = 43; // 圆底半径
const RMAX = 39; // 颗粒活动外缘
const RMIN = 2; // 到达中心
const R_CAP = 14; // 这个半径以内向心速度不再增加
const VIN = 3; // 外缘向心速度（单位/秒，速度倍数 1 时）
const W0 = 0.16; // 外缘角速度（弧度/秒）
const KW = 1.1; // 角速度随半径的幂
const PILL_W = 2.4; // 外缘处药丸粗细
const THEME_SWITCH_SECONDS = 0.6; // 白 ↔ 黑 过渡时长

/*
 * 相位模型：φ ∈ [0,1) 表示「从外缘走到中心」的进度，半径由 φ 唯一决定。
 * 向心速度 ∝ 1/max(r, R_CAP)（外缘慢、近心快）；φ 匀速推进 ⇒ 每个半径带里的颗粒数不变，
 * 整体加速 / 减速都不改变分布，所以任何时刻颗粒都铺满整个图标，不会聚成一圈一圈。
 */
const T_CAP = (RMAX * RMAX - R_CAP * R_CAP) / (2 * VIN * RMAX);
const TRANSIT = T_CAP + (R_CAP * (R_CAP - RMIN)) / (VIN * RMAX);

const clamp = (v: number, lo = 0, hi = 1) => (v < lo ? lo : v > hi ? hi : v);
const lerp = (a: number, b: number, k: number) => a + (b - a) * k;
const smooth = (a: number, b: number, x: number) => {
  const k = clamp((x - a) / (b - a));
  return k * k * (3 - 2 * k);
};

function radiusAt(phi: number): number {
  const t = phi * TRANSIT;
  return t <= T_CAP
    ? Math.sqrt(Math.max(0, RMAX * RMAX - 2 * VIN * RMAX * t))
    : Math.max(RMIN, R_CAP - ((t - T_CAP) * VIN * RMAX) / R_CAP);
}
const omegaAt = (r: number) => W0 * Math.pow(RMAX / Math.max(r, R_CAP), KW);
const inflowAt = (r: number, m: number) => (VIN * m * RMAX) / Math.max(r, R_CAP);

interface Flags {
  hover: boolean;
  press: boolean;
  drop: boolean;
}
const speedFor = (f: Flags) => (f.drop ? 5 : f.press ? 3.4 : f.hover ? 2.8 : 1);

/* ───────── 三原色色环：在 OKLCH 里首尾相接，过渡色是橙、青、紫 ───────── */

const PRIMARIES = ["#EA4335", "#34A853", "#4285F4"];

const toLinear = (c: number) => {
  const v = c / 255;
  return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
};
const toSrgb = (c: number) =>
  Math.round(
    clamp(c <= 0.0031308 ? 12.92 * c : 1.055 * Math.pow(c, 1 / 2.4) - 0.055) *
      255,
  );

function rgbToOklab(rgb: number[]): number[] {
  const R = toLinear(rgb[0]);
  const G = toLinear(rgb[1]);
  const B = toLinear(rgb[2]);
  const l = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B);
  const m = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B);
  const s = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

function oklabToRgb(lab: number[]): number[] {
  const l = Math.pow(lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2], 3);
  const m = Math.pow(lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2], 3);
  const s = Math.pow(lab[0] - 0.0894841775 * lab[1] - 1.291485548 * lab[2], 3);
  return [
    toSrgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    toSrgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    toSrgb(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
  ];
}

const WHEEL = buildWheel(0.86, 0.02);
const colorAt = (theta: number) =>
  WHEEL[(((Math.floor(theta / DEG) % 360) + 360) % 360)];

/* ───────── 底：款式 × 过渡 ───────── */

type RGB = readonly [number, number, number];
type RGBA = readonly [number, number, number, number];

const rgb = (hex: string): RGB => [
  parseInt(hex.slice(1, 3), 16),
  parseInt(hex.slice(3, 5), 16),
  parseInt(hex.slice(5, 7), 16),
];
const mixRgb = (a: RGB, b: RGB, k: number): RGB => [
  lerp(a[0], b[0], k),
  lerp(a[1], b[1], k),
  lerp(a[2], b[2], k),
];
const mixRgba = (a: RGBA, b: RGBA, k: number): RGBA => [
  lerp(a[0], b[0], k),
  lerp(a[1], b[1], k),
  lerp(a[2], b[2], k),
  lerp(a[3], b[3], k),
];
const css = (c: RGB | RGBA, alpha: number) =>
  `rgba(${Math.round(c[0])},${Math.round(c[1])},${Math.round(c[2])},${clamp(alpha).toFixed(3)})`;

const WHITE: RGB = [255, 255, 255];
const INK_TOP: RGB = rgb("#141518");
const INK_BOTTOM: RGB = rgb("#0B0C0E");
const CORE_ON_LIGHT: RGB = rgb("#0F172A"); // 白底上的墨点
const CORE_ON_DARK: RGB = rgb("#F3F4F6"); // 墨底上的亮点

interface Paint {
  kind: "linear" | "radial";
  cx: number;
  cy: number;
  r0: number;
  r1: number;
  /** [位置, 颜色]：linear 从上到下，radial 从高光中心到圆心 */
  stops: Array<readonly [number, RGB]>;
  alpha: number;
  /** 描边 */
  rim: RGBA;
  /** 底部内阴影 */
  shade: RGBA | null;
  /** 左上高光 */
  hl: RGBA | null;
  /** 是否向外渐隐到透明 */
  fade: boolean;
}

interface BaseStyle {
  light: Paint;
  dark: Paint;
  /** 过渡中途额外变薄的比例（只在两种底色之间切换时生效） */
  thin: number;
}

const linearPaint = (
  top: RGB,
  bottom: RGB,
  extra: Partial<Paint> = {},
): Paint => ({
  kind: "linear",
  cx: 0,
  cy: 0,
  r0: 0,
  r1: RD,
  stops: [
    [0, top],
    [1, bottom],
  ],
  alpha: 1,
  rim: [255, 255, 255, 0],
  shade: null,
  hl: null,
  fade: false,
  ...extra,
});

const BASE_STYLES: Record<Exclude<VortexBaseStyle, "frost">, BaseStyle> = {
  // 纯色：白 / 墨两块平涂
  flat: {
    light: linearPaint(WHITE, WHITE, { rim: [15, 23, 42, 0.1] }),
    dark: linearPaint(INK_TOP, INK_BOTTOM, { rim: [255, 255, 255, 0.12] }),
    thin: 0,
  },
  // 柔光：左上亮、右下暗，像一颗玻璃珠，仍然不透
  soft: {
    light: {
      kind: "radial",
      cx: -14,
      cy: -16,
      r0: 3,
      r1: 68,
      stops: [
        [0, WHITE],
        [0.5, rgb("#F4F6FA")],
        [1, rgb("#DCE2EB")],
      ],
      alpha: 1,
      rim: [255, 255, 255, 0.95],
      shade: [15, 23, 42, 0.09],
      hl: [255, 255, 255, 0.55],
      fade: false,
    },
    dark: {
      kind: "radial",
      cx: -14,
      cy: -16,
      r0: 3,
      r1: 68,
      stops: [
        [0, rgb("#383C45")],
        [0.5, rgb("#1A1C21")],
        [1, rgb("#07080A")],
      ],
      alpha: 1,
      rim: [255, 255, 255, 0.18],
      shade: [0, 0, 0, 0.3],
      hl: [255, 255, 255, 0.1],
      fade: false,
    },
    thin: 0,
  },
  // 底渐隐：只有底向外渐隐，光点保持清晰
  edge: {
    light: linearPaint(WHITE, WHITE, { fade: true }),
    dark: linearPaint(INK_TOP, INK_BOTTOM, { fade: true }),
    thin: 0,
  },
  // 整体渐隐：底和光点一起向外渐隐
  full: {
    light: linearPaint(WHITE, WHITE, { fade: true }),
    dark: linearPaint(INK_TOP, INK_BOTTOM, { fade: true }),
    thin: 0,
  },
  // 自适应：与所在界面的底色相反（浅色主题墨底、深色主题白底）
  auto: {
    light: linearPaint(WHITE, WHITE, { alpha: 0.94, rim: [15, 23, 42, 0.1] }),
    dark: linearPaint(INK_TOP, INK_BOTTOM, {
      alpha: 0.88,
      rim: [255, 255, 255, 0.14],
    }),
    thin: 0.45,
  },
};

// 磨砂：模糊后面那一层再加一层淡色（单独一层 DOM，见组件底部）
const FROST: Record<VortexTheme, { tint: RGBA; rim: RGBA }> = {
  light: { tint: [255, 255, 255, 0.6], rim: [255, 255, 255, 0.72] },
  dark: { tint: [15, 23, 42, 0.5], rim: [255, 255, 255, 0.16] },
};

function lerpPaint(a: Paint, b: Paint, k: number): Paint {
  return {
    kind: a.kind,
    cx: a.cx,
    cy: a.cy,
    r0: a.r0,
    r1: a.r1,
    stops: a.stops.map(
      (s, i): readonly [number, RGB] => [s[0], mixRgb(s[1], b.stops[i][1], k)],
    ),
    alpha: lerp(a.alpha, b.alpha, k),
    rim: mixRgba(a.rim, b.rim, k),
    shade: a.shade && b.shade ? mixRgba(a.shade, b.shade, k) : null,
    hl: a.hl && b.hl ? mixRgba(a.hl, b.hl, k) : null,
    fade: a.fade,
  };
}

/** 渐隐曲线：v 是半径比例（0 中心，1 外缘），start 之内完全不透明，之后平滑降到 0。 */
const fadeAlpha = (v: number, start: number) =>
  v <= start ? 1 : 1 - smooth(start, 1, v);

function paintDisc(
  g: CanvasRenderingContext2D,
  p: Paint,
  alphaMul: number,
  fadeStart: number,
): void {
  const grad =
    p.kind === "radial"
      ? g.createRadialGradient(p.cx, p.cy, p.r0, 0, 0, p.r1)
      : g.createLinearGradient(0, -RD, 0, RD);
  for (const [at, c] of p.stops) grad.addColorStop(at, css(c, 1));
  g.globalAlpha = p.alpha * alphaMul;
  g.beginPath();
  g.arc(0, 0, RD, 0, TAU);
  g.fillStyle = grad;
  g.fill();
  if (p.fade) {
    // 此刻画布上只有底色：直接按径向透明度裁掉外圈
    const mask = g.createRadialGradient(0, 0, 0, 0, 0, RD);
    for (let i = 0; i <= 12; i++) {
      const v = i / 12;
      mask.addColorStop(v, `rgba(255,255,255,${fadeAlpha(v, fadeStart).toFixed(3)})`);
    }
    g.globalAlpha = 1;
    g.globalCompositeOperation = "destination-in";
    g.fillStyle = mask;
    g.fillRect(-50, -50, 100, 100);
    g.globalCompositeOperation = "source-over";
  }
  if (p.shade) {
    const sh = g.createLinearGradient(0, -RD * 0.15, 0, RD);
    sh.addColorStop(0, css(p.shade, 0));
    sh.addColorStop(1, css(p.shade, p.shade[3]));
    g.fillStyle = sh;
    g.fill();
  }
  if (p.hl) {
    const hl = g.createRadialGradient(p.cx, p.cy, 0, p.cx, p.cy, 26);
    hl.addColorStop(0, css(p.hl, p.hl[3]));
    hl.addColorStop(1, css(p.hl, 0));
    g.fillStyle = hl;
    g.fill();
  }
  g.strokeStyle = css(p.rim, p.rim[3]);
  g.lineWidth = 0.8;
  g.beginPath();
  g.arc(0, 0, RD - 0.4, 0, TAU);
  g.stroke();
  g.globalAlpha = 1;
}

/**
 * 过渡：t 是「底色从白到黑」的位置（0 白，1 墨）。
 * tt 是实际取色位置，sx 是翻面时的横向压缩，dip 是中途变薄系数。
 */
function transOf(
  t: number,
  mode: VortexTransition,
): { tt: number; sx: number; dip: number } {
  if (mode === "cut") return { tt: t < 0.5 ? 0 : 1, sx: 1, dip: 1 };
  if (mode === "flip") {
    return {
      tt: t < 0.5 ? 0 : 1,
      sx: Math.max(0.03, Math.abs(Math.cos(Math.PI * t))),
      dip: 1,
    };
  }
  if (mode === "dip") {
    return { tt: t, sx: 1, dip: 1 - 0.72 * Math.sin(Math.PI * t) };
  }
  return { tt: t, sx: 1, dip: 1 };
}

/** 目标底色位置：常规款式跟随主题，自适应与主题相反。 */
const targetFor = (theme: VortexTheme, base: VortexBaseStyle) =>
  base === "auto" ? (theme === "light" ? 1 : 0) : theme === "dark" ? 1 : 0;

interface Look {
  base: VortexBaseStyle;
  transition: VortexTransition;
  fadeStart: number;
}

/* ───────── 画布控制器（不依赖 React） ───────── */

interface Dot {
  phi: number;
  r: number;
  th: number;
  age: number;
}

function createVortex(el: HTMLCanvasElement, frost: HTMLElement) {
  const g = el.getContext("2d");
  let seed = 0x51f15e;
  const rnd = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  };

  const dots: Dot[] = [];
  const st = {
    theme: "light" as VortexTheme,
    look: { base: "flat", transition: "cut", fadeStart: 0.5 } as Look,
    params: { ...VORTEX_DEFAULTS },
    flags: { hover: false, press: false, drop: false } as Flags,
    m: 1,
    mEff: 1,
    psi: 0,
    t: 0,
    tFrom: 0,
    tTo: 0,
    tAnim: -1,
    time: 0,
    gulp: -1,
    gulpClock: 0,
    swallow: -1,
    running: false,
    raf: 0,
    last: 0,
  };

  /* 相位分层取样：把 [0,1) 均分成 N 份、每份放一颗（份内随机）。 */
  const layout = () => {
    const n = dots.length;
    dots.forEach((d, i) => {
      d.phi = (i + rnd()) / n;
      d.r = radiusAt(d.phi);
    });
  };

  const gulpPulse = () =>
    st.gulp >= 0
      ? st.gulp < 0.1
        ? st.gulp / 0.1
        : Math.exp(-(st.gulp - 0.1) / 0.2)
      : 0;
  const swallowPulse = () =>
    st.swallow >= 0
      ? st.swallow < 0.08
        ? st.swallow / 0.08
        : Math.exp(-(st.swallow - 0.08) / 0.25)
      : 0;

  /* 底色过渡：animate 时从当前位置平滑走到目标，否则直接到位。 */
  const goT = (target: number, animate: boolean) => {
    if (animate && st.running) {
      if (Math.abs(target - st.tTo) < 1e-6) return;
      st.tFrom = st.t;
      st.tTo = target;
      st.tAnim = 0;
      return;
    }
    st.t = st.tTo = target;
    st.tAnim = -1;
  };

  const advance = (dt: number, live: boolean) => {
    st.time += dt;
    const f = st.flags;
    const targetM = speedFor(f) * st.params.speed;
    // 速度平滑过渡，不跳变
    st.m += (targetM - st.m) * (1 - Math.exp(-dt / 0.16));
    if (targetM === 0 && st.m < 1e-4) {
      st.m = 0;
    }
    st.psi += W0 * st.m * dt; // 色环整体转过的角度
    if (live && f.drop) {
      st.gulpClock += dt;
      if (st.gulpClock >= 0.72) {
        st.gulpClock = 0;
        st.gulp = 0;
      }
    }
    if (st.gulp >= 0) {
      st.gulp += dt;
      if (st.gulp > 0.7) st.gulp = -1;
    }
    if (st.swallow >= 0) {
      st.swallow += dt;
      if (st.swallow > 1.2) st.swallow = -1;
    }
    st.mEff = st.m * (1 + 1.2 * gulpPulse() + 4 * swallowPulse()); // 吞咽 / 松手瞬间整体加速
    for (const d of dots) {
      d.age += dt;
      d.phi += (st.mEff / TRANSIT) * dt;
      if (d.phi >= 1) {
        // 到达中心后回到外缘重新进入（纯回绕，不打乱相位分布）
        d.phi -= 1;
        d.age = 0;
      }
      d.r = radiusAt(d.phi);
      d.th += omegaAt(d.r) * st.m * dt;
    }
    if (st.tAnim >= 0) {
      st.tAnim += dt / THEME_SWITCH_SECONDS;
      const k = Math.min(1, st.tAnim);
      st.t = lerp(st.tFrom, st.tTo, k * k * (3 - 2 * k));
      if (k >= 1) st.tAnim = -1;
    }
  };

  const draw = () => {
    const S = el.width;
    const { base, transition, fadeStart } = st.look;
    const tr = transOf(st.t, transition);
    const tt = tr.tt;
    const isFrost = base === "frost";
    const paint = base === "frost" ? null : BASE_STYLES[base];
    el.style.transform = tr.sx === 1 ? "" : `scaleX(${tr.sx.toFixed(3)})`;
    if (isFrost) {
      const tint = mixRgba(FROST.light.tint, FROST.dark.tint, tt);
      const rim = mixRgba(FROST.light.rim, FROST.dark.rim, tt);
      frost.style.display = "block";
      frost.style.background = css(tint, tint[3] * tr.dip);
      frost.style.boxShadow = `inset 0 0 0 1px ${css(rim, rim[3] * tr.dip)}`;
    } else {
      frost.style.display = "none";
    }
    if (!g || !S) return;
    const p = st.params;
    const f = st.flags;
    g.setTransform(1, 0, 0, 1, 0, 0);
    g.globalAlpha = 1;
    g.clearRect(0, 0, S, S);
    const k = S / 100;
    g.setTransform(k, 0, 0, k, S / 2, S / 2);

    if (paint) {
      paintDisc(
        g,
        lerpPaint(paint.light, paint.dark, tt),
        tr.dip * (1 - paint.thin * Math.sin(Math.PI * tt)),
        fadeStart,
      );
    }

    // 药丸：圆头线段，实心无光晕；沿运动方向拉长，新出现的由小长大，越靠近中心越小
    const isFull = base === "full"; // 整体渐隐：光点也按半径渐隐
    g.lineCap = "round";
    const mEff = st.mEff;
    const flowM = mEff > 1e-4 ? mEff : 1;
    const spinM = st.m > 1e-4 ? st.m : 1;
    const stretch = 1 + 0.1 * Math.min(2, st.m - 1);
    for (const d of dots) {
      const v = d.r / RMAX; // 0 = 中心，1 = 外缘
      const w =
        PILL_W *
        clamp((RMAX - d.r) / 3) *
        (0.3 + 0.7 * Math.pow(v, 0.8)) *
        lerp(p.inner, p.outer, v) *
        clamp((d.age * Math.max(1, mEff / 3)) / 0.35) *
        p.size;
      if (w < 0.04) continue;
      const vin = inflowAt(d.r, flowM);
      const om = omegaAt(d.r) * spinM;
      const tau =
        (w * lerp(0.7, 1.9, Math.pow(v, 0.8)) * stretch) /
        Math.max(Math.hypot(vin, d.r * om), 1e-3);
      const r2 = d.r + vin * tau;
      const th2 = d.th - om * tau;
      // 渐隐按药丸最外的那一端算，拖尾不会伸到渐隐区外面
      g.globalAlpha = isFull ? fadeAlpha(Math.max(d.r, r2) / RMAX, fadeStart) : 1;
      g.strokeStyle = colorAt(d.th - st.psi);
      g.lineWidth = w;
      g.beginPath();
      g.moveTo(r2 * Math.cos(th2), r2 * Math.sin(th2));
      g.lineTo(d.r * Math.cos(d.th), d.r * Math.sin(d.th));
      g.stroke();
    }
    g.globalAlpha = 1;

    // 吞咽 / 松手时向中心收拢的光环
    const ring = (u: number, r0: number, w0: number) => {
      g.strokeStyle = css(mixRgb(CORE_ON_LIGHT, CORE_ON_DARK, tt), 0.45 * (1 - u) * Math.min(1, u * 8));
      g.lineWidth = w0 - 0.5 * u;
      g.beginPath();
      g.arc(0, 0, r0 * (1 - Math.pow(u, 1.7)) + 1.5, 0, TAU);
      g.stroke();
    };
    // 整体渐隐时外圈已经渐隐，光环画在外圈上会被截断，所以不画
    if (!isFull) {
      if (st.gulp >= 0 && st.gulp < 0.45) ring(st.gulp / 0.45, 40, 1.1);
      if (st.swallow >= 0 && st.swallow < 0.32) ring(st.swallow / 0.32, 42, 1.6);
    }

    // 中心亮核：吞咽时鼓胀
    const cs =
      (1 + 0.05 * Math.sin(st.time * 1.7)) *
        (1 + (f.hover ? 0.08 : 0) + (f.press ? 0.12 : 0) + (f.drop ? 0.3 : 0)) +
      0.7 * gulpPulse() +
      1.4 * swallowPulse();
    g.fillStyle = css(mixRgb(CORE_ON_LIGHT, CORE_ON_DARK, tt), 1);
    g.beginPath();
    g.arc(0, 0, 2.0 * cs, 0, TAU);
    g.fill();
  };

  /* 静止帧：重置种子以保证改大小/密度/主题时颗粒不随机跳动；按该状态的速度跑 0.1 秒，拖入停在吞咽中段 */
  const pose = (f: Flags) => {
    seed = 0x51f15e;
    st.psi = 0;
    st.time = 0;
    for (const d of dots) {
      d.th = rnd() * TAU;
      d.age = 1;
    }
    layout();
    st.m = speedFor(f) * st.params.speed;
    st.gulp = -1;
    st.swallow = -1;
    st.t = st.tTo;
    st.tAnim = -1;
    for (let i = 0; i < 6; i++) advance(1 / 60, false);
    if (f.drop) {
      st.gulp = 0;
      for (let i = 0; i < 6; i++) advance(1 / 60, false);
    }
    draw();
  };

  const frame = (now: number) => {
    if (!st.running) return;
    const dt = Math.min(0.05, Math.max(0, (now - st.last) / 1000));
    st.last = now;
    advance(dt, true);
    draw();
    st.raf = requestAnimationFrame(frame);
  };

  return {
    setTheme(theme: VortexTheme, animate: boolean) {
      st.theme = theme;
      goT(targetFor(theme, st.look.base), animate);
      draw();
    },
    setLook(look: Look, animate: boolean) {
      st.look = look;
      goT(targetFor(st.theme, look.base), animate);
      draw();
    },
    setParams(params: VortexParams) {
      st.params = params;
      if (dots.length !== params.density) {
        while (dots.length < params.density) {
          dots.push({ phi: 0, r: 0, th: rnd() * TAU, age: 1 });
        }
        dots.length = params.density;
        layout();
      }
      draw();
    },
    resize(size: number) {
      const dpr = Math.min(3, window.devicePixelRatio || 1);
      el.width = el.height = Math.max(1, Math.round(size * dpr));
      draw();
    },
    /** snap = true 时直接画静止帧；否则平滑过渡（拖入开始吞咽、拖入结束猛吸一下） */
    apply(flags: Flags, snap: boolean) {
      const was = st.flags.drop;
      st.flags = { hover: flags.hover, press: flags.press, drop: flags.drop };
      if (snap) {
        pose(st.flags);
        return;
      }
      if (!was && st.flags.drop) {
        st.gulpClock = 0;
        st.gulp = 0;
      }
      if (was && !st.flags.drop) st.swallow = 0;
    },
    setAnimated(on: boolean) {
      if (on === st.running) return;
      st.running = on;
      if (on) {
        st.last = performance.now();
        st.raf = requestAnimationFrame(frame);
      } else {
        cancelAnimationFrame(st.raf);
      }
    },
    dispose() {
      st.running = false;
      cancelAnimationFrame(st.raf);
    },
  };
}

type VortexController = ReturnType<typeof createVortex>;

/** 360 个颜色：chroma 降饱和、lift 提亮，让三原色之间的过渡更柔和。 */
function buildWheel(chroma: number, lift: number): string[] {
  const keys = PRIMARIES.map((hex) => {
    const lab = rgbToOklab([
      parseInt(hex.slice(1, 3), 16),
      parseInt(hex.slice(3, 5), 16),
      parseInt(hex.slice(5, 7), 16),
    ]);
    return { L: lab[0], C: Math.hypot(lab[1], lab[2]), h: Math.atan2(lab[2], lab[1]) };
  });
  const out: string[] = [];
  for (let deg = 0; deg < 360; deg++) {
    const x = deg / 120;
    const i = Math.floor(x) % 3;
    const t = x - Math.floor(x);
    const a = keys[i];
    const b = keys[(i + 1) % 3];
    let dh = b.h - a.h;
    if (dh > Math.PI) dh -= TAU;
    else if (dh < -Math.PI) dh += TAU;
    const h = a.h + dh * t;
    const soft = Math.sin(Math.PI * t); // 两色正中间略提亮、略降饱和
    const c = lerp(a.C, b.C, t) * chroma * (1 - 0.16 * soft);
    const l = lerp(a.L, b.L, t) + lift + 0.08 * soft;
    out.push(`rgb(${oklabToRgb([l, c * Math.cos(h), c * Math.sin(h)]).join(",")})`);
  }
  return out;
}

/* ───────── React 组件 ───────── */

function readDocumentTheme(): VortexTheme {
  return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
}

/** 读 `<html data-theme>` 并跟随它变化（主窗口切换主题后，浮窗里的图标也跟着换底色）。 */
function useDocumentTheme(): VortexTheme {
  const [theme, setTheme] = useState<VortexTheme>(readDocumentTheme);
  useEffect(() => {
    const root = document.documentElement;
    const sync = () => setTheme(readDocumentTheme());
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ["data-theme"] });
    return () => observer.disconnect();
  }, []);
  return theme;
}

function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(
    () =>
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const query = window.matchMedia("(prefers-reduced-motion: reduce)");
    const onChange = () => setReduced(query.matches);
    query.addEventListener("change", onChange);
    return () => query.removeEventListener("change", onChange);
  }, []);
  return reduced;
}

const FROST_FILTER = "blur(calc(var(--u) * 11px)) saturate(1.6)";

export function VortexIcon({
  size = 88,
  theme,
  hover = false,
  press = false,
  drop = false,
  animated = true,
  params,
  base,
  transition,
  fadeStart,
  className,
}: VortexIconProps) {
  const ref = useRef<HTMLCanvasElement>(null);
  const frostRef = useRef<HTMLSpanElement>(null);
  const controller = useRef<VortexController | null>(null);
  const documentTheme = useDocumentTheme();
  const reducedMotion = useReducedMotion();
  const storedSettings = useVortexSettings();
  const resolvedTheme = theme ?? documentTheme;
  const paramsKey = JSON.stringify(params ?? {});
  const mergedParams = useMemo(
    () => ({
      ...VORTEX_DEFAULTS,
      size: storedSettings.dotSize,
      density: storedSettings.density,
      speed: animated ? storedSettings.floatSpeed : VORTEX_DEFAULTS.speed,
      ...params,
    }),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- 以序列化后的键为准，避免每次渲染都换对象
    [
      animated,
      storedSettings.density,
      storedSettings.dotSize,
      storedSettings.floatSpeed,
      paramsKey,
    ],
  );
  const lookBase = base ?? storedSettings.base;
  const lookTransition = transition ?? storedSettings.transition;
  const lookFadeStart = fadeStart ?? storedSettings.fadeStart;
  const look = useMemo<Look>(
    () => ({ base: lookBase, transition: lookTransition, fadeStart: lookFadeStart }),
    [lookBase, lookTransition, lookFadeStart],
  );
  const live = animated && !reducedMotion;

  useEffect(() => {
    const el = ref.current;
    const frost = frostRef.current;
    if (!el || !frost) return;
    const instance = createVortex(el, frost);
    controller.current = instance;
    return () => {
      instance.dispose();
      controller.current = null;
    };
  }, []);

  useEffect(() => {
    controller.current?.resize(size);
  }, [size]);

  useEffect(() => {
    controller.current?.setTheme(resolvedTheme, live);
  }, [resolvedTheme, live]);

  useEffect(() => {
    controller.current?.setParams(mergedParams);
  }, [mergedParams]);

  useEffect(() => {
    controller.current?.setLook(look, live);
  }, [look, live]);

  useEffect(() => {
    const instance = controller.current;
    if (!instance) return;
    instance.setAnimated(live);
    instance.apply({ hover, press, drop }, !live);
  }, [hover, press, drop, live, mergedParams, look, resolvedTheme]);

  const wrapperStyle = {
    position: "relative",
    display: "inline-block",
    width: size,
    height: size,
    "--u": String(size / 88),
  } as CSSProperties;

  return (
    <span className={className} style={wrapperStyle} aria-hidden="true">
      <span
        ref={frostRef}
        style={{
          position: "absolute",
          inset: 0,
          display: "none",
          borderRadius: "50%",
          backdropFilter: FROST_FILTER,
          WebkitBackdropFilter: FROST_FILTER,
        }}
      />
      <canvas
        ref={ref}
        style={{
          position: "absolute",
          left: 0,
          top: 0,
          display: "block",
          width: "100%",
          height: "100%",
        }}
        data-theme={resolvedTheme}
        data-base={look.base}
        data-transition={look.transition}
        data-fade-start={look.fadeStart}
        data-dot-size={mergedParams.size}
        data-density={mergedParams.density}
        data-speed={mergedParams.speed}
        aria-hidden="true"
      />
    </span>
  );
}
