import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { CaptureOverlayApp } from "./capture-overlay/CaptureOverlayApp";
import { applyInitialTheme } from "./lib/theme";
import "./styles.css";
import "./styles/capture-overlay.css";

applyInitialTheme();

const bridge = createDesktopBridge({
  seedMockData: false,
  mockLatencyMs: 0,
});

const container = document.getElementById("root");
if (!container) {
  throw new Error("缺少 #root 挂载节点");
}

createRoot(container).render(
  <StrictMode>
    <CaptureOverlayApp bridge={bridge} />
  </StrictMode>,
);
