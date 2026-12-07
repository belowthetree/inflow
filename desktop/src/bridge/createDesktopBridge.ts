import type { DesktopBridge } from "./DesktopBridge";
import type { QuickSearchHandoff } from "./types";
import { MockDesktopBridge } from "./MockDesktopBridge";
import { TauriDesktopBridge } from "./TauriDesktopBridge";
import { isTauriRuntime } from "../platform/tauriWindow";

export interface CreateDesktopBridgeOptions {
  /** 仅供开发预览；测试和生产应按需关闭示例数据。 */
  seedMockData?: boolean;
  mockLatencyMs?: number;
  onOpenMainWindow?: () => void;
  onHideQuickSearch?: () => void;
  onHandoffQuickSearch?: (input: QuickSearchHandoff) => void;
}

/**
 * 根据运行环境选择桥接实现：
 * - Tauri WebView -> TauriDesktopBridge（连接真实本地核心，失败时抛错）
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
    onHideQuickSearch: options.onHideQuickSearch,
    onHandoffQuickSearch: options.onHandoffQuickSearch,
  });
}
