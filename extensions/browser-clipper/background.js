import {
  base64ToBytes,
  bytesToBase64,
  deriveFileNameFromUrl,
  detectImageFormat,
  MAX_IMAGE_BYTES,
  MAX_RASTER_DIMENSION,
  needsRasterization,
  parseDataImageUrl,
  readResponseBytesBounded,
  sendNativeRequest,
  uploadImageChunks,
} from "./lib/protocol.js";
import { formatNativeMessage, msg } from "./lib/i18n.js";
import { rasterizeToPngBytes } from "./lib/rasterize.js";

const api = globalThis.browser ?? globalThis.chrome;

const MENU_IMAGE_ID = "inflow-capture-image";
const MENU_SELECTION_ID = "inflow-capture-selection";
const MENU_PAGE_ID = "inflow-capture-page";

const IMAGE_FETCH_TIMEOUT_MS = 20_000;
const PAGE_BLOB_FETCH_TIMEOUT_MS = 15_000;
const FALLBACK_IMAGE_URL_TIMEOUT_MS = 75_000;
const OFFSCREEN_IDLE_TIMEOUT_MS = 30_000;
const REFERER_RULE_BASE_ID = 900_000;
const REFERER_RULE_SPAN = 10_000;

let badgeResetTimer = null;
let offscreenCreatePromise = null;
let offscreenIdleTimer = null;
let offscreenActiveCount = 0;
let refererRuleCounter = 0;

function isHttpUrl(raw) {
  return (
    typeof raw === "string" &&
    (raw.startsWith("http://") || raw.startsWith("https://"))
  );
}

function detectBrowserName() {
  const ua = (navigator.userAgent || "").toLowerCase();
  if (ua.includes("firefox")) return "firefox";
  if (ua.includes("edg/")) return "edge";
  if (ua.includes("brave")) return "brave";
  if (ua.includes("chrome/")) return "chrome";
  return "chromium";
}

function getLastError() {
  return api.runtime?.lastError?.message || null;
}

function connectNative(name) {
  return api.runtime.connectNative(name);
}

function compactObject(obj) {
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v !== undefined && v !== null && v !== "") {
      out[k] = v;
    }
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function replaceExtWithPng(fileName) {
  const base = fileName || "image";
  if (/\.(avif|svg)$/i.test(base)) {
    return base.replace(/\.(avif|svg)$/i, ".png");
  }
  if (/\.png$/i.test(base)) {
    return base;
  }
  return `${base}.png`;
}

function showBadge(text, color, durationMs) {
  try {
    if (badgeResetTimer !== null) {
      clearTimeout(badgeResetTimer);
      badgeResetTimer = null;
    }
    api.action.setBadgeBackgroundColor({ color });
    api.action.setBadgeText({ text });
    badgeResetTimer = setTimeout(() => {
      badgeResetTimer = null;
      try {
        api.action.setBadgeText({ text: "" });
      } catch {
        // Ignore action cleanup failures.
      }
    }, durationMs);
  } catch {
    // Ignore environments without action badge support.
  }
}

function showNotification(title, message) {
  try {
    api.notifications.create({
      type: "basic",
      iconUrl: "icons/icon-128.png",
      title,
      message: message || title,
    });
  } catch {
    // Ignore notification permission edge cases.
  }
}

function presentCaptureOutcome(
  response,
  fallbackSuccessTitle = msg("notifySavedTitle", undefined, "已添加到信息流"),
) {
  if (response?.ok) {
    if (response.queuedOffline) {
      showBadge("✓", "#16a34a", 2500);
      showNotification(
        response.deduplicated
          ? msg("notifyImageDeduplicatedTitle", undefined, "图片已在信息流中")
          : fallbackSuccessTitle,
        formatNativeMessage(
          response,
          "nativeCapturedOffline",
          "已添加到信息流，下次打开桌面端后自动解析",
        ),
      );
    } else {
      showBadge("✓", "#16a34a", 2000);
    }
    return;
  }

  const errMsg = formatNativeMessage(
    response,
    "notifySaveFailedDetail",
    "无法添加到本地信息流",
  );
  showBadge("!", "#dc2626", 3000);
  showNotification(msg("notifySaveFailedTitle", undefined, "添加失败"), errMsg);
}

function presentException(error) {
  const message =
    error instanceof Error
      ? error.message
      : String(error || msg("errUnknown", undefined, "未知错误"));
  showBadge("!", "#dc2626", 3000);
  showNotification(
    msg("notifyClipperFailedTitle", undefined, "信息流剪藏失败"),
    message,
  );
}

