import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  applyDocumentI18n,
  formatNativeMessage,
  getUiLanguage,
  msg,
} from "./lib/i18n.js";
import {
  base64ToBytes,
  bytesToBase64,
  CHUNK_BYTES,
  createPortClient,
  deriveFileNameFromUrl,
  detectImageFormat,
  HOST_NAME,
  MAX_IMAGE_BYTES,
  needsRasterization,
  parseDataImageUrl,
  readResponseBytesBounded,
  sendNativeRequest,
  sliceIntoChunks,
  uploadImageChunks,
} from "./lib/protocol.js";
import { ensureSvgExplicitDimensions } from "./lib/rasterize.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

function createMockConnect(handler) {
  const sent = [];
  let disconnectCalls = 0;

  const connect = (hostName) => {
    assert.equal(hostName, HOST_NAME);
    const msgListeners = [];
    const disconnectListeners = [];
    let isDisconnected = false;

    return {
      onMessage: {
        addListener(fn) {
          msgListeners.push(fn);
        },
      },
      onDisconnect: {
        addListener(fn) {
          disconnectListeners.push(fn);
        },
      },
      postMessage(msg) {
        sent.push(msg);
        queueMicrotask(async () => {
          if (isDisconnected) return;
          try {
            const reply = await handler(msg, {
              triggerDisconnect() {
                isDisconnected = true;
                for (const fn of disconnectListeners) fn();
              },
            });
            if (reply !== undefined && !isDisconnected) {
              for (const fn of msgListeners) fn(reply);
            }
          } catch {
            isDisconnected = true;
            for (const fn of disconnectListeners) fn();
          }
        });
      },
      disconnect() {
        if (!isDisconnected) {
          isDisconnected = true;
          disconnectCalls += 1;
        }
      },
    };
  };

  return {
    connect,
    get sent() {
      return sent;
    },
    get disconnectCalls() {
      return disconnectCalls;
    },
  };
}

test("bytesToBase64 and base64ToBytes roundtrip large buffers without stack overflow", () => {
  const size = 128 * 1024 + 17;
  const original = new Uint8Array(size);
  for (let i = 0; i < size; i += 1) {
    original[i] = (i * 31 + 7) & 0xff;
  }
  const b64 = bytesToBase64(original);
  const decoded = base64ToBytes(b64);
  assert.deepEqual(decoded, original);
});

test("parseDataImageUrl decodes base64 and URL-encoded SVG and rejects non-image MIME", () => {
  const pngBytes = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
  const base64Uri = `data:image/png;charset=utf-8;base64,${bytesToBase64(pngBytes)}`;
  const parsedPng = parseDataImageUrl(base64Uri);
  assert.equal(parsedPng.mimeType, "image/png");
  assert.deepEqual(parsedPng.bytes, pngBytes);

  const svgUri = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A//www.w3.org/2000/svg%22%3E%3C/svg%3E";
  const parsedSvg = parseDataImageUrl(svgUri);
  assert.equal(parsedSvg.mimeType, "image/svg+xml");
  assert.equal(detectImageFormat(parsedSvg.bytes, parsedSvg.mimeType), "svg");
  assert.equal(needsRasterization("svg"), true);

  assert.throws(() => parseDataImageUrl("data:text/html,<script>alert(1)</script>"));
});

