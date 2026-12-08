import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { HybridSearchHit } from "../../bridge/types";
import { resolvePresenterKind } from "./formatRegistry";
import { SearchResultFeed } from "./SearchResultFeed";

function makeHit(overrides: Partial<HybridSearchHit> = {}): HybridSearchHit {
  return {
    itemId: "item-1",
    documentId: "doc-1",
    chunkId: "chunk-1",
    title: "测试条目",
    primaryType: "note",
    category: "工作",
    tags: ["设计"],
    snippet: "正文摘录片段",
    score: 0.9,
    updatedAt: "2026-12-05T10:00:00.000Z",
    sourceLocator: null,
    cloudPolicy: "local_only",
    securityLevel: "normal",
    hasSecret: false,
    ...overrides,
  };
}

describe("formatRegistry & SearchResultFeed 多格式展示", () => {
  it("密码条目永远优先走 secret 遮罩呈现，不受其他格式覆盖", () => {
    expect(
      resolvePresenterKind({
        hasSecret: true,
        format: "markdown",
        primaryType: "document",
        previewKind: "image",
      }),
    ).toBe("secret");
    expect(resolvePresenterKind({ format: "json" })).toBe("json");
    expect(resolvePresenterKind({ format: "excel" })).toBe("excel");
    expect(resolvePresenterKind({ previewKind: "audio" })).toBe("audio");
    expect(resolvePresenterKind({ sourceKind: "url" })).toBe("webpage");
  });

  it("auto 混排模式下命中 >=2 张图片自动聚类顶部媒体带，并遮罩密码条目", () => {
    const hits: HybridSearchHit[] = [
      makeHit({
        itemId: "img-1",
        title: "设计稿 A",
        primaryType: "image",
        format: "image",
        assetPreview: {
          assetId: "a-1",
          mimeType: "image/png",
          originalName: "a.png",
          sizeBytes: 2048,
          previewKind: "image",
        },
      }),
      makeHit({
        itemId: "img-2",
        title: "设计稿 B",
        primaryType: "image",
        format: "image",
        assetPreview: {
          assetId: "a-2",
          mimeType: "image/jpeg",
          originalName: "b.jpg",
          sizeBytes: 4096,
          previewKind: "image",
        },
      }),
      makeHit({
        itemId: "sec-1",
        title: "VPN 账号",
        hasSecret: true,
        snippet: "公司内网 VPN 登录说明",
      }),
      makeHit({
        itemId: "web-1",
        title: "Tauri 协议文档",
        primaryType: "webpage",
        sourceKind: "url",
        sourceUrl: "https://tauri.app/develop/",
        ftsRank: 1,
        vectorRank: 2,
      }),
    ];

    render(
      <SearchResultFeed
        hits={hits}
        runtime="mock"
        viewMode="auto"
        loading={false}
        error={null}
        degraded={false}
        degradedReason={null}
        query="设计"
        selectedItemId={null}
        onSelectHit={vi.fn()}
        onRetry={vi.fn()}
        onAskAgent={vi.fn()}
        onFilterCategory={vi.fn()}
        onFilterTag={vi.fn()}
      />,
    );

    expect(screen.getByRole("region", { name: "视觉媒体聚类" })).toBeInTheDocument();
    expect(screen.getByText("相关图片（2）")).toBeInTheDocument();
    expect(screen.getByText("本地加密")).toBeInTheDocument();
    expect(screen.getByText("••••••••••••")).toBeInTheDocument();
    expect(screen.getByText("文本 + 语义")).toBeInTheDocument();
    expect(screen.getByText("tauri.app")).toBeInTheDocument();
  });

  it("搜索结果卡片与顶部媒体带均支持点击重新分析且不误触发选中", async () => {
    const user = userEvent.setup();
    const onSelectHit = vi.fn();
    const onReanalyze = vi.fn().mockResolvedValue({
      item: { id: "web-1" },
      jobId: "job-re-1",
      jobType: "process_pipeline",
      alreadyActive: false,
    });
    const hits: HybridSearchHit[] = [
      makeHit({
        itemId: "img-1",
        title: "架构图 A",
        primaryType: "image",
        format: "image",
        assetPreview: {
          assetId: "a-1",
          mimeType: "image/png",
          originalName: "a.png",
          sizeBytes: 2048,
          previewKind: "image",
        },
      }),
      makeHit({
        itemId: "img-2",
        title: "架构图 B",
        primaryType: "image",
        format: "image",
        assetPreview: {
          assetId: "a-2",
          mimeType: "image/png",
          originalName: "b.png",
          sizeBytes: 2048,
          previewKind: "image",
        },
      }),
      makeHit({
        itemId: "web-1",
        title: "Tauri 协议文档",
        category: null,
        tags: [],
      }),
    ];

    render(
      <SearchResultFeed
        hits={hits}
        runtime="mock"
        viewMode="auto"
        loading={false}
        error={null}
        degraded={false}
        degradedReason={null}
        query="架构"
        selectedItemId={null}
        onSelectHit={onSelectHit}
        onRetry={vi.fn()}
        onAskAgent={vi.fn()}
        onFilterCategory={vi.fn()}
        onFilterTag={vi.fn()}
        onReanalyze={onReanalyze}
      />,
    );

    // 顶部媒体带图片瓷砖的重分析按钮
    const mediaStrip = screen.getByRole("region", { name: "视觉媒体聚类" });
    await user.click(
      within(mediaStrip).getByRole("button", { name: "重新分析：架构图 A" }),
    );
    expect(onReanalyze).toHaveBeenCalledWith("img-1");

    // 常规结果卡底部即使无分类/标签也展示「重新分析」按钮
    await user.click(screen.getByRole("button", { name: "重新分析" }));
    expect(onReanalyze).toHaveBeenCalledWith("web-1");
    expect(onSelectHit).not.toHaveBeenCalled();
  });
});