function clearOffscreenIdleTimer() {
  if (offscreenIdleTimer !== null) {
    clearTimeout(offscreenIdleTimer);
    offscreenIdleTimer = null;
  }
}

function scheduleOffscreenIdleClose() {
  clearOffscreenIdleTimer();
  if (offscreenActiveCount > 0 || !api.offscreen?.closeDocument) {
    return;
  }
  offscreenIdleTimer = setTimeout(() => {
    offscreenIdleTimer = null;
    if (offscreenActiveCount > 0) {
      return;
    }
    void api.offscreen?.closeDocument?.().catch(() => {});
  }, OFFSCREEN_IDLE_TIMEOUT_MS);
}

async function cleanupStaleRefererRules() {
  const dnr = api.declarativeNetRequest;
  if (!dnr?.getDynamicRules || !dnr?.updateDynamicRules) {
    return;
  }
  try {
    const existing = await dnr.getDynamicRules();
    const staleIds = existing
      .map((rule) => rule.id)
      .filter(
        (id) =>
          Number.isInteger(id) &&
          id >= REFERER_RULE_BASE_ID &&
          id < REFERER_RULE_BASE_ID + REFERER_RULE_SPAN,
      );
    if (staleIds.length > 0) {
      await dnr.updateDynamicRules({ removeRuleIds: staleIds });
    }
  } catch {
    // Ignore environments without dynamic rule permissions or API support.
  }
}

async function withTemporaryRefererRule(targetUrl, pageUrl, fn) {
  const dnr = api.declarativeNetRequest;
  if (!dnr?.updateDynamicRules || !isHttpUrl(targetUrl) || !isHttpUrl(pageUrl)) {
    return await fn();
  }

  let normalizedTarget = "";
  let normalizedPage = "";
  try {
    const targetObj = new URL(targetUrl);
    targetObj.hash = "";
    normalizedTarget = targetObj.href;
    normalizedPage = new URL(pageUrl).href;
  } catch {
    return await fn();
  }

  const ruleId =
    REFERER_RULE_BASE_ID + (refererRuleCounter++ % REFERER_RULE_SPAN);
  let installed = false;
  try {
    await dnr.updateDynamicRules({
      removeRuleIds: [ruleId],
      addRules: [
        {
          id: ruleId,
          priority: 1,
          action: {
            type: "modifyHeaders",
            requestHeaders: [
              {
                header: "Referer",
                operation: "set",
                value: normalizedPage,
              },
            ],
          },
          condition: {
            urlFilter: `|${normalizedTarget}|`,
            resourceTypes: ["xmlhttprequest", "other", "image"],
          },
        },
      ],
    });
    installed = true;
  } catch {
    installed = false;
  }

  try {
    return await fn();
  } finally {
    if (installed) {
      await dnr.updateDynamicRules({ removeRuleIds: [ruleId] }).catch(() => {});
    }
  }
}

async function ensureOffscreenDocument() {
  if (!api.offscreen?.createDocument) {
    return false;
  }
  if (typeof api.runtime.getContexts === "function") {
    const existing = await api.runtime.getContexts({
      contextTypes: ["OFFSCREEN_DOCUMENT"],
    });
    if (existing.length > 0) {
      return true;
    }
  }
  if (!offscreenCreatePromise) {
    offscreenCreatePromise = api.offscreen
      .createDocument({
        url: "offscreen.html",
        reasons: ["BLOBS"],
        justification:
          "Rasterize AVIF and SVG images into PNG before saving locally in InfoWorld.",
      })
      .catch((err) => {
        const errText = err instanceof Error ? err.message : String(err);
        if (!errText.toLowerCase().includes("single offscreen")) {
          throw err;
        }
      })
      .finally(() => {
        offscreenCreatePromise = null;
      });
  }
  await offscreenCreatePromise;
  return true;
}

async function rasterizeToPng(bytes, mimeType) {
  if (api.offscreen?.createDocument) {
    offscreenActiveCount += 1;
    clearOffscreenIdleTimer();
    try {
      await ensureOffscreenDocument();
      const reply = await api.runtime.sendMessage({
        target: "offscreen",
        type: "rasterize",
        mimeType,
        bytesBase64: bytesToBase64(bytes),
      });
      if (!reply?.ok) {
        throw new Error(
          reply?.message ||
            msg("errOffscreenRasterizeFailed", undefined, "Offscreen 光栅化失败"),
        );
      }
      return base64ToBytes(reply.pngBase64);
    } finally {
      offscreenActiveCount = Math.max(0, offscreenActiveCount - 1);
      scheduleOffscreenIdleClose();
    }
  }
  return rasterizeToPngBytes(bytes, mimeType, MAX_RASTER_DIMENSION);
}