test("detectImageFormat identifies PNG, JPEG, WebP, GIF, BMP, AVIF, SVG, and unknown", () => {
  const utf8 = (s) => new TextEncoder().encode(s);

  assert.equal(
    detectImageFormat(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0])),
    "png",
  );
  assert.equal(detectImageFormat(new Uint8Array([0xff, 0xd8, 0xff, 0xe0])), "jpeg");
  assert.equal(
    detectImageFormat(utf8("RIFF1234WEBP")),
    "webp",
  );
  assert.equal(detectImageFormat(utf8("GIF89a...")), "gif");
  assert.equal(detectImageFormat(new Uint8Array([0x42, 0x4d, 0x10, 0x00])), "bmp");

  const avif = new Uint8Array([
    0x00, 0x00, 0x00, 0x18,
    0x66, 0x74, 0x79, 0x70, // ftyp
    0x6d, 0x69, 0x66, 0x31, // mif1
    0x00, 0x00, 0x00, 0x00,
    0x6d, 0x69, 0x66, 0x31,
    0x61, 0x76, 0x69, 0x66, // compatible brand: avif
  ]);
  assert.equal(detectImageFormat(avif), "avif");
  assert.equal(needsRasterization("avif"), true);
  assert.equal(needsRasterization("png"), false);

  assert.equal(
    detectImageFormat(utf8('<?xml version="1.0"?><svg viewBox="0 0 10 10"></svg>')),
    "svg",
  );
  assert.equal(
    detectImageFormat(utf8("<html><body>login</body></html>"), "image/png", "https://example.com/pic.png"),
    "unknown",
  );
});

test("sliceIntoChunks rejects empty/oversize and splits multi-chunk buffers", () => {
  assert.throws(() => sliceIntoChunks(new Uint8Array(0)));
  assert.throws(() => sliceIntoChunks(new Uint8Array(MAX_IMAGE_BYTES + 1)));

  const data = new Uint8Array(CHUNK_BYTES + 512);
  data.fill(42);
  const chunks = sliceIntoChunks(data);
  assert.equal(chunks.length, 2);
  assert.equal(chunks[0].byteLength, CHUNK_BYTES);
  assert.equal(chunks[1].byteLength, 512);
});

test("uploadImageChunks sends begin, sequential chunks, and commit, and aborts on chunk error", async () => {
  const bytes = new Uint8Array(2 * 1024 * 1024 + 33);
  for (let i = 0; i < bytes.byteLength; i += 1) {
    bytes[i] = i & 0xff;
  }

  const reassembled = [];
  const mockOk = createMockConnect((msg) => {
    if (msg.type === "image_begin") {
      return { ok: true, transferId: msg.transferId };
    }
    if (msg.type === "image_chunk") {
      reassembled.push({ seq: msg.seq, data: base64ToBytes(msg.dataBase64) });
      return { ok: true, transferId: msg.transferId, seq: msg.seq };
    }
    if (msg.type === "image_commit") {
      return { ok: true, itemId: "item-99", queuedOffline: false };
    }
    throw new Error(`unexpected msg ${msg.type}`);
  });

  const okResp = await uploadImageChunks(mockOk.connect, {
    transferId: "tx-1",
    meta: { fileName: deriveFileNameFromUrl("https://cdn.example.com/a/diagram.png?w=800") },
    bytes,
  });
  assert.equal(okResp.ok, true);
  assert.equal(okResp.itemId, "item-99");
  assert.equal(mockOk.sent.map((m) => m.type).join(","), "image_begin,image_chunk,image_chunk,image_chunk,image_commit");
  assert.equal(reassembled.map((r) => r.seq).join(","), "0,1,2");
  assert.equal(mockOk.disconnectCalls, 1);

  const combined = new Uint8Array(bytes.byteLength);
  let pos = 0;
  for (const part of reassembled) {
    combined.set(part.data, pos);
    pos += part.data.byteLength;
  }
  assert.deepEqual(combined, bytes);

  // Mid-stream rejection sends image_abort cleanly.
  const mockErr = createMockConnect((msg) => {
    if (msg.type === "image_begin") {
      return { ok: true, transferId: msg.transferId };
    }
    if (msg.type === "image_chunk") {
      return { ok: false, errorCode: "chunk_overflow", message: "boom" };
    }
    if (msg.type === "image_abort") {
      return { ok: true, transferId: msg.transferId };
    }
    throw new Error(`unexpected ${msg.type}`);
  });

  const failResp = await uploadImageChunks(mockErr.connect, {
    transferId: "tx-fail",
    meta: {},
    bytes: new Uint8Array([1, 2, 3, 4]),
  });
  assert.equal(failResp.ok, false);
  assert.equal(failResp.errorCode, "chunk_overflow");
  assert.equal(mockErr.sent.map((m) => m.type).join(","), "image_begin,image_chunk,image_abort");
  assert.equal(mockErr.disconnectCalls, 1);

  // sendNativeRequest ping check.
  const mockPing = createMockConnect(() => ({ ok: true, desktopRunning: true }));
  const ping = await sendNativeRequest(mockPing.connect, { type: "ping" });
  assert.equal(ping.desktopRunning, true);
});

