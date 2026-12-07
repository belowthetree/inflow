import { useEffect, useMemo, useRef, useState } from "react";
import type { BridgeRuntime } from "../../bridge/types";
import { buildAssetPreviewUrl } from "../../lib/assetUrl";
import type { SandboxedWidgetPayload } from "../../lib/presentationTypes";

export interface WidgetSandboxFrameProps {
  title: string;
  summary: string;
  payload?: SandboxedWidgetPayload | null;
  enabled: boolean;
  runtime: BridgeRuntime;
  onEnableWidgets?: () => void;
  onOpenItem: (itemId: string) => void;
  onRunSearch: (query: string) => void;
}

const MIN_WIDGET_HEIGHT = 120;
const MAX_WIDGET_HEIGHT = 900;

/**
 * 零网络、无同源权限的严格 CSP。
 * 注意：`iframe` 的 `sandbox` 严格只写 `allow-scripts`（不含 `allow-same-origin`）。
 */
export const WIDGET_SANDBOX_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none';";

function generateNonce(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `nonce-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function escapeStyleClose(css: string): string {
  return css.replace(/<\/style/gi, "<\\/style");
}

function escapeScriptClose(js: string): string {
  return js.replace(/<\/script/gi, "<\\/script");
}

function readThemeVarsCss(): string {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return "";
  }
  const style = window.getComputedStyle(document.documentElement);
  const vars = [
    ["--bg", "--bg"],
    ["--panel", "--panel"],
    ["--panel-subtle", "--panel-muted"],
    ["--ink", "--ink"],
    ["--ink-soft", "--ink-soft"],
    ["--muted", "--muted"],
    ["--line", "--line"],
    ["--accent", "--accent"],
    ["--accent-soft", "--accent-soft"],
    ["--font-sans", "--font-ui"],
    ["--font-mono", "--font-mono"],
  ];
  const entries = vars
    .map(([target, source]) => {
      const value = style.getPropertyValue(source).trim();
      return value ? `${target}:${value};` : "";
    })
    .filter(Boolean)
    .join("");
  return entries ? `:root{${entries}}` : "";
}

function buildSandboxDocument(
  payload: SandboxedWidgetPayload,
  nonce: string,
  themeCss: string,
): string {
  const safeItemsJson = escapeScriptClose(
    JSON.stringify(payload.allowedItems ?? []),
  );
  const safeNonceJson = JSON.stringify(nonce);
  const safeCss = escapeStyleClose(payload.css);
  const safeJs = escapeScriptClose(payload.js);

  return `<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="${WIDGET_SANDBOX_CSP}" />
<style>
${themeCss}
*{box-sizing:border-box;}
html,body{margin:0;padding:10px 12px;background:transparent;color:var(--ink,#3d3527);font-family:var(--font-sans,system-ui,sans-serif);font-size:13px;line-height:1.5;}
button{font:inherit;cursor:pointer;}
${safeCss}
</style>
</head>
<body>
${payload.html}
<script>
(function(){
  const NONCE = ${safeNonceJson};
  const ITEMS = Object.freeze(${safeItemsJson});
  const pending = new Map();
  let seq = 0;
  window.addEventListener("message", function(ev){
    const msg = ev.data;
    if (!msg || typeof msg !== "object" || msg.nonce !== NONCE) return;
    if (msg.type === "iw:assetResponse" && pending.has(msg.requestId)) {
      const entry = pending.get(msg.requestId);
      pending.delete(msg.requestId);
      if (msg.ok && msg.blob) entry.resolve(msg.blob);
      else entry.reject(new Error(msg.error || "asset denied"));
    }
  });
  window.addEventListener("keydown", function(ev){
    if (ev.key === "Escape" && !ev.isComposing && ev.keyCode !== 229) {
      ev.preventDefault();
      parent.postMessage({ type: "iw:escape", nonce: NONCE }, "*");
    }
  });
  window.iwHost = Object.freeze({
    items: ITEMS,
    resize: function(height){
      const numeric = Number(height);
      if (Number.isFinite(numeric)) {
        parent.postMessage({ type: "iw:resize", nonce: NONCE, height: numeric }, "*");
      }
    },
    openItem: function(itemId){
      if (typeof itemId === "string" && itemId.trim()) {
        parent.postMessage({ type: "iw:openItem", nonce: NONCE, itemId: itemId.trim() }, "*");
      }
    },
    runSearch: function(query){
      if (typeof query === "string" && query.trim()) {
        parent.postMessage({ type: "iw:runSearch", nonce: NONCE, query: query.trim() }, "*");
      }
    },
    requestAsset: function(itemId, assetId, thumb){
      return new Promise(function(resolve, reject){
        const requestId = "req-" + (++seq);
        pending.set(requestId, { resolve, reject });
        parent.postMessage({
          type: "iw:requestAsset",
          nonce: NONCE,
          requestId,
          itemId: String(itemId || ""),
          assetId: String(assetId || ""),
          thumb: Boolean(thumb)
        }, "*");
      });
    }
  });
})();
</script>
<script>
try {
${safeJs}
} catch (err) {
  const pre = document.createElement("pre");
  pre.style.color = "#bf5044";
  pre.style.fontSize = "12px";
  pre.textContent = "视图脚本执行异常：" + (err && err.message ? err.message : String(err));
  document.body.appendChild(pre);
}
</script>
</body>
</html>`;
}

/**
 * Track B 零信任即时视图沙箱：
 * - `sandbox="allow-scripts"`（禁止 `allow-same-origin`，独立不透明源）；
 * - 零联网 CSP，无法直连网络、无法访问 Tauri IPC、无法读取主窗口 DOM；
 * - 仅通过每实例 `nonce` 校验的 `postMessage` 白名单与宿主通信，且资产请求严格受限于 `allowedItemIds`。
 */
export function WidgetSandboxFrame({
  title,
  summary,
  payload,
  enabled,
  runtime,
  onEnableWidgets,
  onOpenItem,
  onRunSearch,
}: WidgetSandboxFrameProps) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const [reloadCount, setReloadCount] = useState(0);
  const [collapsed, setCollapsed] = useState(false);
  const [showSource, setShowSource] = useState(false);
  const [height, setHeight] = useState(
    Math.max(MIN_WIDGET_HEIGHT, Math.min(MAX_WIDGET_HEIGHT, payload?.height ?? 280)),
  );

  const nonce = useMemo(
    () => `${generateNonce()}-${reloadCount}`,
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [payload?.widgetId, reloadCount],
  );

  const allowedSet = useMemo(
    () => new Set(payload?.allowedItemIds ?? []),
    [payload?.allowedItemIds],
  );

  const srcDoc = useMemo(() => {
    if (!payload || !enabled) {
      return "";
    }
    return buildSandboxDocument(payload, nonce, readThemeVarsCss());
  }, [payload, enabled, nonce]);

  useEffect(() => {
    if (!payload || !enabled) {
      return;
    }
    const handleMessage = async (event: MessageEvent) => {
      const targetWindow = iframeRef.current?.contentWindow;
      if (!targetWindow || event.source !== targetWindow) {
        return;
      }
      const data = event.data as Record<string, unknown> | null;
      if (!data || typeof data !== "object" || data.nonce !== nonce) {
        return;
      }

      if (data.type === "iw:resize" && typeof data.height === "number") {
        const clamped = Math.max(
          MIN_WIDGET_HEIGHT,
          Math.min(MAX_WIDGET_HEIGHT, Math.round(data.height)),
        );
        setHeight(clamped);
        return;
      }

      if (data.type === "iw:escape") {
        window.dispatchEvent(new CustomEvent("iw:sandbox-escape"));
        return;
      }

      if (data.type === "iw:openItem" && typeof data.itemId === "string") {
        const itemId = data.itemId.trim();
        if (itemId && (allowedSet.size === 0 || allowedSet.has(itemId))) {
          onOpenItem(itemId);
        }
        return;
      }

      if (data.type === "iw:runSearch" && typeof data.query === "string") {
        const query = data.query.trim();
        if (query) {
          // 仅回填搜索框，绝不自动递归触发新一轮 Agent 调用。
          onRunSearch(query);
        }
        return;
      }

      if (
        data.type === "iw:requestAsset" &&
        typeof data.requestId === "string" &&
        typeof data.itemId === "string" &&
        typeof data.assetId === "string"
      ) {
        const requestId = data.requestId;
        const itemId = data.itemId.trim();
        const assetId = data.assetId.trim();
        // 资产代理严格要求 itemId 落在 SQLite 校验过的 allowedItemIds 内。
        if (!allowedSet.has(itemId) || !assetId) {
          targetWindow.postMessage(
            {
              type: "iw:assetResponse",
              nonce,
              requestId,
              ok: false,
              error: "item not in allowedItemIds",
            },
            "*",
          );
          return;
        }
        try {
          const url = buildAssetPreviewUrl(runtime, itemId, assetId, {
            thumb: Boolean(data.thumb),
          });
          const response = await fetch(url);
          if (!response.ok) {
            throw new Error(`status ${response.status}`);
          }
          const blob = await response.blob();
          targetWindow.postMessage(
            { type: "iw:assetResponse", nonce, requestId, ok: true, blob },
            "*",
          );
        } catch {
          targetWindow.postMessage(
            {
              type: "iw:assetResponse",
              nonce,
              requestId,
              ok: false,
              error: "failed to load local asset",
            },
            "*",
          );
        }
      }
    };

    const listener = (event: MessageEvent) => {
      void handleMessage(event);
    };
    window.addEventListener("message", listener);
    return () => {
      window.removeEventListener("message", listener);
    };
  }, [payload, enabled, nonce, allowedSet, runtime, onOpenItem, onRunSearch]);

  // 占位槽或用户关闭即时沙箱时的优雅降级
  if (!payload || !enabled) {
    return (
      <section className="widget-sandbox-card is-fallback" aria-label={title}>
        <header className="widget-sandbox-header">
          <div className="widget-sandbox-title">
            <span className="widget-sandbox-badge">✦ 扩展视图槽位</span>
            <strong>{title}</strong>
          </div>
          {payload && !enabled && onEnableWidgets ? (
            <button
              type="button"
              className="ghost-button compact-btn"
              onClick={onEnableWidgets}
            >
              启用离线沙箱渲染
            </button>
          ) : null}
        </header>
        {summary ? <p className="widget-sandbox-summary">{summary}</p> : null}
        {payload && !enabled ? (
          <p className="widget-sandbox-note">
            当前已关闭 Agent 即时生成视图（离线沙箱），已为你保留文本摘要。
          </p>
        ) : null}
      </section>
    );
  }

  return (
    <section
      className="widget-sandbox-card"
      aria-label={`即时生成视图：${title}`}
    >
      <header className="widget-sandbox-header">
        <div className="widget-sandbox-title">
          <span className="widget-sandbox-badge">
            ✦ Agent 即时生成视图 · 离线沙箱
          </span>
          <strong>{title}</strong>
        </div>
        <div className="widget-sandbox-actions">
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setShowSource((current) => !current)}
          >
            {showSource ? "隐藏源码" : "查看源码"}
          </button>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setReloadCount((count) => count + 1)}
          >
            重新加载
          </button>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => setCollapsed((current) => !current)}
          >
            {collapsed ? "展开" : "折叠"}
          </button>
        </div>
      </header>

      {summary ? <p className="widget-sandbox-summary">{summary}</p> : null}

      {!collapsed ? (
        <iframe
          key={nonce}
          ref={iframeRef}
          className="widget-sandbox-iframe"
          title={title}
          sandbox="allow-scripts"
          referrerPolicy="no-referrer"
          srcDoc={srcDoc}
          style={{ height: `${height}px` }}
        />
      ) : null}

      {showSource ? (
        <div className="widget-source-inspector">
          <pre>
            <code>{`<!-- HTML -->\n${payload.html}\n\n/* CSS */\n${payload.css}\n\n// JS\n${payload.js}`}</code>
          </pre>
        </div>
      ) : null}
    </section>
  );
}
