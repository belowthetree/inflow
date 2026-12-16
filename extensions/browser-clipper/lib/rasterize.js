import { MAX_RASTER_DIMENSION } from "./protocol.js";

function loadImageElement(objectUrl) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.decoding = "async";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("无法解码图片用于 PNG 光栅化"));
    img.src = objectUrl;
  });
}

function canvasToPngBlob(canvas) {
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => {
      if (blob) {
        resolve(blob);
      } else {
        reject(new Error("导出 PNG 字节失败"));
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
  const blob = new Blob([bytes], { type: mimeType });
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
      throw new Error("无法获取 2D Canvas 上下文");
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