test("manifests and exported 16/32/48/128 PNG icons match repository invariants", () => {
  const tauriConf = JSON.parse(
    fs.readFileSync(path.join(__dirname, "../../desktop/src-tauri/tauri.conf.json"), "utf8"),
  );
  const chromium = JSON.parse(
    fs.readFileSync(path.join(__dirname, "manifest.json"), "utf8"),
  );
  const firefox = JSON.parse(
    fs.readFileSync(path.join(__dirname, "manifest.firefox.json"), "utf8"),
  );

  assert.equal(chromium.version, tauriConf.version);
  assert.equal(firefox.version, tauriConf.version);

  // Chromium SPKI key maps deterministically to aighemglggbcphhpfhmagdcjmmlfgdkn
  const der = Buffer.from(chromium.key, "base64");
  const digest = crypto.createHash("sha256").update(der).digest("hex").slice(0, 32);
  const derivedId = [...digest]
    .map((hex) => String.fromCharCode(97 + Number.parseInt(hex, 16)))
    .join("");
  assert.equal(derivedId, "aighemglggbcphhpfhmagdcjmmlfgdkn");

  assert.equal(firefox.key, undefined);
  assert.ok(!firefox.permissions.includes("offscreen"));
  assert.ok(chromium.permissions.includes("declarativeNetRequestWithHostAccess"));
  assert.match(
    firefox.content_security_policy?.extension_pages ?? "",
    /script-src 'self'/,
  );
  assert.deepEqual(firefox.background.scripts, ["background.js"]);
  assert.equal(firefox.browser_specific_settings.gecko.id, "clipper@inflow.app");

  for (const size of [16, 32, 48, 128]) {
    const buf = fs.readFileSync(path.join(__dirname, `icons/icon-${size}.png`));
    assert.equal(buf.subarray(0, 8).toString("hex"), "89504e470d0a1a0a");
    assert.equal(buf.readUInt32BE(16), size);
    assert.equal(buf.readUInt32BE(20), size);
  }
});

test("readResponseBytesBounded stops streaming above limit and merges valid chunks", async () => {
  const validStream = new ReadableStream({
    start(controller) {
      controller.enqueue(new Uint8Array([1, 2, 3]));
      controller.enqueue(new Uint8Array([4, 5]));
      controller.close();
    },
  });
  const okBytes = await readResponseBytesBounded(
    new Response(validStream, { headers: { "content-length": "5" } }),
    10,
  );
  assert.deepEqual([...okBytes], [1, 2, 3, 4, 5]);

  let cancelled = false;
  const abortController = new AbortController();
  const oversizedStream = new ReadableStream({
    pull(controller) {
      controller.enqueue(new Uint8Array([1, 2, 3, 4]));
    },
    cancel() {
      cancelled = true;
    },
  });
  await assert.rejects(
    readResponseBytesBounded(
      new Response(oversizedStream),
      6,
      abortController,
    ),
    /20 MiB/,
  );
  assert.equal(abortController.signal.aborted, true);
  assert.equal(cancelled, true);
});

