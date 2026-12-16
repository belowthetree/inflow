import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { CaptureOverlayApp } from "./capture-overlay/CaptureOverlayApp";
import { applyInitialLocale, hydrateLocaleFromBridge, t } from "./i18n";
import { applyInitialTheme } from "./lib/theme";
import "./styles.css";
import "./styles/capture-overlay.css";

applyInitialTheme();
applyInitialLocale("capture-overlay");

const bridge = createDesktopBridge({
  seedMockData: false,
  mockLatencyMs: 0,
});
hydrateLocaleFromBridge(bridge, "capture-overlay");

const container = document.getElementById("root");
if (!container) {
  throw new Error(t("shell.missingRoot"));
}

createRoot(container).render(
  <StrictMode>
    <CaptureOverlayApp bridge={bridge} />
  </StrictMode>,
);
