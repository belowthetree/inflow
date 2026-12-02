import { useMemo } from "react";

type PaperTheme = "light" | "dark";

interface PaperTone {
  hue: number;
  saturation: number;
  lightnessLow: number;
  lightnessHigh: number;
  crease: string;
  edge: string;
  grain: number;
  shadow: string;
}

const TONES: Record<PaperTheme, PaperTone> = {
  light: {
    hue: 40,
    saturation: 52,
    lightnessLow: 87,
    lightnessHigh: 97.5,
    crease: "rgba(126,100,58,.26)",
    edge: "rgba(146,118,72,.24)",
    grain: 0.14,
    shadow: "#4a3413",
  },
  dark: {
    hue: 39,
    saturation: 32,
    lightnessLow: 73,
    lightnessHigh: 88,
    crease: "rgba(44,32,16,.38)",
    edge: "rgba(88,70,42,.40)",
    grain: 0.18,
    shadow: "#000000",
  },
};

const STRIP_COUNT = 11;
const LIGHT_DIRECTION = [-0.55, -0.82] as const;

let instanceSeq = 0;

function createRandom(seed: number) {
  let state = seed >>> 0;
  const next = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), 1 | t);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  return {
    next,
    range: (low: number, high: number) => low + (high - low) * next(),
    churn: () => next() * 2 - 1,
  };
}

function paperFill(tone: PaperTone, shade: number, hueShift = 0, satShift = 0) {
  const clamped = Math.min(1, Math.max(0, shade));
  const lightness =
    tone.lightnessLow + (tone.lightnessHigh - tone.lightnessLow) * clamped;
  return `hsl(${tone.hue + hueShift} ${tone.saturation + satShift}% ${lightness.toFixed(1)}%)`;
}

type Point = [number, number];

function polygon(points: Point[]) {
  return `M${points
    .map(([x, y]) => `${x.toFixed(2)},${y.toFixed(2)}`)
    .join(" L")} Z`;
}