test("createPortClient rejects on request timeout and disconnects port", async () => {
  let disconnected = false;
  const stallingConnect = () => ({
    onMessage: { addListener() {} },
    onDisconnect: { addListener() {} },
    postMessage() {},
    disconnect() {
      disconnected = true;
    },
  });

  const client = createPortClient(stallingConnect, null, { timeoutMs: 25 });
  await assert.rejects(client.send({ type: "ping" }), /超时/);
  assert.equal(disconnected, true);
  assert.equal(client.isClosed, true);
});

test("ensureSvgExplicitDimensions adds numeric width/height from viewBox", () => {
  const svg = '<svg viewBox="0 0 1200 600" xmlns="http://www.w3.org/2000/svg"><rect /></svg>';
  const out = new TextDecoder().decode(
    ensureSvgExplicitDimensions(new TextEncoder().encode(svg), 800),
  );
  assert.match(out, /\bwidth="800"/);
  assert.match(out, /\bheight="400"/);

  const percentSvg = '<svg width="100%" viewBox="0 0 400 200"></svg>';
  const outPercent = new TextDecoder().decode(
    ensureSvgExplicitDimensions(new TextEncoder().encode(percentSvg), 8192),
  );
  assert.match(outPercent, /\bwidth="400"/);
  assert.match(outPercent, /\bheight="200"/);
});

