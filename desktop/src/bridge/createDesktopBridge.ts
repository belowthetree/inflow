import type { DesktopBridge } from "./DesktopBridge";
import { MockDesktopBridge } from "./MockDesktopBridge";
import { TauriDesktopBridge } from "./TauriDesktopBridge";
import { isTauriRuntime } from "../platform/tauriWindow";

export interface CreateDesktopBridgeOptions {
  /** 仅供开发预览；测试和生产应按需关闭示例数据。 */
  seedMockData?: boolean;
  mockLatencyMs?: number;
  onOpenMainWindow?: () => void;
}

/**
 * 根据运行环境选择桥接实现：
 * - Tauri WebView -> TauriDesktopBridge（IPC 占位，会显式报错直到核心接入）
 * - 普通浏览器 / 测试 -> MockDesktopBridge（纯内存，不持久化）
 */
export function createDesktopBridge(
  options: CreateDesktopBridgeOptions = {},
): DesktopBridge {
  if (isTauriRuntime()) {
    return new TauriDesktopBridge();
  }
  return new MockDesktopBridge({
    seed: options.seedMockData ?? true,
    latencyMs: options.mockLatencyMs ?? 120,
    onOpenMainWindow: options.onOpenMainWindow,
  });
}
