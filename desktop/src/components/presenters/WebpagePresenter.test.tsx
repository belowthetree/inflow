import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type { LibraryItem } from "../../bridge/types";
import { buildAssetPreviewUrl } from "../../lib/assetUrl";
import { createBridgeStub } from "../../test/bridgeStub";
import { FormatContentViewer } from "./FormatContentViewer";

const ITEM_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19c01";
const IMG_1 = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19d01";
const IMG_2 = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19d02";

function makeWebpageItem(overrides: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: ITEM_ID,
    title: "Rust 异步运行时深潜",
    primaryType: "webpage",
    content: "# Rust 异步运行时深潜\n\n这里记录抓取后的纯净 Markdown 正文。",
    summary: "梳理异步任务调度器与唤醒机制的工程实践总结。",
    tags: ["Rust", "架构"],
    category: "研发文档",
    format: "html",
    source: {
      kind: "url",
      label: "docs.example.org",
      location: "https://docs.example.org/async-runtime",
    },
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    hasSecret: false,
    saveMode: "inline",
    assetPreview: {
      assetId: IMG_1,
      mimeType: "image/png",
      originalName: "cover.png",
      sizeBytes: 32_768,
      previewKind: "image",
    },
    mediaAssets: [
      {
        assetId: IMG_1,
        mimeType: "image/png",
        originalName: "cover.png",
        sizeBytes: 32_768,
        previewKind: "image",
      },
      {
        assetId: IMG_2,
        mimeType: "image/jpeg",
        originalName: "diagram.jpg",
        sizeBytes: 48_000,
        previewKind: "image",
      },
    ],
    createdAt: "2026-12-13T08:00:00.000Z",
    updatedAt: "2026-12-13T08:05:00.000Z",
    revision: 2,
    ...overrides,
  };
}

describe("WebpagePresenter 网页快照详情查看器", () => {
  it("优先走网页快照查看器（不退化为单图资产），展示摘要、多图画廊 Lightbox 与打开原网页", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(window.navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const bridge = createBridgeStub();
    const item = makeWebpageItem();

    render(
      <FormatContentViewer
        item={item}
        runtime="tauri"
        bridge={bridge}
      />,
    );

    const region = screen.getByRole("region", { name: "网页快照预览" });
    expect(region).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "图片预览" })).toBeNull();
    expect(screen.getByText("docs.example.org")).toBeInTheDocument();
    expect(
      screen.getByText("梳理异步任务调度器与唤醒机制的工程实践总结。"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("这里记录抓取后的纯净 Markdown 正文。"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "打开原网页 ↗" }));
    await waitFor(() =>
      expect(bridge.openItemUrl).toHaveBeenCalledWith({ itemId: ITEM_ID }),
    );

    fireEvent.click(screen.getByRole("button", { name: "复制链接" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(
        "https://docs.example.org/async-runtime",
      ),
    );

    const firstThumb = screen.getByRole("button", {
      name: "查看图片 1：cover.png",
    });
    const firstImg = firstThumb.querySelector("img");
    expect(firstImg).toHaveAttribute(
      "src",
      buildAssetPreviewUrl("tauri", ITEM_ID, IMG_1, {
        thumb: true,
        label: "cover.png",
      }),
    );

    // 打开 Lightbox 并支持键盘切换上一张/下一张与 Esc 关闭
    fireEvent.click(firstThumb);
    const dialog = screen.getByRole("dialog", { name: "网页图片预览：cover.png" });
    expect(dialog).toHaveTextContent("cover.png（1 / 2）");

    fireEvent.keyDown(window, { key: "ArrowRight" });
    expect(
      screen.getByRole("dialog", { name: "网页图片预览：diagram.jpg" }),
    ).toHaveTextContent("diagram.jpg（2 / 2）");

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("非 HTTP(S) 协议的异常位置不渲染跳转按钮或超链接", () => {
    const bridge: DesktopBridge = createBridgeStub();
    const item = makeWebpageItem({
      assetPreview: undefined,
      mediaAssets: undefined,
      source: {
        kind: "url",
        label: "unsafe",
        location: "javascript:alert(1)",
      },
    });

    render(
      <FormatContentViewer item={item} runtime="mock" bridge={bridge} />,
    );

    expect(screen.queryByRole("button", { name: "打开原网页 ↗" })).toBeNull();
    expect(screen.queryByRole("link", { name: "打开原网页 ↗" })).toBeNull();
  });

  it("渲染网页变更监控的 Change Summary 标题、diff 增删高亮行与列表", () => {
    const bridge = createBridgeStub();
    const item = makeWebpageItem({
      format: "markdown",
      assetPreview: undefined,
      mediaAssets: undefined,
      content: [
        "### Change Summary (+1 / -1 lines)",
        "",
        "```diff",
        "- Old maintenance notice.",
        "+ Major release v2.5 deployed cleanly.",
        "```",
        "",
        "---",
        "",
        "- Initial operational status line.",
        "- Major release v2.5 deployed cleanly.",
      ].join("\n"),
    });

    const { container } = render(
      <FormatContentViewer item={item} runtime="tauri" bridge={bridge} />,
    );

    expect(container.querySelector(".format-viewer-webpage")).not.toBeNull();
    expect(
      screen.getByRole("heading", { name: "Change Summary (+1 / -1 lines)" }),
    ).toBeInTheDocument();
    const addedLine = container.querySelector(".md-diff-add");
    const removedLine = container.querySelector(".md-diff-del");
    expect(addedLine).toHaveTextContent(
      "+ Major release v2.5 deployed cleanly.",
    );
    expect(removedLine).toHaveTextContent("- Old maintenance notice.");
    expect(container.querySelectorAll("ul.md-list li")).toHaveLength(2);
  });
});
