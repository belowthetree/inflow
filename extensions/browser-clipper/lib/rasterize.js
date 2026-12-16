import { msg } from "./i18n.js";
import { MAX_RASTER_DIMENSION } from "./protocol.js";

const svgDecoder = new TextDecoder("utf-8", { fatal: false });
const svgEncoder = new TextEncoder();

function readSvgAttr(attrs, name) {
  const re = new RegExp(`(?:^|\\s)${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`, "i");
  const match = attrs.match(re);
  return match ? (match[1] ?? match[2] ?? "").trim() : null;
}

function hasConcreteSvgDimension(value) {
  if (!value || value.endsWith("%")) {
    return false;
  }
  return /^\d+(?:\.\d+)?(?:px|pt|pc|cm|mm|in|em|rem)?$/i.test(value);
}

/**
 * Ensure an `<svg>` root element specifies explicit numeric `width` and `height`
 * derived from its `viewBox` (clamped to `maxDim`), avoiding `0x0` intrinsic sizing
 * in Chromium offscreen `<img>` decoding.
 */
export function ensureSvgExplicitDimensions(bytes, maxDim = MAX_RASTER_DIMENSION) {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength === 0) {
    return bytes;
  }
  const text = svgDecoder.decode(bytes);
  const openTagMatch = text.match(/<svg\b([^>]*?)(\/?)>/i);
  if (!openTagMatch) {
    return bytes;
  }

  const attrs = openTagMatch[1] || "";
  const selfClosing = openTagMatch[2] || "";
  const rawWidth = readSvgAttr(attrs, "width");
  const rawHeight = readSvgAttr(attrs, "height");
  if (hasConcreteSvgDimension(rawWidth) && hasConcreteSvgDimension(rawHeight)) {
    return bytes;
  }

  let vbWidth = 512;
  let vbHeight = 512;
  const viewBox = readSvgAttr(attrs, "viewBox");
  if (viewBox) {
    const parts = viewBox
      .split(/[\s,]+/)
      .map((part) => Number(part));
    if (
      parts.length === 4 &&
      parts.every((num) => Number.isFinite(num)) &&
      parts[2] > 0 &&
      parts[3] > 0
    ) {
      vbWidth = parts[2];
      vbHeight = parts[3];
    }
  }

  const longest = Math.max(vbWidth, vbHeight);
  const scale = longest > maxDim && longest > 0 ? maxDim / longest : 1;
  const fallbackWidth = Math.max(1, Math.round(vbWidth * scale));
  const fallbackHeight = Math.max(1, Math.round(vbHeight * scale));

  let updatedAttrs = attrs;
  if (!hasConcreteSvgDimension(rawWidth)) {
    if (rawWidth !== null) {
      updatedAttrs = updatedAttrs.replace(
        /(\bwidth\s*=\s*)(?:"[^"]*"|'[^']*')/i,
        `$1"${fallbackWidth}"`,
      );
    } else {
      updatedAttrs = `${updatedAttrs} width="${fallbackWidth}"`;
    }
  }
  if (!hasConcreteSvgDimension(rawHeight)) {
    if (rawHeight !== null) {
      updatedAttrs = updatedAttrs.replace(
        /(\bheight\s*=\s*)(?:"[^"]*"|'[^']*')/i,
        `$1"${fallbackHeight}"`,
      );
    } else {
      updatedAttrs = `${updatedAttrs} height="${fallbackHeight}"`;
    }
  }

  const normalizedTag = `<svg${updatedAttrs}${selfClosing}>`;
  const start = openTagMatch.index ?? 0;
  const end = start + openTagMatch[0].length;
  const patched = `${text.slice(0, start)}${normalizedTag}${text.slice(end)}`;
  return svgEncoder.encode(patched);
}

function loadImageElement(objectUrl) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.decoding = "async";
    img.onload = () => resolve(img);
    img.onerror = () =>
      reject(
        new Error(
          msg("errRasterizeDecodeFailed", undefined, "无法解码图片用于 PNG 光栅化"),
        ),
      );
    img.src = objectUrl;
  });
}

function canvasToPngBlob(canvas) {
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => {
      if (blob) {
        resolve(blob);
      } else {
        reject(
          new Error(msg("errRasterizeExportFailed", undefined, "导出 PNG 字节失败")),
        );
      }
    }, "image/png");
  });
}

/**
 * Render an AVIF or SVG byte buffer onto an isolated Canvas and export PNG bytes.
 * Loads via `<img>` first (required for SVG in Chromium), falling back to
 * `createImageBitmap` for AVIF if needed, and clamps longest edge to `maxDim`.
 */
export async function rasterizeToPngBytes(
  bytes,
  mimeType,
  maxDim = MAX_RASTER_DIMENSION,
) {
  const sourceBytes =
    mimeType === "image/svg+xml"
      ? ensureSvgExplicitDimensions(bytes, maxDim)
      : bytes;
  const blob = new Blob([sourceBytes], { type: mimeType });
  const objectUrl = URL.createObjectURL(blob);

  let bitmap = null;
  try {
    let source;
    let naturalWidth = 0;
    let naturalHeight = 0;

    try {
      const img = await loadImageElement(objectUrl);
      source = img;
      naturalWidth = img.naturalWidth || img.width || 512;
      naturalHeight = img.naturalHeight || img.height || 512;
    } catch (imgErr) {
      if (
        mimeType === "image/avif" &&
        typeof createImageBitmap === "function"
      ) {
        bitmap = await createImageBitmap(blob);
        source = bitmap;
        naturalWidth = bitmap.width || 512;
        naturalHeight = bitmap.height || 512;
      } else {
        throw imgErr;
      }
    }

    const longest = Math.max(naturalWidth, naturalHeight);
    const scale = longest > maxDim && longest > 0 ? maxDim / longest : 1;
    const targetWidth = Math.max(1, Math.round(naturalWidth * scale));
    const targetHeight = Math.max(1, Math.round(naturalHeight * scale));

    const canvas = document.createElement("canvas");
    canvas.width = targetWidth;
    canvas.height = targetHeight;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw new Error(
        msg("errRasterizeNoContext", undefined, "无法获取 2D Canvas 上下文"),
      );
    }
    ctx.clearRect(0, 0, targetWidth, targetHeight);
    ctx.drawImage(source, 0, 0, targetWidth, targetHeight);

    const pngBlob = await canvasToPngBlob(canvas);
    const buffer = await pngBlob.arrayBuffer();
    return new Uint8Array(buffer);
  } finally {
    if (bitmap && typeof bitmap.close === "function") {
      bitmap.close();
    }
    URL.revokeObjectURL(objectUrl);
  }
}
