/**
 * Pure ES-module protocol, image inspection, and chunked Native Messaging
 * transport helpers shared by background/offscreen scripts and Node tests.
 */

import { msg } from "./i18n.js";

export const HOST_NAME = "com.inflow.desktop";
export const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
export const CHUNK_BYTES = 1024 * 1024;
export const MAX_RASTER_DIMENSION = 8192;
export const DEFAULT_NATIVE_REQUEST_TIMEOUT_MS = 30_000;

const BASE64_CHUNK_STRIDE = 0x8000;
const utf8Decoder = new TextDecoder("utf-8", { fatal: false });
const utf8Encoder = new TextEncoder();

function createImageTooLargeError(key, fallback) {
  const err = new Error(msg(key, undefined, fallback));
  err.code = "image_too_large";
  return err;
}

/** Encode arbitrary binary bytes to Base64 without stack overflow on large buffers. */
export function bytesToBase64(bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError("bytesToBase64 expects a Uint8Array");
  }
  if (bytes.byteLength === 0) {
    return "";
  }
  const chunks = [];
  for (let offset = 0; offset < bytes.byteLength; offset += BASE64_CHUNK_STRIDE) {
    const slice = bytes.subarray(
      offset,
      Math.min(offset + BASE64_CHUNK_STRIDE, bytes.byteLength),
    );
    chunks.push(String.fromCharCode.apply(null, slice));
  }
  return btoa(chunks.join(""));
}