async function readImageContextInPage(tab, info, readBlobBytes) {
  if (
    !api.scripting?.executeScript ||
    typeof tab?.id !== "number" ||
    tab.id < 0 ||
    !isHttpUrl(tab.url)
  ) {
    return null;
  }

  const target = { tabId: tab.id };
  if (typeof info.frameId === "number") {
    target.frameIds = [info.frameId];
  }

  try {
    const results = await api.scripting.executeScript({
      target,
      func: async (targetSrc, shouldFetchBlob, maxBytes, timeoutMs) => {
        let alt = "";
        let title = "";
        const imgs = document.querySelectorAll("img");
        for (const img of imgs) {
          if (img.currentSrc === targetSrc || img.src === targetSrc) {
            alt = (img.alt || "").trim();
            title = (img.title || "").trim();
            break;
          }
        }
        if (!shouldFetchBlob) {
          return { alt, title };
        }
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), timeoutMs);
        try {
          const resp = await fetch(targetSrc, { signal: controller.signal });
          if (!resp.ok) {
            return { alt, title, error: `HTTP ${resp.status}` };
          }
          const contentLen = Number(resp.headers.get("content-length") || "0");
          if (Number.isFinite(contentLen) && contentLen > maxBytes) {
            await resp.body?.cancel?.().catch(() => {});
            return { alt, title, errorCode: "errBlobTooLarge" };
          }
          const blob = await resp.blob();
          if (blob.size > maxBytes) {
            return { alt, title, errorCode: "errBlobTooLarge" };
          }
          const buf = new Uint8Array(await blob.arrayBuffer());
          const chunks = [];
          for (let offset = 0; offset < buf.byteLength; offset += 0x8000) {
            chunks.push(
              String.fromCharCode.apply(
                null,
                buf.subarray(offset, Math.min(offset + 0x8000, buf.byteLength)),
              ),
            );
          }
          return {
            alt,
            title,
            mimeType: blob.type || "",
            base64: btoa(chunks.join("")),
          };
        } catch (err) {
          if (err?.name === "AbortError") {
            return { alt, title, errorCode: "errBlobReadTimeout" };
          }
          if (err instanceof Error && err.message) {
            return { alt, title, error: err.message };
          }
          return { alt, title, errorCode: "errBlobReadFailed" };
        } finally {
          clearTimeout(timer);
        }
      },
      args: [info.srcUrl, readBlobBytes, MAX_IMAGE_BYTES, PAGE_BLOB_FETCH_TIMEOUT_MS],
    });
    return results?.[0]?.result || null;
  } catch {
    return null;
  }
}

