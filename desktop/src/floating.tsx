import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { FloatingBall } from "./floating/FloatingBall";
import { applyInitialLocale, hydrateLocaleFromBridge, t } from "./i18n";
import { applyInitialTheme } from "./lib/theme";
import "./styles.css";

applyInitialTheme();
applyInitialLocale("floating");

const bridge = createDesktopBridge({
  seedMockData: false,
  onOpenMainWindow: () => {
    // 仅浏览器开发预览使用；Tauri 中由 Rust 命令负责唤起主窗口。
    window.open(new URL("./", window.location.href).toString(), "inflow-main");
  },
});
hydrateLocaleFromBridge(bridge, "floating");

const container = document.getElementById("root");
if (!container) {
  throw new Error(t("shell.missingRoot"));
}

createRoot(container).render(
  <StrictMode>
    <FloatingBall bridge={bridge} />
  </StrictMode>,
);
