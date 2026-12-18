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
    expect(
      resolvePresenterKind({
        primaryType: "email",
        format: "markdown",
      }),
    ).toBe("email");
    expect(
      resolvePresenterKind({
        hasSecret: true,
        primaryType: "email",
      }),
    ).toBe("secret");
    expect(
      resolvePresenterKind({
        primaryType: "webpage",
        sourceKind: "url",
        previewKind: "image",
        format: "html",
      }),
    ).toBe("webpage");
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

  it("带封面图和摘要的网页卡保留 webpage 类型、展示封面与打开网页跳转且不触发详情或本地定位", async () => {
    const user = userEvent.setup();
    const { createBridgeStub } = await import("../../test/bridgeStub");
    const bridge = createBridgeStub();
    const onSelectHit = vi.fn();
    const hits: HybridSearchHit[] = [
      makeHit({
        itemId: "web-cover-1",
        title: "Rust 网页架构",
        primaryType: "webpage",
        format: "html",
        sourceKind: "url",
        sourceUrl: "https://example.org/rust-web",
        snippet: "抓取后提取的核心内容片段",
        summary: "AI 生成的网页内容浓缩总结",
        assetPreview: {
          assetId: "img-cover",
          mimeType: "image/png",
          originalName: "cover.png",
          sizeBytes: 12_000,
          previewKind: "image",
        },
      }),
    ];

    render(
      <SearchResultFeed
        hits={hits}
        runtime="tauri"
        viewMode="list"
        loading={false}
        error={null}
        degraded={false}
        degradedReason={null}
        query="Rust"
        selectedItemId={null}
        onSelectHit={onSelectHit}
        onRetry={vi.fn()}
        onAskAgent={vi.fn()}
        onFilterCategory={vi.fn()}
        onFilterTag={vi.fn()}
        bridge={bridge}
      />,
    );

    const card = document.querySelector("[data-hit-card='web-cover-1']")!;
    expect(card).toHaveAttribute("data-presenter-kind", "webpage");
    expect(card.querySelector("img")).not.toBeNull();
    expect(
      screen.getByText("AI 生成的网页内容浓缩总结"),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "打开原网页：Rust 网页架构" }),
    );
    expect(bridge.openItemUrl).toHaveBeenCalledWith({
      itemId: "web-cover-1",
    });
    expect(onSelectHit).not.toHaveBeenCalled();

    // 右键菜单应提供「打开网页」「复制链接」，而不是本机文件的「打开」「定位」
    const { fireEvent } = await import("@testing-library/react");
    fireEvent.contextMenu(card);
    expect(
      screen.getByRole("button", { name: "打开网页" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "复制链接" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "定位" })).toBeNull();
  });

  it("含链接的笔记卡把提取出的网页作为子项渲染在主按钮外并支持详情打开与直接跳转，密码卡绝不展示子链接", async () => {
    const user = userEvent.setup();
    const { createBridgeStub } = await import("../../test/bridgeStub");
    const bridge = createBridgeStub();
    const onSelectHit = vi.fn();
    const onOpenLinkedItem = vi.fn();
    const hits: HybridSearchHit[] = [
      makeHit({
        itemId: "note-with-links",
        title: "设计评审纪要",
        primaryType: "note",
        format: "text",
        sourceKind: "text",
        snippet: "参考 https://spec.example.com/a 和 https://bench.example.org/b",
        linkedWebpages: [
          {
            itemId: "child-web-1",
            url: "https://spec.example.com/a",
            title: "架构规范文档",
            summary: "规范摘要",
            fetched: true,
          },
          {
            itemId: "child-web-2",
            url: "https://bench.example.org/b",
            title: "bench.example.org/b",
            fetched: false,
          },
        ],
      }),
      makeHit({
        itemId: "secret-note",
        title: "绝密口令",
        hasSecret: true,
        linkedWebpages: [
          {
            itemId: "should-never-render",
            url: "https://secret.example.com/hide",
            title: "不应渲染的子链接",
            fetched: true,
          },
        ],
      }),
    ];

    render(
      <SearchResultFeed
        hits={hits}
        runtime="tauri"
        viewMode="list"
        loading={false}
        error={null}
        degraded={false}
        degradedReason={null}
        query="设计"
        selectedItemId={null}
        onSelectHit={onSelectHit}
        onOpenLinkedItem={onOpenLinkedItem}
        onRetry={vi.fn()}
        onAskAgent={vi.fn()}
        onFilterCategory={vi.fn()}
        onFilterTag={vi.fn()}
        bridge={bridge}
      />,
    );

    const parentCard = document.querySelector("[data-hit-card='note-with-links']")!;
    const mainTrigger = parentCard.querySelector("button.hit-card-trigger")!;
    const childRowBtn = screen.getByRole("button", {
      name: "查看网页详情：架构规范文档",
    });
    expect(mainTrigger.contains(childRowBtn)).toBe(false);
    expect(childRowBtn.hasAttribute("data-hit-nav")).toBe(false);
    expect(screen.getByText("抓取中…")).toBeInTheDocument();

    // 密码条目绝不暴露子链接
    expect(screen.queryByText("不应渲染的子链接")).toBeNull();

    await user.click(childRowBtn);
    expect(onOpenLinkedItem).toHaveBeenCalledWith("child-web-1");
    expect(onSelectHit).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole("button", { name: "打开网页：架构规范文档" }),
    );
    expect(bridge.openItemUrl).toHaveBeenCalledWith({
      itemId: "child-web-1",
    });
    expect(onSelectHit).not.toHaveBeenCalled();
  });
});