/** Decode a Base64 string into a Uint8Array. */
export function base64ToBytes(base64) {
  const clean = String(base64 || "").replace(/\s+/g, "");
  const binary = atob(clean);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/**
 * Parse a `data:image/...` URI into `{ bytes, mimeType }`, rejecting
 * non-image MIME types (e.g. `data:text/html`) and oversized payloads.
 */
export function parseDataImageUrl(url) {
  if (typeof url !== "string" || !url.toLowerCase().startsWith("data:")) {
    throw new Error(msg("errDataUrlInvalid", undefined, "无效的 data: 图片地址"));
  }
  const comma = url.indexOf(",");
  if (comma < 0) {
    throw new Error(msg("errDataUrlIncomplete", undefined, "data: 图片地址格式不完整"));
  }
  const header = url.slice(5, comma);
  const parts = header.split(";").map((part) => part.trim());
  const mimeType = (parts[0] || "").toLowerCase();
  if (!mimeType.startsWith("image/")) {
    throw new Error(
      msg(
        "errDataUrlUnsupportedMime",
        [mimeType || msg("errEmptyValue", undefined, "空")],
        "不支持的 data: MIME 类型 ($1)",
      ),
    );
  }
  const isBase64 = parts
    .slice(1)
    .some((part) => part.toLowerCase() === "base64");
  const payload = url.slice(comma + 1);

  let bytes;
  if (isBase64) {
    const clean = payload.replace(/\s+/g, "");
    const approxBytes = Math.floor((clean.length * 3) / 4);
    if (approxBytes > MAX_IMAGE_BYTES + 16) {
      throw createImageTooLargeError(
        "errInlineImageTooLarge",
        "内联图片大小超出 20 MiB 上限",
      );
    }
    bytes = base64ToBytes(clean);
  } else {
    const decoded = decodeURIComponent(payload);
    bytes = utf8Encoder.encode(decoded);
  }

  if (bytes.byteLength === 0) {
    throw new Error(msg("errInlineImageEmpty", undefined, "内联图片数据为空"));
  }
  if (bytes.byteLength > MAX_IMAGE_BYTES) {
    throw createImageTooLargeError(
      "errInlineImageTooLarge",
      "内联图片大小超出 20 MiB 上限",
    );
  }
  return { bytes, mimeType };
}

function asciiAt(bytes, start, end) {
  let out = "";
  for (let i = start; i < end && i < bytes.length; i += 1) {
    out += String.fromCharCode(bytes[i]);
  }
  return out;
}

/** Detect image format by magic header first, with MIME/URL hint fallback only for AVIF/SVG. */
export function detectImageFormat(bytes, mimeType = "", url = "") {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength === 0) {
    return "unknown";
  }

  // PNG: 89 50 4E 47 0D 0A 1A 0A
  if (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x0a &&
    bytes[6] === 0x1a &&
    bytes[7] === 0x0a
  ) {
    return "png";
  }

  // JPEG: FF D8 FF
  if (
    bytes.byteLength >= 3 &&
    bytes[0] === 0xff &&
    bytes[1] === 0xd8 &&
    bytes[2] === 0xff
  ) {
    return "jpeg";
  }

  // WebP: RIFF....WEBP
  if (
    bytes.byteLength >= 12 &&
    asciiAt(bytes, 0, 4) === "RIFF" &&
    asciiAt(bytes, 8, 12) === "WEBP"
  ) {
    return "webp";
  }

  // GIF: GIF87a / GIF89a
  if (bytes.byteLength >= 6) {
    const gifSig = asciiAt(bytes, 0, 6);
    if (gifSig === "GIF87a" || gifSig === "GIF89a") {
      return "gif";
    }
  }

  // BMP: BM
  if (bytes.byteLength >= 2 && bytes[0] === 0x42 && bytes[1] === 0x4d) {
    return "bmp";
  }

  // AVIF: ISO BMFF `ftyp` with major or compatible brand `avif` / `avis`
  if (bytes.byteLength >= 12 && asciiAt(bytes, 4, 8) === "ftyp") {
    const boxSize =
      ((bytes[0] << 24) | (bytes[1] << 16) | (bytes[2] << 8) | bytes[3]) >>> 0;
    const brandEnd = Math.min(bytes.byteLength, boxSize >= 12 ? boxSize : 64);
    const majorBrand = asciiAt(bytes, 8, 12);
    if (majorBrand === "avif" || majorBrand === "avis") {
      return "avif";
    }
    for (let pos = 16; pos + 4 <= brandEnd; pos += 4) {
      const brand = asciiAt(bytes, pos, pos + 4);
      if (brand === "avif" || brand === "avis") {
        return "avif";
      }
    }
  }

  // SVG: XML or leading <svg> tag
  const headText = utf8Decoder
    .decode(bytes.subarray(0, Math.min(bytes.byteLength, 4096)))
    .replace(/^\uFEFF/, "")
    .trimStart()
    .toLowerCase();
  if (
    headText.startsWith("<svg") ||
    ((headText.startsWith("<?xml") || headText.startsWith("<!doctype svg")) &&
      headText.includes("<svg"))
  ) {
    return "svg";
  }

  // Fallback hints only when no known raster signature matched and bytes are not HTML scripts.
  if (!headText.startsWith("<html") && !headText.startsWith("<!doctype html")) {
    const cleanMime = String(mimeType || "")
      .split(";")[0]
      .trim()
      .toLowerCase();
    if (cleanMime === "image/avif") {
      return "avif";
    }
    if (cleanMime === "image/svg+xml") {
      return "svg";
    }
    if (typeof url === "string" && (url.startsWith("http://") || url.startsWith("https://"))) {
      try {
        const lowerPath = new URL(url).pathname.toLowerCase();
        if (lowerPath.endsWith(".avif")) {
          return "avif";
        }
        if (lowerPath.endsWith(".svg")) {
          return "svg";
        }
      } catch {
        // Ignore unparseable URL fallback.
      }
    }
  }

  return "unknown";
}

/** Whether the browser extension must rasterize this format to PNG before upload. */
export function needsRasterization(format) {
  return format === "avif" || format === "svg";
}

