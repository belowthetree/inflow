import { describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  CaptureFileResult,
  CapturePathResult,
  LibraryItem,
} from "../bridge/types";
import {
  MAX_DROP_FILES,
  captureDroppedPaths,
  formatDroppedCaptureMessage,
} from "./fileDrop";

const item = {
  id: "item-1",
  title: "report.pdf",
  primaryType: "document",
  content: "",
  tags: [],
  source: { kind: "file", label: "report.pdf", location: "C:\\docs\\report.pdf" },
  securityLevel: "normal",
  cloudPolicy: "local_only",
  hasSecret: false,
  saveMode: "managed",
  createdAt: "2026-11-26T12:00:00.000000+00:00",
  updatedAt: "2026-11-26T12:00:00.000000+00:00",
  revision: 1,
} satisfies LibraryItem;

function resultFor(id: string): CaptureFileResult {
  return { item: { ...item, id }, jobId: `job-${id}` };
}

function bridgeWith(
  captureFile: (path: string) => Promise<CaptureFileResult>,
): DesktopBridge {
  return { captureFile } as unknown as DesktopBridge;
}

describe("captureDroppedPaths", () => {
  it("逐个收入去重后的文件并保留结果顺序", async () => {
    const captureFile = vi.fn(async (path: string) => resultFor(path));
    const bridge = bridgeWith(captureFile);

    const summary = await captureDroppedPaths(bridge, [
      "C:\\docs\\a.pdf",
      " C:\\docs\\b.docx ",
      "C:\\docs\\a.pdf",
    ]);

    expect(captureFile).toHaveBeenCalledTimes(2);
    expect(captureFile).toHaveBeenNthCalledWith(1, "C:\\docs\\a.pdf");
    expect(captureFile).toHaveBeenNthCalledWith(2, "C:\\docs\\b.docx");
    expect(summary.captured).toBe(2);
    expect(summary.failed).toBe(0);
    expect(summary.skipped).toBe(0);
    expect(summary.items.map((entry) => entry.id)).toEqual([
      "C:\\docs\\a.pdf",
      "C:\\docs\\b.docx",
    ]);
  });

  it("单个文件失败不影响其余文件，并返回首个错误", async () => {
    const captureFile = vi.fn(async (path: string) => {
      if (path.endsWith(".pdf")) {
        throw new DesktopBridgeError("PDF 无法解析", "invalid_input");
      }
      return resultFor(path);
    });

    const summary = await captureDroppedPaths(
      bridgeWith(captureFile),
      ["C:\\docs\\broken.pdf", "C:\\docs\\ok.html"],
    );

    expect(summary.captured).toBe(1);
    expect(summary.failed).toBe(1);
    expect(summary.firstError).toBe("PDF 无法解析");
    expect(summary.items).toHaveLength(1);
  });

  it("限制一次拖放的文件数量并报告忽略数量", async () => {
    const captureFile = vi.fn(async (path: string) => resultFor(path));
    const paths = Array.from(
      { length: MAX_DROP_FILES + 3 },
      (_, index) => `C:\\docs\\${index}.txt`,
    );

    const summary = await captureDroppedPaths(bridgeWith(captureFile), paths);

    expect(captureFile).toHaveBeenCalledTimes(MAX_DROP_FILES);
    expect(summary.captured).toBe(MAX_DROP_FILES);
    expect(summary.skipped).toBe(3);
  });

  it("优先通过 capturePath 区分文件、文件夹与重复拖入并生成中文文案", async () => {
    const capturePath = vi.fn(async (path: string): Promise<CapturePathResult> => {
      if (path.endsWith("InfoWorld")) {
        return {
          kind: "folder",
          item: {
            ...item,
            id: "folder-1",
            title: "InfoWorld",
            primaryType: "folder",
            format: "folder",
            source: { kind: "folder", label: "InfoWorld", location: path },
            cloudPolicy: "cloud_allowed",
            saveMode: "reference",
          },
          jobId: "job-folder-1",
          deduplicated: false,
        };
      }
      if (path.endsWith("DupDir")) {
        return {
          kind: "folder",
          item: {
            ...item,
            id: "folder-dup",
            title: "DupDir",
            primaryType: "folder",
            format: "folder",
            source: { kind: "folder", label: "DupDir", location: path },
            cloudPolicy: "cloud_allowed",
            saveMode: "reference",
          },
          jobId: "job-folder-dup",
          deduplicated: true,
        };
      }
      return {
        kind: "file",
        item: { ...item, id: path },
        jobId: `job-${path}`,
        deduplicated: false,
      };
    });
    const bridge = { capturePath } as unknown as DesktopBridge;

    const mixed = await captureDroppedPaths(bridge, [
      "E:\\Project\\InfoWorld",
      "C:\\docs\\spec.pdf",
    ]);
    expect(mixed.foldersCaptured).toBe(1);
    expect(mixed.filesCaptured).toBe(1);
    expect(formatDroppedCaptureMessage(mixed)).toBe(
      "已收入 1 个文件夹、1 个文件，后台分析中",
    );

    const dup = await captureDroppedPaths(bridge, ["E:\\Project\\DupDir"]);
    expect(dup.deduplicatedFolders).toBe(1);
    expect(formatDroppedCaptureMessage(dup)).toBe(
      "文件夹「DupDir」已在库中，正在检查变更",
    );
    expect(formatDroppedCaptureMessage(dup, true)).toBe("已在库中，检查变更");
  });
});
