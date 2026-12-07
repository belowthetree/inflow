import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";

export const MAX_DROP_FILES = 20;

export interface DroppedCaptureSummary {
  captured: number;
  filesCaptured: number;
  foldersCaptured: number;
  deduplicatedFolders: number;
  failed: number;
  skipped: number;
  items: LibraryItem[];
  firstError: string | null;
}

/**
 * 逐个收入拖放或原生选择器选中的本机路径（自动分流文件与文件夹）。
 *
 * 单个路径失败不会阻断其余路径的收入，并保留首个可读错误信息供界面提示。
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
  let filesCaptured = 0;
  let foldersCaptured = 0;
  let deduplicatedFolders = 0;
  let failed = 0;
  let firstError: string | null = null;
  const items: LibraryItem[] = [];

  for (const path of selected) {
    try {
      if (typeof bridge.capturePath === "function") {
        const result = await bridge.capturePath(path);
        captured += 1;
        if (result.kind === "folder") {
          foldersCaptured += 1;
          if (result.deduplicated) {
            deduplicatedFolders += 1;
          }
        } else {
          filesCaptured += 1;
        }
        items.push(result.item);
      } else {
        const result = await bridge.captureFile(path);
        captured += 1;
        filesCaptured += 1;
        items.push(result.item);
      }
    } catch (error) {
      failed += 1;
      if (firstError === null) {
        firstError = describeError(error, "收入失败，请稍后重试。");
      }
    }
  }

  return {
    captured,
    filesCaptured,
    foldersCaptured,
    deduplicatedFolders,
    failed,
    skipped,
    items,
    firstError,
  };
}

/** 根据混合拖放结果生成可读的中文反馈文案。 */
export function formatDroppedCaptureMessage(
  summary: DroppedCaptureSummary,
  compact = false,
): string | null {
  if (summary.captured === 0) {
    return null;
  }
  const skippedHint =
    !compact && summary.skipped > 0
      ? `（已忽略超出的 ${summary.skipped} 项）`
      : "";

  if (summary.foldersCaptured === 1 && summary.filesCaptured === 0) {
    const folderTitle = summary.items[0]?.title?.trim() || "文件夹";
    if (summary.deduplicatedFolders === 1) {
      return compact
        ? "已在库中，检查变更"
        : `文件夹「${folderTitle}」已在库中，正在检查变更${skippedHint}`;
    }
    return compact
      ? `已收入文件夹`
      : `已收入文件夹「${folderTitle}」，后台分析中${skippedHint}`;
  }

  if (summary.foldersCaptured > 0 && summary.filesCaptured > 0) {
    return compact
      ? `已收入 ${summary.foldersCaptured} 文件夹、${summary.filesCaptured} 文件`
      : `已收入 ${summary.foldersCaptured} 个文件夹、${summary.filesCaptured} 个文件，后台分析中${skippedHint}`;
  }

  if (summary.foldersCaptured > 1) {
    return compact
      ? `已收入 ${summary.foldersCaptured} 个文件夹`
      : `已收入 ${summary.foldersCaptured} 个文件夹，后台分析中${skippedHint}`;
  }

  return compact
    ? `已收入 ${summary.filesCaptured} 个文件`
    : `已收入 ${summary.filesCaptured} 个文件，后台解析中${skippedHint}`;
}
