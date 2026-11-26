import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";

export const MAX_DROP_FILES = 20;

export interface DroppedCaptureSummary {
  captured: number;
  failed: number;
  skipped: number;
  items: LibraryItem[];
  firstError: string | null;
}

/**
 * Capture dropped file paths one by one.
 *
 * The desktop never sends a directory or a wildcard: each path is a file the
 * user explicitly dropped on the window.  Failures are counted per file so one
 * unsupported file does not hide the successful captures.
 */
export async function captureDroppedPaths(
  bridge: DesktopBridge,
  paths: string[],
  options: { maxFiles?: number } = {},
): Promise<DroppedCaptureSummary> {
  const limit = Math.max(1, options.maxFiles ?? MAX_DROP_FILES);
  const unique = [...new Set(paths.map((path) => path.trim()).filter(Boolean))];
  const selected = unique.slice(0, limit);
  const skipped = unique.length - selected.length;

  let captured = 0;
  let failed = 0;
  let firstError: string | null = null;
  const items: LibraryItem[] = [];

  for (const path of selected) {
    try {
      const result = await bridge.captureFile(path);
      captured += 1;
      items.push(result.item);
    } catch (error) {
      failed += 1;
      if (firstError === null) {
        firstError = describeError(error, "文件收入失败，请稍后重试。");
      }
    }
  }

  return { captured, failed, skipped, items, firstError };
}