/** Derive a safe, sanitized basename from an HTTP(S) URL, or `fallback`. */
export function deriveFileNameFromUrl(url, fallback = "image") {
  if (typeof url !== "string") {
    return fallback;
  }
  const trimmed = url.trim();
  if (
    !trimmed ||
    trimmed.toLowerCase().startsWith("data:") ||
    trimmed.toLowerCase().startsWith("blob:")
  ) {
    return fallback;
  }
  try {
    const parsed = new URL(trimmed);
    const segment = parsed.pathname.split("/").pop() || "";
    let decoded = segment;
    try {
      decoded = decodeURIComponent(segment);
    } catch {
      // Keep raw segment if URL encoding is partial.
    }
    const sanitized = decoded
      .replace(/[\u0000-\u001f<>:"/\\|?*]/g, "_")
      .trim();
    if (!sanitized || sanitized === "." || sanitized === "..") {
      return fallback;
    }
    return sanitized.length > 180 ? sanitized.slice(0, 180) : sanitized;
  } catch {
    return fallback;
  }
}

/** Slice a binary buffer into bounded chunk views (`1..=MAX_IMAGE_BYTES`). */
export function sliceIntoChunks(bytes, chunkSize = CHUNK_BYTES) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError("sliceIntoChunks expects a Uint8Array");
  }
  if (bytes.byteLength === 0) {
    throw new Error(msg("errImageEmpty", undefined, "图片数据为空"));
  }
  if (bytes.byteLength > MAX_IMAGE_BYTES) {
    throw createImageTooLargeError("errImageTooLarge", "图片大小超出 20 MiB 上限");
  }
  if (!Number.isInteger(chunkSize) || chunkSize <= 0) {
    throw new RangeError("chunkSize must be a positive integer");
  }
  const chunks = [];
  for (let offset = 0; offset < bytes.byteLength; offset += chunkSize) {
    chunks.push(
      bytes.subarray(offset, Math.min(offset + chunkSize, bytes.byteLength)),
    );
  }
  return chunks;
}

/** Wrap a Native Messaging port (`connectNative(HOST_NAME)`) in FIFO request/response promises. */
/**
 * Read a Fetch `Response` stream into a `Uint8Array`, aborting immediately if
 * `content-length` or received bytes exceed `maxBytes`.
 */
export async function readResponseBytesBounded(
  response,
  maxBytes = MAX_IMAGE_BYTES,
  controller = null,
) {
  const contentLen = Number(response?.headers?.get?.("content-length") || "0");
  if (Number.isFinite(contentLen) && contentLen > maxBytes) {
    await response.body?.cancel?.().catch(() => {});
    throw createImageTooLargeError("errImageTooLarge", "图片大小超出 20 MiB 上限");
  }

  if (response?.body && typeof response.body.getReader === "function") {
    const reader = response.body.getReader();
    const chunks = [];
    let total = 0;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) {
          break;
        }
        if (!value || value.byteLength === 0) {
          continue;
        }
        total += value.byteLength;
        if (total > maxBytes) {
          controller?.abort?.();
          await reader.cancel().catch(() => {});
          throw createImageTooLargeError("errImageTooLarge", "图片大小超出 20 MiB 上限");
        }
        chunks.push(value);
      }
    } finally {
      reader.releaseLock?.();
    }

    const out = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      out.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return out;
  }

  const arr = new Uint8Array(await response.arrayBuffer());
  if (arr.byteLength > maxBytes) {
    throw createImageTooLargeError("errImageTooLarge", "图片大小超出 20 MiB 上限");
  }
  return arr;
}

/**
 * Wrap a Native Messaging port with FIFO promise tracking, runtime error reporting,
 * and per-request timeout handling.
 */
