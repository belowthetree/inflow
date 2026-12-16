import {
  base64ToBytes,
  bytesToBase64,
  MAX_RASTER_DIMENSION,
} from "./lib/protocol.js";
import { rasterizeToPngBytes } from "./lib/rasterize.js";

const api = globalThis.browser ?? globalThis.chrome;

api.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (!message || message.target !== "offscreen" || message.type !== "rasterize") {
    return false;
  }

  (async () => {
    try {
      const inputBytes = base64ToBytes(message.bytesBase64);
      const pngBytes = await rasterizeToPngBytes(
        inputBytes,
        message.mimeType || "image/png",
        MAX_RASTER_DIMENSION,
      );
      sendResponse({ ok: true, pngBase64: bytesToBase64(pngBytes) });
    } catch (error) {
      sendResponse({
        ok: false,
        message: error instanceof Error ? error.message : String(error),
      });
    }
  })();

  return true;
});