test("manifests, HTML pages, _locales catalogs, and native_host keys stay in sync", () => {
  const chromium = JSON.parse(
    fs.readFileSync(path.join(__dirname, "manifest.json"), "utf8"),
  );
  const firefox = JSON.parse(
    fs.readFileSync(path.join(__dirname, "manifest.firefox.json"), "utf8"),
  );
  for (const manifest of [chromium, firefox]) {
    assert.equal(manifest.default_locale, "en");
    assert.equal(manifest.name, "__MSG_extName__");
    assert.equal(manifest.description, "__MSG_extDescription__");
    assert.equal(manifest.action.default_title, "__MSG_extName__");
  }

  const localesDir = path.join(__dirname, "_locales");
  const enRaw = fs.readFileSync(path.join(localesDir, "en/messages.json"), "utf8");
  const zhCnBuf = fs.readFileSync(path.join(localesDir, "zh_CN/messages.json"));
  const zhTwBuf = fs.readFileSync(path.join(localesDir, "zh_TW/messages.json"));
  const zhHkBuf = fs.readFileSync(path.join(localesDir, "zh_HK/messages.json"));

  assert.ok(zhTwBuf.equals(zhCnBuf), "zh_TW/messages.json must match zh_CN byte-for-byte");
  assert.ok(zhHkBuf.equals(zhCnBuf), "zh_HK/messages.json must match zh_CN byte-for-byte");

  const en = JSON.parse(enRaw);
  const zhCn = JSON.parse(zhCnBuf.toString("utf8"));
  const enKeys = Object.keys(en).sort();
  const zhKeys = Object.keys(zhCn).sort();
  assert.deepEqual(zhKeys, enKeys, "zh_CN and en catalogs must have identical keys");

  const cjkRe = /[\u4e00-\u9fff]/;
  const keyNameRe = /^[A-Za-z0-9_@]+$/;
  const extractTokens = (text) =>
    [...new Set([...text.matchAll(/\$([A-Za-z0-9_@]+)\$/g)].map((m) => m[1].toLowerCase()))].sort();

  for (const key of enKeys) {
    assert.match(key, keyNameRe, `invalid Chrome i18n key: ${key}`);
    const enEntry = en[key];
    const zhEntry = zhCn[key];
    assert.equal(typeof enEntry.message, "string");
    assert.equal(typeof zhEntry.message, "string");
    assert.ok(enEntry.message.trim().length > 0, `empty en message for ${key}`);
    assert.ok(zhEntry.message.trim().length > 0, `empty zh_CN message for ${key}`);
    assert.ok(!cjkRe.test(enEntry.message), `en message for ${key} contains CJK: ${enEntry.message}`);

    const enTokens = extractTokens(enEntry.message);
    const zhTokens = extractTokens(zhEntry.message);
    assert.deepEqual(zhTokens, enTokens, `placeholder token mismatch for ${key}`);

    const enPh = enEntry.placeholders || {};
    const zhPh = zhEntry.placeholders || {};
    const enPhKeys = Object.keys(enPh).map((k) => k.toLowerCase()).sort();
    const zhPhKeys = Object.keys(zhPh).map((k) => k.toLowerCase()).sort();
    assert.deepEqual(enPhKeys, enTokens, `en placeholders definition mismatch for ${key}`);
    assert.deepEqual(zhPhKeys, zhTokens, `zh_CN placeholders definition mismatch for ${key}`);
    for (const phKey of Object.keys(enPh)) {
      assert.equal(
        zhPh[phKey]?.content,
        enPh[phKey]?.content,
        `placeholder content mismatch for ${key}.${phKey}`,
      );
    }
  }

  // HTML files must remain CJK-free and contain zero inline <script> bodies (Firefox CSP).
  const referencedKeys = new Set();
  for (const htmlFile of ["popup.html", "offscreen.html"]) {
    const html = fs.readFileSync(path.join(__dirname, htmlFile), "utf8");
    assert.ok(!cjkRe.test(html), `${htmlFile} must not contain hardcoded CJK text`);
    for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
      assert.match(match[1], /\bsrc\s*=/i, `${htmlFile} has inline <script> without src`);
      assert.equal(match[2].trim(), "", `${htmlFile} has non-empty inline <script> body`);
    }
    for (const match of html.matchAll(/\bdata-i18n="([^"]+)"/g)) {
      referencedKeys.add(match[1]);
    }
    for (const match of html.matchAll(/\bdata-i18n-attr="([^"]+)"/g)) {
      for (const pair of match[1].split(",")) {
        const [, key] = pair.split(":");
        if (key?.trim()) referencedKeys.add(key.trim());
      }
    }
  }

  for (const manifestFile of ["manifest.json", "manifest.firefox.json"]) {
    const text = fs.readFileSync(path.join(__dirname, manifestFile), "utf8");
    for (const match of text.matchAll(/__MSG_([A-Za-z0-9_@]+)__/g)) {
      referencedKeys.add(match[1]);
    }
  }

  const jsKeyPatterns = [
    /\bmsg\(\s*["']([A-Za-z0-9_@]+)["']/g,
    /\bformatNativeMessage\(\s*[^,]+,\s*["']([A-Za-z0-9_@]+)["']/g,
    /\bcreateImageTooLargeError\(\s*["']([A-Za-z0-9_@]+)["']/g,
    /\berrorCode:\s*["'](err[A-Za-z0-9_]+)["']/g,
    /\bmessageKey:\s*["']([A-Za-z0-9_@]+)["']/g,
    /["'](native[A-Z][A-Za-z0-9_]*)["']/g,
  ];
  for (const jsFile of [
    "popup.js",
    "background.js",
    "lib/i18n.js",
    "lib/protocol.js",
    "lib/rasterize.js",
  ]) {
    const src = fs.readFileSync(path.join(__dirname, jsFile), "utf8");
    for (const re of jsKeyPatterns) {
      for (const match of src.matchAll(re)) {
        referencedKeys.add(match[1]);
      }
    }
  }

  const nativeHostSrc = fs.readFileSync(
    path.join(__dirname, "../../crates/inflow-cli/src/cli/native_host.rs"),
    "utf8",
  );
  for (const match of nativeHostSrc.matchAll(/"(native[A-Z][A-Za-z0-9_]*)"/g)) {
    referencedKeys.add(match[1]);
  }

  const missing = [...referencedKeys].filter((key) => !(key in en)).sort();
  assert.deepEqual(missing, [], `missing i18n keys in en/messages.json: ${missing.join(", ")}`);

  const unused = enKeys.filter((key) => !referencedKeys.has(key));
  assert.deepEqual(unused, [], `unused i18n keys in en/messages.json: ${unused.join(", ")}`);
});

test("i18n helpers resolve mocked chrome.i18n messages, DOM attributes, and native responses", () => {
  // Without browser/chrome runtime, msg interpolates fallback placeholders.
  assert.equal(getUiLanguage(), "en");
  assert.equal(msg("errNativeTimeout", [500], "超时 $1 ms"), "超时 500 ms");
  assert.equal(
    formatNativeMessage(
      { ok: false, messageKey: "nativeErrDesktopStarting", message: "fallback raw" },
      "feedbackSaveFailed",
      "默认失败",
    ),
    "fallback raw",
  );

  // Oversize helper attaches machine-readable error code for background.js.
  try {
    sliceIntoChunks(new Uint8Array(MAX_IMAGE_BYTES + 1));
    assert.fail("expected sliceIntoChunks to throw");
  } catch (err) {
    assert.equal(err.code, "image_too_large");
  }

  const prevChrome = globalThis.chrome;
  const prevBrowser = globalThis.browser;
  const catalog = {
    extName: "inflow Clipper",
    brandName: "inflow",
    statusOnlineTitleVersion: "Desktop connected v$1",
    nativeErrInvalidChunkSeq: "Expected $1, got $2",
    nativeErrInvalidUrl: "Invalid URL",
    errInvalidPageUrl: "Only http(s) pages",
  };
  try {
    delete globalThis.browser;
    globalThis.chrome = {
      i18n: {
        getUILanguage: () => "zh_CN",
        getMessage: (key, subs) => {
          const tpl = catalog[key];
          if (!tpl) return "";
          const list = Array.isArray(subs) ? subs : subs ? [subs] : [];
          return tpl.replace(/\$(\d+)/g, (_, i) => list[Number(i) - 1] ?? "");
        },
      },
    };

    assert.equal(getUiLanguage(), "zh-CN");
    assert.equal(msg("statusOnlineTitleVersion", ["0.1.12"], "x"), "Desktop connected v0.1.12");
    assert.equal(
      formatNativeMessage({
        ok: false,
        errorCode: "invalid_chunk_sequence",
        messageKey: "nativeErrInvalidChunkSeq",
        messageParams: ["1", "3"],
        message: "分片序号错误",
      }),
      "Expected 1, got 3",
    );
    // Prefer specific messageKey over generic errorCode mapping.
    assert.equal(
      formatNativeMessage({
        ok: false,
        errorCode: "invalid_url",
        messageKey: "errInvalidPageUrl",
        message: "raw",
      }),
      "Only http(s) pages",
    );
    // Fall back to errorCode when messageKey is absent.
    assert.equal(
      formatNativeMessage({ ok: false, errorCode: "invalid_url", message: "raw" }),
      "Invalid URL",
    );
    // Fall back to raw message when neither messageKey nor errorCode is known.
    assert.equal(
      formatNativeMessage({ ok: false, messageKey: "unknownKey", message: "legacy host msg" }),
      "legacy host msg",
    );

    const textNode = { textContent: "", getAttribute: (a) => (a === "data-i18n" ? "extName" : null) };
    const attrs = new Map();
    const attrNode = {
      getAttribute: (a) => (a === "data-i18n-attr" ? "alt:brandName" : null),
      setAttribute: (k, v) => attrs.set(k, v),
    };
    const fakeDoc = {
      documentElement: { lang: "en" },
      querySelectorAll: (sel) => (sel === "[data-i18n]" ? [textNode] : [attrNode]),
    };
    applyDocumentI18n(fakeDoc);
    assert.equal(fakeDoc.documentElement.lang, "zh-CN");
    assert.equal(textNode.textContent, "inflow Clipper");
    assert.equal(attrs.get("alt"), "inflow");
  } finally {
    if (prevChrome === undefined) delete globalThis.chrome;
    else globalThis.chrome = prevChrome;
    if (prevBrowser === undefined) delete globalThis.browser;
    else globalThis.browser = prevBrowser;
  }
});