function buildRing(uid: string, theme: PaperTheme) {
  const tone = TONES[theme];
  const random = createRandom(0x5eed01);
  // 拉扯幅度用独立随机源，避免改变纸带本体的几何（同一枚纸圈）。
  const motion = createRandom(0x51ce01);
  const strips: Array<{
    center: Point;
    outerLeft: Point;
    outerRight: Point;
    outerMid: Point;
    shadeLeft: number;
    shadeRight: number;
    hueShift: number;
    satShift: number;
    order: number;
    pull: number;
    delay: number;
    swirl: number;
  }> = [];
  const slot = 360 / STRIP_COUNT;
  const deg = Math.PI / 180;

  for (let index = 0; index < STRIP_COUNT; index += 1) {
    const base = slot * index + random.range(-2, 2);
    const halfOuter = slot * 0.5 * random.range(1.18, 1.34);
    const outerRadius = random.range(33.5, 41);
    const tilt = random.range(-5, 5);
    const fold = random.next() > 0.5 ? 1 : -1;
    const jitter = 0.4;
    const hueShift = random.range(-1.8, 1.8);
    const satShift = random.range(-5, 5);

    const pointAt = (radius: number, angle: number): Point => {
      const radians = angle * deg;
      return [
        Math.cos(radians) * radius + random.churn() * jitter,
        Math.sin(radians) * radius + random.churn() * jitter,
      ];
    };

    const outerLeft = pointAt(outerRadius, base - halfOuter);
    const outerRight = pointAt(outerRadius, base + halfOuter);
    const outerMid = pointAt(outerRadius * 0.992, base + tilt * 0.55);
    // 每条纸带收在自己的圆心小点上，保证中间和彼此之间都不留缝。
    const center: Point = [random.churn() * 0.45, random.churn() * 0.45];

    const radians = (base + tilt) * deg;
    const nx = Math.cos(radians);
    const ny = Math.sin(radians);
    const px = -ny;
    const py = nx;
    const k = 0.55 * fold;
    const facingLeft =
      (nx - px * k) * LIGHT_DIRECTION[0] + (ny - py * k) * LIGHT_DIRECTION[1];
    const facingRight =
      (nx + px * k) * LIGHT_DIRECTION[0] + (ny + py * k) * LIGHT_DIRECTION[1];

    strips.push({
      center,
      outerLeft,
      outerRight,
      outerMid,
      shadeLeft: 0.52 + 0.42 * facingLeft + random.range(-0.05, 0.05),
      shadeRight: 0.52 + 0.42 * facingRight + random.range(-0.05, 0.05),
      hueShift,
      satShift,
      order: random.next(),
      // 只有一部分纸带被拉扯：约四成会明显张开，其余只轻微让位。
      pull:
        motion.next() < 0.42 ? motion.range(0.7, 1) : motion.range(0.05, 0.22),
      delay: Math.round(motion.range(0, 70)),
      swirl: motion.churn() * 1.6,
    });
  }

  strips.sort((a, b) => a.order - b.order);

  let clip = "";
  let body = "";
  for (const strip of strips) {
    clip += `${polygon([strip.center, strip.outerLeft, strip.outerRight])} `;
    body +=
      `<g class="strip" style="--p:${strip.pull.toFixed(2)};--d:${strip.delay}ms;--r:${strip.swirl.toFixed(2)}deg" filter="url(#shadow${uid})">` +
      `<path d="${polygon([strip.center, strip.outerLeft, strip.outerMid])}" fill="${paperFill(
        tone,
        strip.shadeLeft,
        strip.hueShift,
        strip.satShift,
      )}"/>` +
      `<path d="${polygon([strip.center, strip.outerMid, strip.outerRight])}" fill="${paperFill(
        tone,
        strip.shadeRight,
        strip.hueShift,
        strip.satShift,
      )}"/>` +
      `<path d="M${strip.center[0].toFixed(2)},${strip.center[1].toFixed(2)} L${strip.outerMid[0].toFixed(
        2,
      )},${strip.outerMid[1].toFixed(2)}" stroke="${tone.crease}" stroke-width=".42" opacity=".45"/>` +
      `<path d="${polygon([
        strip.center,
        strip.outerLeft,
        strip.outerRight,
      ])}" fill="none" stroke="${tone.edge}" stroke-width=".38" stroke-linejoin="round" opacity=".85"/>` +
      `<path d="M${strip.outerLeft[0].toFixed(2)},${strip.outerLeft[1].toFixed(2)} L${strip.outerRight[0].toFixed(
        2,
      )},${strip.outerRight[1].toFixed(2)}" stroke="rgba(255,255,255,.38)" stroke-width=".7" stroke-linecap="round"/>` +
      `</g>`;
  }

  const shadowOpacity = theme === "dark" ? 0.44 : 0.28;

  return (
    `<defs>` +
    `<filter id="shadow${uid}" x="-40%" y="-40%" width="180%" height="180%">` +
    `<feDropShadow dx="0.35" dy="1.25" stdDeviation="0.75" flood-color="${tone.shadow}" flood-opacity="${shadowOpacity}"/>` +
    `</filter>` +
    `<filter id="torn${uid}" x="-20%" y="-20%" width="140%" height="140%">` +
    `<feTurbulence type="fractalNoise" baseFrequency="0.085" numOctaves="2" seed="12" result="t"/>` +
    `<feDisplacementMap in="SourceGraphic" in2="t" scale="1.5" xChannelSelector="R" yChannelSelector="G"/>` +
    `</filter>` +
    `<filter id="fiber${uid}" x="0" y="0" width="100%" height="100%" color-interpolation-filters="sRGB">` +
    `<feTurbulence type="fractalNoise" baseFrequency="0.9" numOctaves="4" seed="7" stitchTiles="stitch" result="n"/>` +
    `<feColorMatrix in="n" type="saturate" values="0" result="g"/>` +
    `<feComponentTransfer in="g">` +
    `<feFuncR type="linear" slope="0" intercept="0.36"/>` +
    `<feFuncG type="linear" slope="0" intercept="0.28"/>` +
    `<feFuncB type="linear" slope="0" intercept="0.16"/>` +
    `<feFuncA type="linear" slope="-0.5" intercept="0.42"/>` +
    `</feComponentTransfer>` +
    `</filter>` +
    `<filter id="mottle${uid}" x="0" y="0" width="100%" height="100%" color-interpolation-filters="sRGB">` +
    `<feTurbulence type="fractalNoise" baseFrequency="0.035" numOctaves="2" seed="3" stitchTiles="stitch" result="n"/>` +
    `<feColorMatrix in="n" type="saturate" values="0" result="g"/>` +
    `<feComponentTransfer in="g">` +
    `<feFuncR type="linear" slope="0" intercept="0.42"/>` +
    `<feFuncG type="linear" slope="0" intercept="0.33"/>` +
    `<feFuncB type="linear" slope="0" intercept="0.20"/>` +
    `<feFuncA type="linear" slope="-0.4" intercept="0.34"/>` +
    `</feComponentTransfer>` +
    `</filter>` +
    `<radialGradient id="lift${uid}" cx="0.5" cy="0.5" r="0.5">` +
    `<stop offset="0" stop-color="rgba(255,250,238,.55)"/>` +
    `<stop offset="0.55" stop-color="rgba(255,250,238,.18)"/>` +
    `<stop offset="1" stop-color="rgba(255,250,238,0)"/>` +
    `</radialGradient>` +
    `<clipPath id="clip${uid}"><path d="${clip}" clip-rule="nonzero"/></clipPath>` +
    `</defs>` +
    `<g filter="url(#torn${uid})">` +
    // 垫一层纸底：拉扯时纸带之间露出的是下一层纸，而不是透明桌面。
    `<circle r="31" fill="${paperFill(tone, 0.4)}" filter="url(#shadow${uid})"/>` +
    body +
    `<circle r="13" fill="url(#lift${uid})" clip-path="url(#clip${uid})"/>` +
    `<g clip-path="url(#clip${uid})">` +
    `<rect x="-48" y="-48" width="96" height="96" filter="url(#fiber${uid})" opacity="${tone.grain}"/>` +
    `<rect x="-48" y="-48" width="96" height="96" filter="url(#mottle${uid})" opacity="${(tone.grain * 0.3).toFixed(2)}"/>` +
    `</g>` +
    `</g>`
  );
}

export interface PaperRingProps {
  /** 显示直径，默认 88px（96×96 浮窗内留出投影空间）。 */
  size?: number;
  /** 纸色主题；不传时读 document 上的 data-theme。 */
  theme?: PaperTheme;
}

/**
 * 悬浮球外观：11 条纸带绕心放射、互相压住并完全封闭，
 * 外缘带手撕感，纸面用噪声滤镜做纸纹。
 *
 * 几何由固定种子生成，保证每次渲染都是同一枚纸圈。
 */
export function PaperRing({ size = 88, theme }: PaperRingProps) {
  const resolvedTheme: PaperTheme =
    theme ??
    (typeof document !== "undefined" &&
    document.documentElement.dataset.theme === "dark"
      ? "dark"
      : "light");
  const uid = useMemo(() => `paper-${++instanceSeq}`, []);
  const markup = useMemo(
    () => buildRing(uid, resolvedTheme),
    [uid, resolvedTheme],
  );

  return (
    <svg
      className="floating-ring"
      width={size}
      height={size}
      viewBox="-50 -50 100 100"
      xmlns="http://www.w3.org/2000/svg"
      aria-hidden="true"
      focusable="false"
      dangerouslySetInnerHTML={{ __html: markup }}
    />
  );
}