export function createPortClient(connectFn, getLastError = null, options = {}) {
  const port = connectFn(HOST_NAME);
  const pending = [];
  let closed = false;
  const defaultTimeoutMs =
    Number.isFinite(options?.timeoutMs) && options.timeoutMs > 0
      ? options.timeoutMs
      : DEFAULT_NATIVE_REQUEST_TIMEOUT_MS;

  const clearEntryTimer = (entry) => {
    if (entry?.timer !== null && entry?.timer !== undefined) {
      clearTimeout(entry.timer);
      entry.timer = null;
    }
  };

  const rejectAll = (reason) => {
    while (pending.length > 0) {
      const entry = pending.shift();
      clearEntryTimer(entry);
      entry.settled = true;
      entry.reject(reason);
    }
  };

  port.onMessage.addListener((message) => {
    const entry = pending.shift();
    if (entry) {
      clearEntryTimer(entry);
      entry.settled = true;
      entry.resolve(message);
    }
  });

  port.onDisconnect.addListener(() => {
    closed = true;
    const runtimeErr =
      (typeof getLastError === "function" ? getLastError() : null) ||
      port?.error?.message ||
      null;
    rejectAll(
      new Error(
        runtimeErr
          ? msg("errNativeConnectFailed", [runtimeErr], "Native Messaging 连接失败：$1")
          : msg(
              "errNativeDisconnected",
              undefined,
              "信息流本地宿主连接已断开，请确认已在桌面端开启浏览器桥接。",
            ),
      ),
    );
  });

  return {
    get isClosed() {
      return closed;
    },
    send(message, overrideTimeoutMs) {
      if (closed) {
        return Promise.reject(
          new Error(msg("errNativeClosed", undefined, "Native Messaging 连接已关闭")),
        );
      }
      const timeoutMs =
        overrideTimeoutMs === Number.POSITIVE_INFINITY
          ? Number.POSITIVE_INFINITY
          : Number.isFinite(overrideTimeoutMs) && overrideTimeoutMs > 0
            ? overrideTimeoutMs
            : defaultTimeoutMs;
      return new Promise((resolve, reject) => {
        const entry = { resolve, reject, timer: null, settled: false };
        pending.push(entry);
        if (timeoutMs > 0 && timeoutMs < Number.POSITIVE_INFINITY) {
          entry.timer = setTimeout(() => {
            if (entry.settled) {
              return;
            }
            const idx = pending.indexOf(entry);
            if (idx >= 0) {
              pending.splice(idx, 1);
            }
            entry.settled = true;
            closed = true;
            try {
              port.disconnect?.();
            } catch {
              // Ignore disconnect failure on timeout.
            }
            const timeoutErr = new Error(
              msg("errNativeTimeout", [timeoutMs], "Native Messaging 请求超时（$1 ms）"),
            );
            entry.reject(timeoutErr);
            rejectAll(timeoutErr);
          }, timeoutMs);
        }
        try {
          port.postMessage(message);
        } catch (err) {
          clearEntryTimer(entry);
          entry.settled = true;
          const idx = pending.indexOf(entry);
          if (idx >= 0) {
            pending.splice(idx, 1);
          }
          reject(err instanceof Error ? err : new Error(String(err)));
        }
      });
    },
    close() {
      if (closed) {
        return;
      }
      closed = true;
      try {
        port.disconnect?.();
      } catch {
        // Ignore already-disconnected ports.
      }
      rejectAll(
        new Error(msg("errNativeSessionClosed", undefined, "Native Messaging 会话已关闭")),
      );
    },
  };
}

/** Send a single request frame over a short-lived Native Messaging port and disconnect. */
export async function sendNativeRequest(
  connectFn,
  message,
  getLastError = null,
  options = {},
) {
  const client = createPortClient(connectFn, getLastError, options);
  try {
    return await client.send(message, options?.timeoutMs);
  } finally {
    client.close();
  }
}

/** Upload an image in bounded `1 MiB` Base64 chunks over one Native Messaging port session. */
export async function uploadImageChunks(
  connectFn,
  { transferId, meta, bytes },
  getLastError = null,
  options = {},
) {
  if (!transferId) {
    throw new Error(msg("errMissingTransferId", undefined, "缺少 transferId"));
  }
  const chunks = sliceIntoChunks(bytes, CHUNK_BYTES);
  const client = createPortClient(connectFn, getLastError, options);

  const tryAbort = async () => {
    if (client.isClosed) {
      return;
    }
    try {
      await client.send({ type: "image_abort", transferId });
    } catch {
      // Ignore abort failures during unwind.
    }
  };

  try {
    const beginResp = await client.send({
      type: "image_begin",
      transferId,
      meta: meta || {},
      totalBytes: bytes.byteLength,
    });
    if (!beginResp?.ok) {
      return beginResp;
    }

    for (let seq = 0; seq < chunks.length; seq += 1) {
      const chunkResp = await client.send({
        type: "image_chunk",
        transferId,
        seq,
        dataBase64: bytesToBase64(chunks[seq]),
      });
      if (!chunkResp?.ok) {
        await tryAbort();
        return chunkResp;
      }
    }

    return await client.send({
      type: "image_commit",
      transferId,
    });
  } catch (err) {
    await tryAbort();
    throw err;
  } finally {
    client.close();
  }
}
