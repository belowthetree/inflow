import type { BridgeRuntime } from "../bridge/types";

export interface AssetPreviewUrlOptions {
  /** 是否请求 480px 缩略图缓存（仅图片资产）。 */
  thumb?: boolean;
  /** Mock 预览模式下展示的占位标题。 */
  label?: string;
}

/**
 * 构造受控本机资产预览 URL。
 *
 * - Tauri 桌面壳：Windows WebView2 将自定义协议映射到 `http://inflow-asset.localhost/`，
 *   Linux/macOS 使用 `inflow-asset://localhost/`；后端仅放行合法 UUID 对与安全 MIME 白名单。
 * - 浏览器 Mock：返回无外部依赖的离线 SVG data URL，不触网也不伪造文件系统访问。
 */
export function buildAssetPreviewUrl(
  runtime: BridgeRuntime,
  itemId: string,
  assetId: string,
  options: AssetPreviewUrlOptions = {},
): string {
  if (runtime !== "tauri") {
    return mockPreviewSvgDataUrl(options.label ?? "预览占位");
  }
  const safeItem = encodeURIComponent(itemId);
  const safeAsset = encodeURIComponent(assetId);
  const suffix = options.thumb ? "?thumb=1" : "";
  const isWindows =
    typeof navigator !== "undefined" && /windows/i.test(navigator.userAgent);
  const origin = isWindows
    ? "http://inflow-asset.localhost"
    : "inflow-asset://localhost";
  return `${origin}/${safeItem}/${safeAsset}${suffix}`;
}

/**
 * 构造文件夹内代表性图片的受控预览 URL（仅接受 UUID 对，不传递本机路径）。
 */
export function buildFolderEntryPreviewUrl(
  runtime: BridgeRuntime,
  itemId: string,
  entryId: string,
  options: AssetPreviewUrlOptions = {},
): string {
  if (runtime !== "tauri") {
    return mockPreviewSvgDataUrl(options.label ?? "图片预览");
  }
  const safeItem = encodeURIComponent(itemId);
  const safeEntry = encodeURIComponent(entryId);
  const suffix = options.thumb ? "?thumb=1" : "";
  const isWindows =
    typeof navigator !== "undefined" && /windows/i.test(navigator.userAgent);
  const origin = isWindows
    ? "http://inflow-asset.localhost"
    : "inflow-asset://localhost";
  return `${origin}/folder-entry/${safeItem}/${safeEntry}${suffix}`;
}

/**
 * 构造解析器生成的视觉快照（如 3D 模型离屏渲染图）的受控预览 URL。
 * 仅接受 UUID 对 `(itemId, snapshotId)`，服务端校验软删除、归属权与安全光栅白名单。
 */
export function buildSnapshotPreviewUrl(
  runtime: BridgeRuntime,
  itemId: string,
  snapshotId: string,
  options: AssetPreviewUrlOptions = {},
): string {
  if (runtime !== "tauri") {
    return mockModel3dSvgDataUrl(options.label ?? "3D 快照预览");
  }
  const safeItem = encodeURIComponent(itemId);
  const safeSnapshot = encodeURIComponent(snapshotId);
  const suffix = options.thumb ? "?thumb=1" : "";
  const isWindows =
    typeof navigator !== "undefined" && /windows/i.test(navigator.userAgent);
  const origin = isWindows
    ? "http://inflow-asset.localhost"
    : "inflow-asset://localhost";
  return `${origin}/snapshot/${safeItem}/${safeSnapshot}${suffix}`;
}

/** 仅用于展示资产体积的可读字符串。 */
export function formatAssetSize(sizeBytes: number): string {
  if (!Number.isFinite(sizeBytes) || sizeBytes < 0) {
    return "";
  }
  if (sizeBytes < 1024) {
    return `${Math.round(sizeBytes)} B`;
  }
  if (sizeBytes < 1024 * 1024) {
    return `${(sizeBytes / 1024).toFixed(1)} KB`;
  }
  if (sizeBytes < 1024 * 1024 * 1024) {
    return `${(sizeBytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(sizeBytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function mockPreviewSvgDataUrl(label: string): string {
  const safe = label
    .slice(0, 26)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180">` +
    `<rect width="320" height="180" rx="12" fill="#f3ead9"/>` +
    `<rect x="16" y="16" width="288" height="148" rx="8" fill="#fffdf8" stroke="#dfd3be" stroke-width="2"/>` +
    `<circle cx="72" cy="72" r="18" fill="#e5c896"/>` +
    `<path d="M36 142 L116 86 L176 124 L224 94 L284 142 Z" fill="#d9b27a" opacity="0.65"/>` +
    `<text x="160" y="156" text-anchor="middle" font-family="sans-serif" font-size="13" fill="#6d5d46">${safe}</text>` +
    `</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function mockModel3dSvgDataUrl(label: string): string {
  const safe = label
    .slice(0, 26)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 200">` +
    `<rect width="320" height="200" rx="12" fill="#eef1f6"/>` +
    `<ellipse cx="160" cy="148" rx="64" ry="12" fill="#cbd5e1" opacity="0.65"/>` +
    `<polygon points="160,36 218,70 160,104 102,70" fill="#dbeafe" stroke="#2563eb" stroke-width="2"/>` +
    `<polygon points="102,70 160,104 160,152 102,118" fill="#bfdbfe" stroke="#2563eb" stroke-width="2"/>` +
    `<polygon points="218,70 160,104 160,152 218,118" fill="#93c5fd" stroke="#2563eb" stroke-width="2"/>` +
    `<text x="160" y="182" text-anchor="middle" font-family="sans-serif" font-size="12.5" fill="#475569">${safe}</text>` +
    `</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}
