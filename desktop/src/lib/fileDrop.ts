import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { LibraryItem } from "../bridge/types";
import { t } from "../i18n";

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
        firstError = describeError(error, t("capture.drop.failFallback"));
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
      ? t("capture.drop.skippedHint", { count: summary.skipped })
      : "";

  if (summary.foldersCaptured === 1 && summary.filesCaptured === 0) {
    const folderTitle = summary.items[0]?.title?.trim() || t("type.folder");
    if (summary.deduplicatedFolders === 1) {
      return compact
        ? t("capture.drop.folderDedupCompact")
        : t("capture.drop.folderDedup", {
            title: folderTitle,
            skipped: skippedHint,
          });
    }
    return compact
      ? t("capture.drop.folderOneCompact")
      : t("capture.drop.folderOne", {
          title: folderTitle,
          skipped: skippedHint,
        });
  }

  if (summary.foldersCaptured > 0 && summary.filesCaptured > 0) {
    return compact
      ? t("capture.drop.mixedCompact", {
          folders: summary.foldersCaptured,
          files: summary.filesCaptured,
        })
      : t("capture.drop.mixed", {
          folders: summary.foldersCaptured,
          files: summary.filesCaptured,
          skipped: skippedHint,
        });
  }

  if (summary.foldersCaptured > 1) {
    return compact
      ? t("capture.drop.foldersCompact", { count: summary.foldersCaptured })
      : t("capture.drop.folders", {
          count: summary.foldersCaptured,
          skipped: skippedHint,
        });
  }

  return compact
    ? t("capture.drop.filesCompact", { count: summary.filesCaptured })
    : t("capture.drop.files", {
        count: summary.filesCaptured,
        skipped: skippedHint,
      });
}
