import { describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { CaptureFileResult, LibraryItem } from "../bridge/types";
import { MAX_DROP_FILES, captureDroppedPaths } from "./fileDrop";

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
});
