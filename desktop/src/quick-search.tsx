import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { applyInitialTheme } from "./lib/theme";
import { QuickSearchApp } from "./quick-search/QuickSearchApp";
import "./styles.css";
import "./search-workspace.css";

applyInitialTheme();

const bridge = createDesktopBridge({
  seedMockData: true,
  mockLatencyMs: 90,
  onOpenMainWindow: () => {
    window.open(new URL("./", window.location.href).toString(), "infoworld-main");
  },
});

const container = document.getElementById("root");
if (!container) {
  throw new Error("缺少 #root 挂载节点");
}

createRoot(container).render(
  <StrictMode>
    <QuickSearchApp bridge={bridge} />
  </StrictMode>,
);
