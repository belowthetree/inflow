import { useEffect, useMemo, useRef, useState } from "react";
import { useVortexSettings } from "../lib/vortexSettings";

/**
 * 漩涡图标：三原色药丸颗粒从外缘向中心汇聚，越靠近中心越小。
 *
 * 行为与调参预览页 `docs/ui-floating-origami-preview.html` 的「漩涡」样式一致：
 * - 待机：颗粒匀速向中心流动；悬停 ×2.8、按下 ×3.4、拖入 ×5（再乘「速度」参数）。
 * - 拖入：每 0.72 秒吞咽一次（整体加速、亮核鼓胀、光环内收）；松手：整体猛吸一下再回到常速。
 * - 底色随主题：浅色主题白底、深色主题墨底。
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

/*
 * 相位模型：φ ∈ [0,1) 表示「从外缘走到中心」的进度，半径由 φ 唯一决定。
 * 向心速度 ∝ 1/max(r, R_CAP)（外缘慢、近心快）；φ 匀速推进 ⇒ 每个半径带里的颗粒数不变，
 * 整体加速 / 减速都不改变分布，所以任何时刻颗粒都铺满整个图标，不会聚成一圈一圈。
 */
const T_CAP = (RMAX * RMAX - R_CAP * R_CAP) / (2 * VIN * RMAX);
const TRANSIT = T_CAP + (R_CAP * (R_CAP - RMIN)) / (VIN * RMAX);

const clamp = (v: number, lo = 0, hi = 1) => (v < lo ? lo : v > hi ? hi : v);
const lerp = (a: number, b: number, k: number) => a + (b - a) * k;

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

const WHEEL = buildWheel(0.86, 0.02);
const colorAt = (theta: number) =>
  WHEEL[(((Math.floor(theta / DEG) % 360) + 360) % 360)];

/* ───────── 底色：浅色主题白底、深色主题墨底 ───────── */

interface BaseStyle {
  fill: (g: CanvasRenderingContext2D) => string | CanvasGradient;
  rim: string;
  core: string;
  ring: string;
}

const BASES: Record<VortexTheme, BaseStyle> = {
  light: {
    fill: () => "#FFFFFF",
    rim: "rgba(15,23,42,.10)",
    core: "#0F172A",
    ring: "15,23,42",
  },
  dark: {
    fill: (g) => {
      const gradient = g.createLinearGradient(0, -RD, 0, RD);
      gradient.addColorStop(0, "#141518");
      gradient.addColorStop(1, "#0B0C0E");
      return gradient;
    },
    rim: "rgba(255,255,255,.12)",
    core: "#F3F4F6",
    ring: "255,255,255",
  },
};

/* ───────── 画布控制器（不依赖 React） ───────── */

interface Dot {
  phi: number;
  r: number;
  th: number;
  age: number;
}

function createVortex(el: HTMLCanvasElement) {
  const g = el.getContext("2d");
  let seed = 0x51f15e;
  const rnd = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  };

  const dots: Dot[] = [];
  const st = {
    theme: "light" as VortexTheme,
    params: { ...VORTEX_DEFAULTS },
    flags: { hover: false, press: false, drop: false } as Flags,
    m: 1,
    mEff: 1,
    psi: 0,
    t: 0,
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

  const advance = (dt: number, live: boolean) => {
    st.t += dt;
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
  };

  const draw = () => {
    const S = el.width;
    if (!g || !S) return;
    const base = BASES[st.theme];
    const p = st.params;
    const f = st.flags;
    g.setTransform(1, 0, 0, 1, 0, 0);
    g.globalAlpha = 1;
    g.clearRect(0, 0, S, S);
    const k = S / 100;
    g.setTransform(k, 0, 0, k, S / 2, S / 2);

    g.globalAlpha = p.opacity;
    g.beginPath();
    g.arc(0, 0, RD, 0, TAU);
    g.fillStyle = base.fill(g);
    g.fill();
    g.strokeStyle = base.rim;
    g.lineWidth = 0.8;
    g.beginPath();
    g.arc(0, 0, RD - 0.4, 0, TAU);
    g.stroke();
    g.globalAlpha = 1;

    // 药丸：圆头线段，实心无光晕；沿运动方向拉长，新出现的由小长大，越靠近中心越小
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
      g.strokeStyle = colorAt(d.th - st.psi);
      g.lineWidth = w;
      g.beginPath();
      g.moveTo(r2 * Math.cos(th2), r2 * Math.sin(th2));
      g.lineTo(d.r * Math.cos(d.th), d.r * Math.sin(d.th));
      g.stroke();
    }

    // 吞咽 / 松手时向中心收拢的光环
    const ring = (u: number, r0: number, w0: number) => {
      g.strokeStyle = `rgba(${base.ring},${(0.45 * (1 - u) * Math.min(1, u * 8)).toFixed(3)})`;
      g.lineWidth = w0 - 0.5 * u;
      g.beginPath();
      g.arc(0, 0, r0 * (1 - Math.pow(u, 1.7)) + 1.5, 0, TAU);
      g.stroke();
    };
    if (st.gulp >= 0 && st.gulp < 0.45) ring(st.gulp / 0.45, 40, 1.1);
    if (st.swallow >= 0 && st.swallow < 0.32) ring(st.swallow / 0.32, 42, 1.6);

    // 中心亮核：吞咽时鼓胀
    const cs =
      (1 + 0.05 * Math.sin(st.t * 1.7)) *
        (1 + (f.hover ? 0.08 : 0) + (f.press ? 0.12 : 0) + (f.drop ? 0.3 : 0)) +
      0.7 * gulpPulse() +
      1.4 * swallowPulse();
    g.fillStyle = base.core;
    g.beginPath();
    g.arc(0, 0, 2.0 * cs, 0, TAU);
    g.fill();
  };

  /* 静止帧：重置种子以保证改大小/密度/主题时颗粒不随机跳动；按该状态的速度跑 0.1 秒，拖入停在吞咽中段 */
  const pose = (f: Flags) => {
    seed = 0x51f15e;
    st.psi = 0;
    st.t = 0;
    for (const d of dots) {
      d.th = rnd() * TAU;
      d.age = 1;
    }
    layout();
    st.m = speedFor(f) * st.params.speed;
    st.gulp = -1;
    st.swallow = -1;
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
    setTheme(theme: VortexTheme) {
      st.theme = theme;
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
      el.style.width = el.style.height = `${size}px`;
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

export function VortexIcon({
  size = 88,
  theme,
  hover = false,
  press = false,
  drop = false,
  animated = true,
  params,
  className,
}: VortexIconProps) {
  const ref = useRef<HTMLCanvasElement>(null);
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
  const live = animated && !reducedMotion;

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const instance = createVortex(el);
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
    controller.current?.setTheme(resolvedTheme);
  }, [resolvedTheme]);

  useEffect(() => {
    controller.current?.setParams(mergedParams);
  }, [mergedParams]);

  useEffect(() => {
    const instance = controller.current;
    if (!instance) return;
    instance.setAnimated(live);
    instance.apply({ hover, press, drop }, !live);
  }, [hover, press, drop, live, mergedParams, resolvedTheme]);

  return (
    <canvas
      ref={ref}
      className={className}
      data-theme={resolvedTheme}
      data-dot-size={mergedParams.size}
      data-density={mergedParams.density}
      data-speed={mergedParams.speed}
      aria-hidden="true"
    />
  );
}
