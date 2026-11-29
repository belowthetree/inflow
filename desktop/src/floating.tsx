import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createDesktopBridge } from "./bridge/createDesktopBridge";
import { FloatingBall } from "./floating/FloatingBall";
import { applyInitialTheme } from "./lib/theme";
import "./styles.css";

applyInitialTheme();

const bridge = createDesktopBridge({
  seedMockData: false,
  onOpenMainWindow: () => {
    // 仅浏览器开发预览使用；Tauri 中由 Rust 命令负责唤起主窗口。
    window.open(new URL("./", window.location.href).toString(), "infoworld-main");
  },
});

const container = document.getElementById("root");
if (!container) {
  throw new Error("缺少 #root 挂载节点");
}

createRoot(container).render(
  <StrictMode>
    <FloatingBall bridge={bridge} />
  </StrictMode>,
);
