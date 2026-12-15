import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LibraryItem } from "../../bridge/types";
import { setPlatformOverrideForTest } from "../../lib/platform";
import { createBridgeStub } from "../../test/bridgeStub";
import { FormatContentViewer } from "./FormatContentViewer";

const ITEM_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e01";
const ASSET_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e02";

function makePdfItem(sizeBytes = 256_000): LibraryItem {
  return {
    id: ITEM_ID,
    title: "macOS 技术方案",
    primaryType: "document",
    content: "这是 PDF 解析后的正文内容。",
    summary: "一份 PDF 文档。",
    tags: ["PDF"],
    category: "研发文档",
    format: "pdf",
    source: {
      kind: "file",
      label: "plan.pdf",
      location: "/Users/zgg/Documents/plan.pdf",
    },
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    hasSecret: false,
    saveMode: "inline",
    assetPreview: {
      assetId: ASSET_ID,
      mimeType: "application/pdf",
      originalName: "plan.pdf",
      sizeBytes,
      previewKind: "pdf",
    },
    createdAt: "2026-12-15T08:00:00.000Z",
    updatedAt: "2026-12-15T08:05:00.000Z",
    revision: 1,
  };
}

describe("PdfPresenter WKWebView PDF 原件预览与兜底", () => {
  const originalFetch = globalThis.fetch;
  const originalCreateObjectUrl = URL.createObjectURL;
  const originalRevokeObjectUrl = URL.revokeObjectURL;

  afterEach(() => {
    setPlatformOverrideForTest(null);
    globalThis.fetch = originalFetch;
    URL.createObjectURL = originalCreateObjectUrl;
    URL.revokeObjectURL = originalRevokeObjectUrl;
    vi.restoreAllMocks();
  });

  it("macOS 下将原件通过受控 fetch 转为 Blob URL 嵌入，并在切回文本模式后释放 Object URL", async () => {
    setPlatformOverrideForTest("macos");
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      blob: async () => new Blob(["%PDF-1.7"], { type: "application/pdf" }),
    });
    const createObjectUrl = vi.fn().mockReturnValue("blob:pdf-preview-1");
    const revokeObjectUrl = vi.fn();
    globalThis.fetch = fetchMock as typeof globalThis.fetch;
    URL.createObjectURL = createObjectUrl;
    URL.revokeObjectURL = revokeObjectUrl;

    const bridge = createBridgeStub();
    render(
      <FormatContentViewer
        item={makePdfItem()}
        runtime="tauri"
        bridge={bridge}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "原件预览" }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        `inflow-asset://localhost/${ITEM_ID}/${ASSET_ID}`,
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      );
    });

    const objectEl = await waitFor(() => {
      const found = document.querySelector("object[type='application/pdf']");
      expect(found).not.toBeNull();
      return found as HTMLObjectElement;
    });
    expect(objectEl.getAttribute("data")).toBe("blob:pdf-preview-1");

    fireEvent.click(screen.getByRole("button", { name: "解析文本" }));
    await waitFor(() => {
      expect(revokeObjectUrl).toHaveBeenCalledWith("blob:pdf-preview-1");
    });
  });

  it("macOS 下超过 32 MB 的 PDF 跳过内嵌 fetch 并提供默认程序打开按钮", async () => {
    setPlatformOverrideForTest("macos");
    const fetchMock = vi.fn();
    globalThis.fetch = fetchMock as typeof globalThis.fetch;

    const bridge = createBridgeStub();
    render(
      <FormatContentViewer
        item={makePdfItem(40 * 1024 * 1024)}
        runtime="tauri"
        bridge={bridge}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "原件预览" }));

    expect(
      await screen.findByText(/该 PDF 体积超过 32 MB/),
    ).toBeInTheDocument();
    expect(fetchMock).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "用系统默认程序预览" }));
    await waitFor(() => {
      expect(bridge.openItemWithDefaultApp).toHaveBeenCalledWith({
        itemId: ITEM_ID,
      });
    });
  });
});
