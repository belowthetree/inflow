import { fileURLToPath, URL } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

const mainHtml = fileURLToPath(new URL("./index.html", import.meta.url));
const floatingHtml = fileURLToPath(new URL("./floating.html", import.meta.url));
const quickSearchHtml = fileURLToPath(
  new URL("./quick-search.html", import.meta.url),
);
const captureOverlayHtml = fileURLToPath(
  new URL("./capture-overlay.html", import.meta.url),
);

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/target/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    target: "chrome105",
    rollupOptions: {
      input: {
        main: mainHtml,
        floating: floatingHtml,
        quickSearch: quickSearchHtml,
        captureOverlay: captureOverlayHtml,
      },
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    setupFiles: "./src/test/setup.ts",
    css: true,
    restoreMocks: true,
  },
});
