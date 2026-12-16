import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { applyInitialLocale, hydrateLocaleFromBridge, t } from "./i18n";
import { applyInitialTheme } from "./lib/theme";
import "./styles.css";
import "./library-workspace.css";
import "./search-workspace.css";

applyInitialTheme();
applyInitialLocale("main");

const bridge = createDesktopBridge({
  seedMockData: true,
  mockLatencyMs: 140,
});
hydrateLocaleFromBridge(bridge, "main");

const container = document.getElementById("root");
if (!container) {
  throw new Error(t("shell.missingRoot"));
}

createRoot(container).render(
  <StrictMode>
    <App bridge={bridge} />
  </StrictMode>,
);
