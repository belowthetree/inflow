import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { DesktopBridgeError } from "../bridge/DesktopBridge";
import type { CaptureFileResult, LibraryItem } from "../bridge/types";

const { listeners } = vi.hoisted(() => ({
  listeners: [] as Array<(event: unknown) => void>,
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async (handler: (event: unknown) => void) => {
      listeners.push(handler);
      return () => {
        const index = listeners.indexOf(handler);
        if (index >= 0) {
          listeners.splice(index, 1);
        }
      };
    },
  }),
}));

// Imported after the mock declaration so the hook sees the fake webview.
import { useFileDrop } from "./useFileDrop";

const fileItem: LibraryItem = {
  id: "file-1",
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
};

const captureResult: CaptureFileResult = { item: fileItem, jobId: "job-1" };

function makeBridge(
  captureFile: (path: string) => Promise<CaptureFileResult>,
): DesktopBridge {
  return {
    info: {
      runtime: "tauri",
      bridgeName: "TestBridge",
      storage: "local-core",
      persistence: true,
      description: "测试拖放",
    },
    captureText: vi.fn(),
    captureFile,
    searchItems: vi.fn(),
    getItem: vi.fn(),
    openMainWindow: vi.fn(),
  } as unknown as DesktopBridge;
}

function Harness({
  bridge,
  onCaptured,
}: {
  bridge: DesktopBridge;
  onCaptured: (items: LibraryItem[]) => void;
}) {
  const drop = useFileDrop(bridge, onCaptured);
  return (
    <div>
      <span data-testid="active">{String(drop.active)}</span>
      <span data-testid="message">{drop.message ?? ""}</span>
      <span data-testid="error">{drop.error ?? ""}</span>
    </div>
  );
}

async function waitForListener(): Promise<(event: unknown) => void> {
  await waitFor(() => expect(listeners.length).toBeGreaterThan(0));
  return listeners[listeners.length - 1]!;
}

describe("useFileDrop", () => {
  beforeEach(() => {
    listeners.length = 0;
  });

  it("悬停时显示投放层，拖入文件后逐个收入并回调刷新", async () => {
    const captureFile = vi.fn(async () => captureResult);
    const onCaptured = vi.fn();
    render(<Harness bridge={makeBridge(captureFile)} onCaptured={onCaptured} />);
    const listener = await waitForListener();

    act(() => {
      listener({
        payload: { type: "enter", paths: [], position: { x: 0, y: 0 } },
      });
    });
    expect(screen.getByTestId("active")).toHaveTextContent("true");

    await act(async () => {
      listener({
        payload: {
          type: "drop",
          paths: ["C:\\docs\\report.pdf"],
          position: { x: 0, y: 0 },
        },
      });
    });

    expect(screen.getByTestId("active")).toHaveTextContent("false");
    expect(captureFile).toHaveBeenCalledWith("C:\\docs\\report.pdf");
    await waitFor(() =>
      expect(screen.getByTestId("message")).toHaveTextContent(
        "已收入 1 个文件",
      ),
    );
    expect(onCaptured).toHaveBeenCalledWith([fileItem]);
  });

  it("收入失败时显示错误且不标记成功", async () => {
    const captureFile = vi.fn(async () => {
      throw new DesktopBridgeError("文件不存在或无法读取。", "invalid_input");
    });
    const onCaptured = vi.fn();
    render(<Harness bridge={makeBridge(captureFile)} onCaptured={onCaptured} />);
    const listener = await waitForListener();

    await act(async () => {
      listener({
        payload: {
          type: "drop",
          paths: ["C:\\docs\\missing.pdf"],
          position: { x: 0, y: 0 },
        },
      });
    });

    await waitFor(() =>
      expect(screen.getByTestId("error")).toHaveTextContent(
        "文件不存在或无法读取。",
      ),
    );
    expect(screen.getByTestId("message")).toHaveTextContent("");
    expect(onCaptured).not.toHaveBeenCalled();
  });
});
