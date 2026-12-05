import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { applyInitialTheme } from "./lib/theme";
import "./styles.css";
import "./library-workspace.css";
import "./search-workspace.css";

applyInitialTheme();

const bridge = createDesktopBridge({
  seedMockData: true,
  mockLatencyMs: 140,
});

const container = document.getElementById("root");
if (!container) {
  throw new Error("缺少 #root 挂载节点");
}

createRoot(container).render(
  <StrictMode>
    <App bridge={bridge} />
  </StrictMode>,
);