async function handleCaptureImage(info, tab) {
  const srcUrl = typeof info.srcUrl === "string" ? info.srcUrl : "";
  if (!srcUrl) {
    showBadge("!", "#dc2626", 3000);
    showNotification(
      msg("notifyImageFailedTitle", undefined, "添加图片失败"),
      msg("notifyImageUrlMissing", undefined, "未获取到目标图片地址"),
    );
    return;
  }

  if (srcUrl.toLowerCase().startsWith("file://")) {
    showBadge("!", "#dc2626", 3000);
    showNotification(
      msg("notifyLocalImageTitle", undefined, "无法直接采集本地图片"),
      msg(
        "notifyLocalImageDetail",
        undefined,
        "扩展无权读取 file:// 路径，请在系统文件管理器中右键图片选择「添加到信息流」。",
      ),
    );
    return;
  }

  const rawPageUrl = info.pageUrl || tab?.url || "";
  const pageUrl = isHttpUrl(rawPageUrl) ? rawPageUrl : undefined;
  const pageTitle = typeof tab?.title === "string" ? tab.title.trim() : "";
  const browser = detectBrowserName();
  const isBlob = srcUrl.toLowerCase().startsWith("blob:");
  const isData = srcUrl.toLowerCase().startsWith("data:");

  const pageMeta = await readImageContextInPage(tab, info, isBlob);
  const altText = (pageMeta?.alt || pageMeta?.title || "").trim() || undefined;
  let fileName = deriveFileNameFromUrl(srcUrl, "image");
  let bytes = null;
  let mimeType = "";

  try {
    if (isData) {
      const parsed = parseDataImageUrl(srcUrl);
      bytes = parsed.bytes;
      mimeType = parsed.mimeType;
    } else if (isBlob) {
      if (pageMeta?.errorCode) {
        const blobFallbacks = {
          errBlobTooLarge: "blob 图片大小超出 20 MiB 上限",
          errBlobReadTimeout: "读取页面 blob 图片超时",
          errBlobReadFailed: "读取页面 blob 图片失败",
        };
        throw new Error(
          msg(
            pageMeta.errorCode,
            undefined,
            blobFallbacks[pageMeta.errorCode] || "读取页面 blob 图片失败",
          ),
        );
      }
      if (pageMeta?.error) {
        throw new Error(pageMeta.error);
      }
      if (!pageMeta?.base64) {
        throw new Error(
          msg(
            "errBlobUnavailable",
            undefined,
            "无法在当前页面上下文中读取 blob 图片数据",
          ),
        );
      }
      bytes = base64ToBytes(pageMeta.base64);
      mimeType = pageMeta.mimeType || "";
    } else if (isHttpUrl(srcUrl)) {
      const controller = new AbortController();
      const timeoutId = setTimeout(
        () => controller.abort(),
        IMAGE_FETCH_TIMEOUT_MS,
      );
      try {
        await withTemporaryRefererRule(srcUrl, pageUrl, async () => {
          const resp = await fetch(srcUrl, {
            credentials: "include",
            referrer: pageUrl,
            signal: controller.signal,
          });
          if (resp.ok) {
            const arr = await readResponseBytesBounded(
              resp,
              MAX_IMAGE_BYTES,
              controller,
            );
            if (arr.byteLength > 0) {
              bytes = arr;
              mimeType = resp.headers.get("content-type") || "";
            }
          }
        });
      } catch (fetchErr) {
        if (
          fetchErr instanceof Error &&
          (fetchErr.code === "image_too_large" ||
            fetchErr.message.includes("20 MiB"))
        ) {
          throw fetchErr;
        }
        bytes = null;
      } finally {
        clearTimeout(timeoutId);
      }
    }

    if (bytes) {
      const format = detectImageFormat(bytes, mimeType, srcUrl);
      if (format === "unknown") {
        // For HTTP fetch that returned HTML (e.g. hotlink redirect), try URL fallback once.
        if (isHttpUrl(srcUrl)) {
          bytes = null;
        } else {
          throw new Error(
            msg(
              "errUnsupportedImageFormat",
              undefined,
              "不支持的图片格式（仅支持 PNG/JPEG/WebP/GIF/BMP/AVIF/SVG）",
            ),
          );
        }
      } else if (needsRasterization(format)) {
        const sourceMime =
          format === "svg" ? "image/svg+xml" : "image/avif";
        const pngBytes = await rasterizeToPng(bytes, sourceMime);
        if (pngBytes.byteLength === 0 || pngBytes.byteLength > MAX_IMAGE_BYTES) {
          throw new Error(
            msg(
              "errConvertedPngInvalid",
              undefined,
              "转码后的 PNG 图片为空或超出 20 MiB 上限",
            ),
          );
        }
        bytes = pngBytes;
        fileName = replaceExtWithPng(fileName);
      }
    }

    const metadata = compactObject({
      pageUrl,
      pageTitle: pageTitle || undefined,
      browser,
    });

    if (bytes) {
      const transferId =
        typeof crypto?.randomUUID === "function"
          ? crypto.randomUUID()
          : `tx-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      const response = await uploadImageChunks(
        connectNative,
        {
          transferId,
          bytes,
          meta: {
            fileName,
            sourceUrl: pageUrl,
            imageUrl: srcUrl,
            altText,
            sourceApp: "browser_extension",
            metadata,
            enqueueParse: true,
          },
        },
        getLastError,
      );
      presentCaptureOutcome(
        response,
        msg("notifyImageSavedTitle", undefined, "已添加图片"),
      );
      return;
    }

    if (!isHttpUrl(srcUrl)) {
      throw new Error(msg("errImageFetchFailed", undefined, "无法获取该图片内容"));
    }

    const fallbackResponse = await sendNativeRequest(
      connectNative,
      {
        type: "capture_image_url",
        input: {
          imageUrl: srcUrl,
          sourceUrl: pageUrl,
          fileName,
          altText,
          sourceApp: "browser_extension",
          metadata,
          enqueueParse: true,
        },
      },
      getLastError,
      { timeoutMs: FALLBACK_IMAGE_URL_TIMEOUT_MS },
    );
    presentCaptureOutcome(
      fallbackResponse,
      msg("notifyImageSavedTitle", undefined, "已添加图片"),
    );
  } catch (error) {
    presentException(error);
  }
}

async function handleCaptureSelection(info, tab) {
  const text =
    typeof info.selectionText === "string" ? info.selectionText.trim() : "";
  if (!text) {
    showBadge("!", "#dc2626", 3000);
    showNotification(
      msg("notifySaveFailedTitle", undefined, "添加失败"),
      msg("notifySelectionEmpty", undefined, "选中的文字为空"),
    );
    return;
  }

  const rawPageUrl = info.pageUrl || tab?.url || "";
  const pageUrl = isHttpUrl(rawPageUrl) ? rawPageUrl : undefined;
  const pageTitle = typeof tab?.title === "string" ? tab.title.trim() : "";
  const metadata = compactObject({
    pageUrl,
    pageTitle: pageTitle || undefined,
    browser: detectBrowserName(),
  });

  try {
    const response = await sendNativeRequest(
      connectNative,
      {
        type: "capture_text",
        input: {
          text,
          title: pageTitle || undefined,
          sourceApp: "browser_extension",
          metadata,
        },
      },
      getLastError,
    );
    presentCaptureOutcome(
      response,
      msg("notifySelectionSavedTitle", undefined, "已添加选中内容"),
    );
  } catch (error) {
    presentException(error);
  }
}

async function handleCapturePage(pageUrl, pageTitle) {
  if (!isHttpUrl(pageUrl)) {
    const response = {
      ok: false,
      errorCode: "invalid_url",
      messageKey: "errInvalidPageUrl",
      message: msg(
        "errInvalidPageUrl",
        undefined,
        "仅支持收藏 http:// 或 https:// 网页",
      ),
    };
    presentCaptureOutcome(response);
    return response;
  }

  const cleanTitle =
    typeof pageTitle === "string" && pageTitle.trim()
      ? pageTitle.trim()
      : undefined;
  const metadata = compactObject({
    pageUrl,
    pageTitle: cleanTitle,
    browser: detectBrowserName(),
  });

  try {
    const response = await sendNativeRequest(
      connectNative,
      {
        type: "capture_url",
        input: {
          url: pageUrl,
          title: cleanTitle,
          sourceApp: "browser_extension",
          metadata,
          enqueueFetch: true,
        },
      },
      getLastError,
    );
    presentCaptureOutcome(
      response,
      msg("notifyPageSavedTitle", undefined, "已收藏当前网页"),
    );
    return response;
  } catch (error) {
    presentException(error);
    return {
      ok: false,
      errorCode: "internal_error",
      message: error instanceof Error ? error.message : String(error),
    };
  }
}

function registerContextMenus() {
  if (!api.contextMenus) {
    return;
  }
  api.contextMenus.removeAll(() => {
    void api.runtime?.lastError;
    api.contextMenus.create({
      id: MENU_IMAGE_ID,
      title: msg("menuCaptureImage", undefined, "添加图片到信息流"),
      contexts: ["image"],
    });
    api.contextMenus.create({
      id: MENU_SELECTION_ID,
      title: msg("menuCaptureSelection", undefined, "添加选中文字到信息流"),
      contexts: ["selection"],
    });
    api.contextMenus.create({
      id: MENU_PAGE_ID,
      title: msg("menuCapturePage", undefined, "收藏当前网页到信息流"),
      contexts: ["page"],
    });
  });
}

api.runtime.onInstalled.addListener(() => {
  registerContextMenus();
  void cleanupStaleRefererRules();
});

api.runtime.onStartup?.addListener(() => {
  registerContextMenus();
  void cleanupStaleRefererRules();
});

api.contextMenus?.onClicked.addListener((info, tab) => {
  if (info.menuItemId === MENU_IMAGE_ID) {
    void handleCaptureImage(info, tab);
  } else if (info.menuItemId === MENU_SELECTION_ID) {
    void handleCaptureSelection(info, tab);
  } else if (info.menuItemId === MENU_PAGE_ID) {
    const targetUrl = info.pageUrl || tab?.url || "";
    void handleCapturePage(targetUrl, tab?.title || "");
  }
});

api.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (!message || !String(message.type || "").startsWith("popup:")) {
    return false;
  }

  (async () => {
    try {
      if (message.type === "popup:ping") {
        const res = await sendNativeRequest(
          connectNative,
          { type: "ping" },
          getLastError,
        );
        sendResponse(res);
        return;
      }
      if (message.type === "popup:capture_page") {
        const res = await handleCapturePage(message.url || "", message.title || "");
        sendResponse(res);
        return;
      }
      sendResponse({
        ok: false,
        messageKey: "errUnknownRequestType",
        message: msg("errUnknownRequestType", undefined, "未知请求类型"),
      });
    } catch (error) {
      sendResponse({
        ok: false,
        message: error instanceof Error ? error.message : String(error),
      });
    }
  })();

  return true;
});
