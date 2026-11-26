/** 是否运行在 Tauri WebView 中。浏览器预览与 Vitest 均返回 false。 */
export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  return "__TAURI_INTERNALS__" in window;
}

export const FLOATING_WINDOW_SIZE = {
  collapsed: { width: 96, height: 96 },
  expanded: { width: 372, height: 324 },
} as const;

/**
 * 悬浮球展开/收起时调整原生窗口大小。
 * 非 Tauri 环境直接返回，让浏览器预览可以完整渲染面板。
 */
export async function resizeFloatingWindow(expanded: boolean): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  const { getCurrentWindow, LogicalSize } = await import(
    "@tauri-apps/api/window"
  );
  const size = expanded
    ? FLOATING_WINDOW_SIZE.expanded
    : FLOATING_WINDOW_SIZE.collapsed;
  await getCurrentWindow().setSize(new LogicalSize(size.width, size.height));
}

/** 触发原生窗口拖动；需要调用窗口具备 core:window:allow-start-dragging。 */
export async function startFloatingWindowDrag(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  await getCurrentWindow().startDragging();
}
