/** 是否运行在 Tauri WebView 中。浏览器预览与 Vitest 均返回 false。 */
export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  return "__TAURI_INTERNALS__" in window;
}

/** 触发原生窗口拖动；需要调用窗口具备 core:window:allow-start-dragging。 */
export async function startFloatingWindowDrag(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().startDragging();
}
