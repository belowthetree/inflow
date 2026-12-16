import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { applyInitialLocale, hydrateLocaleFromBridge, t } from "./i18n";
import { applyInitialTheme } from "./lib/theme";
import { QuickSearchApp } from "./quick-search/QuickSearchApp";
import "./styles.css";
import "./search-workspace.css";

applyInitialTheme();
applyInitialLocale("quick-search");

const bridge = createDesktopBridge({
  seedMockData: true,
  mockLatencyMs: 90,
  onOpenMainWindow: () => {
    window.open(new URL("./", window.location.href).toString(), "inflow-main");
  },
});
hydrateLocaleFromBridge(bridge, "quick-search");

const container = document.getElementById("root");
if (!container) {
  throw new Error(t("shell.missingRoot"));
}

createRoot(container).render(
  <StrictMode>
    <QuickSearchApp bridge={bridge} />
  </StrictMode>,
);
