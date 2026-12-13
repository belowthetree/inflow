import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  parseAgentPresentation,
  type PresentationSection,
} from "../../lib/presentationTypes";
import {
  PresentationHost,
  resolveSectionRenderMode,
} from "./PresentationHost";

describe("PresentationHost 语义化 v2 呈现与自适应布局", () => {
  it("渲染 v2 全类型语义区块、文件夹摘要及可点击重点子项", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onRunFollowup = vi.fn();

    const raw = {
      schemaVersion: 2,
      title: "视觉架构综合研判",
      summary: "已核验 2 条本地记录（含目录关键子文件）",
      layoutHint: "auto",
      itemsById: {
        "folder-1": {
          itemId: "folder-1",
          title: "DesignSystem",
          primaryType: "folder",
          format: "folder",
          category: "工程",
          tags: ["架构"],
          sourceKind: "folder",
          sourceLocation: "folder:DesignSystem",
          hasSecret: false,
          folderSummary: {
            folderKind: "workspace",
            totalFiles: 12,
            totalDirs: 3,
            totalBytes: 24576,
            sampledFiles: 6,
            overview: "设计规范与视觉资源仓库",
          },
        },
        "item-secret": {
          itemId: "item-secret",
          title: "生产库凭据",
          primaryType: "note",
          tags: [],
          hasSecret: true,
        },
      },
      folderEntriesById: {
        "entry-arch": {
          entryId: "entry-arch",
          itemId: "folder-1",
          path: "docs/architecture.md",
          name: "architecture.md",
          kind: "doc",
          extension: "md",
          sizeBytes: 2048,
          excerpt: "语义化视图编排说明",
          hasPreview: false,
        },
      },
      sections: [
        {
          id: "sec-sum",
          kind: "summary",
          title: "核心结论",
          body: "Tauri 壳保持极简，视觉排版由应用根据展示区域自适应决策。",
        },
        {
          id: "sec-hl",
          kind: "highlights",
          bullets: ["推荐条目：2 条", "重要目录：DesignSystem"],
        },
        {
          id: "sec-cards",
          kind: "cards",
          title: "推荐资料",
          items: [
            {
              itemId: "folder-1",
              reason: "涵盖设计系统文件夹",
              folderEntryIds: ["entry-arch"],
              expandChildren: true,
            },
            {
              itemId: "item-secret",
              reason: "关联凭据",
            },
          ],
        },
        {
          id: "sec-compare",
          kind: "compare",
          title: "维度对比",
          compareFields: ["分类", "来源"],
          items: [
            {
              itemId: "folder-1",
              cells: ["工程", "folder:DesignSystem"],
            },
          ],
        },
        {
          id: "sec-time",
          kind: "timeline",
          title: "演进节点",
          events: [
            {
              date: "2026-12",
              label: "v2 语义编排上线",
              note: "下线外部小部件沙箱",
              itemId: "folder-1",
            },
          ],
        },
        {
          id: "sec-rel",
          kind: "relations",
          title: "条目关系",
          relations: [
            {
              fromItemId: "folder-1",
              toItemId: "item-secret",
              kind: "引用",
            },
          ],
        },
      ],
      followups: [
        {
          label: "展开对比细节",
          query: "详细对比 DesignSystem 文档",
          intent: "compare",
        },
      ],
    };

    render(
      <PresentationHost
        raw={raw}
        runtime="mock"
        surface="main"
        onOpenItem={onOpenItem}
        onRunFollowup={onRunFollowup}
      />,
    );

    expect(screen.getByText("视觉架构综合研判")).toBeInTheDocument();
    expect(screen.getByText("核心结论")).toBeInTheDocument();
    expect(screen.getByText("2 条")).toBeInTheDocument();
    expect(screen.getByText(/12 个文件 · 3 个子目录/)).toBeInTheDocument();
    expect(
      screen.getByText(/加密密码条目 · 点击打开详情按需本地解密/),
    ).toBeInTheDocument();

    await user.click(screen.getByText("docs/architecture.md"));
    expect(onOpenItem).toHaveBeenCalledWith("folder-1");

    await user.click(screen.getByRole("button", { name: /展开对比细节/ }));
    expect(onRunFollowup).toHaveBeenCalledWith("详细对比 DesignSystem 文档");
  });

  it("resolveSectionRenderMode 根据 surface 与介质类型自适应决策呈现形态", () => {
    const mediaSection: PresentationSection = {
      id: "s-media",
      kind: "cards",
      displayHint: "auto",
      bullets: [],
      compareFields: [],
      events: [],
      relations: [],
      items: [
        {
          itemId: "img-1",
          displayHint: "auto",
          highlights: [],
          cells: [],
          folderEntryIds: [],
          expandChildren: false,
          resolved: {
            itemId: "img-1",
            title: "架构截图",
            primaryType: "image",
            tags: [],
            hasSecret: false,
            assetPreview: {
              assetId: "asset-1",
              mimeType: "image/png",
              originalName: "diagram.png",
              sizeBytes: 1200,
              previewKind: "image",
            },
          },
        },
      ],
    };

    expect(resolveSectionRenderMode(mediaSection, "main", "auto")).toBe(
      "media",
    );
    expect(resolveSectionRenderMode(mediaSection, "quick-search", "auto")).toBe(
      "compact",
    );

    const manyNotesSection: PresentationSection = {
      id: "s-notes",
      kind: "cards",
      displayHint: "auto",
      bullets: [],
      compareFields: [],
      events: [],
      relations: [],
      items: [1, 2, 3, 4].map((n) => ({
        itemId: `note-${n}`,
        displayHint: "auto",
        highlights: ["关键摘录"],
        cells: [],
        folderEntryIds: [],
        expandChildren: false,
        resolved: {
          itemId: `note-${n}`,
          title: `笔记 ${n}`,
          primaryType: "note",
          tags: [],
          hasSecret: false,
        },
      })),
    };

    expect(resolveSectionRenderMode(manyNotesSection, "main", "auto")).toBe(
      "text",
    );
    expect(
      resolveSectionRenderMode(manyNotesSection, "quick-search", "auto"),
    ).toBe("compact");
  });

  it("兼容解析遗留 v1 blocks 并静默丢弃 widget_slot（不渲染 iframe）", () => {
    const legacyV1 = {
      schemaVersion: 1,
      title: "历史推荐会话",
      layout: "stack",
      blocks: [
        {
          type: "callout",
          tone: "insight",
          title: "保留提示",
          body: "历史推荐正文仍可显示。",
        },
        {
          type: "widget_slot",
          widgetId: "w-legacy",
          title: "旧沙箱图表",
          summary: "应当被安全丢弃",
          runtime: "sandbox_html_v1",
          payload: {
            widgetId: "w-legacy",
            title: "旧沙箱图表",
            summary: "应当被安全丢弃",
            html: "<script>alert(1)</script>",
            css: "",
            js: "",
            height: 200,
            allowedItemIds: [],
            allowedItems: [],
          },
        },
      ],
    };

    const parsed = parseAgentPresentation(legacyV1);
    expect(parsed?.schemaVersion).toBe(2);
    expect(parsed?.sections).toHaveLength(1);

    const { container } = render(
      <PresentationHost
        raw={legacyV1}
        runtime="tauri"
        onOpenItem={vi.fn()}
        onRunFollowup={vi.fn()}
      />,
    );

    expect(screen.getByText("保留提示")).toBeInTheDocument();
    expect(screen.queryByText("旧沙箱图表")).not.toBeInTheDocument();
    expect(container.querySelector("iframe")).toBeNull();
  });

  it("Agent 推荐卡片提供重新分析按钮，点击触发重分析而不打开详情", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onReanalyze = vi.fn().mockResolvedValue({
      item: { id: "item-1" },
      jobId: "job-1",
      jobType: "process_pipeline",
      alreadyActive: false,
    });
    const raw = {
      schemaVersion: 2,
      layoutHint: "cards",
      itemsById: {
        "item-1": {
          itemId: "item-1",
          title: "桌面架构笔记",
          primaryType: "note",
          format: "markdown",
          category: "架构",
          tags: ["Tauri"],
          hasSecret: false,
        },
      },
      sections: [
        {
          id: "sec-1",
          kind: "cards",
          title: "推荐资料",
          items: [
            {
              itemId: "item-1",
              reason: "核心设计笔记",
            },
          ],
        },
      ],
    };

    render(
      <PresentationHost
        raw={raw}
        runtime="mock"
        onOpenItem={onOpenItem}
        onRunFollowup={vi.fn()}
        onReanalyze={onReanalyze}
      />,
    );

    await user.click(screen.getByRole("button", { name: "重新分析" }));
    expect(onReanalyze).toHaveBeenCalledWith("item-1");
    expect(onOpenItem).not.toHaveBeenCalled();
    expect(
      await screen.findByRole("button", { name: "已加入分析" }),
    ).toBeInTheDocument();
  });

  it("网页 Agent 推荐卡片展示封面图与域名，点击打开网页触发 onOpenUrl", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onOpenUrl = vi.fn();
    const raw = {
      schemaVersion: 2,
      layoutHint: "cards",
      itemsById: {
        "web-1": {
          itemId: "web-1",
          title: "Cloudflare SSRF 防护指南",
          primaryType: "webpage",
          format: "html",
          category: "安全",
          tags: ["SSRF"],
          sourceKind: "url",
          sourceUrl: "https://security.example.com/ssrf",
          hasSecret: false,
          assetPreview: {
            assetId: "asset-cover-1",
            mimeType: "image/png",
            originalName: "cover.png",
            sizeBytes: 20480,
            previewKind: "image",
          },
        },
      },
      sections: [
        {
          id: "sec-1",
          kind: "cards",
          title: "相关网页",
          items: [
            {
              itemId: "web-1",
              reason: "系统介绍了服务端请求伪造防御清单",
            },
          ],
        },
      ],
    };

    render(
      <PresentationHost
        raw={raw}
        runtime="tauri"
        onOpenItem={onOpenItem}
        onOpenUrl={onOpenUrl}
        onRunFollowup={vi.fn()}
      />,
    );

    expect(screen.getByText("security.example.com")).toBeInTheDocument();
    expect(screen.getByAltText("Cloudflare SSRF 防护指南")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "打开原网页：Cloudflare SSRF 防护指南" }),
    );
    expect(onOpenUrl).toHaveBeenCalledWith("web-1");
    expect(onOpenItem).not.toHaveBeenCalled();
  });

  it("Agent 推荐卡展示父笔记关联的子网页列表且支持子项打开与直接跳转（密码条目标记遮罩且不显示子项）", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onOpenUrl = vi.fn();
    const raw = {
      schemaVersion: 2,
      layoutHint: "cards",
      itemsById: {
        "note-1": {
          itemId: "note-1",
          title: "技术选型对比",
          primaryType: "note",
          format: "text",
          hasSecret: false,
          linkedWebpages: [
            {
              itemId: "child-web-1",
              url: "https://docs.example.com/guide",
              title: "官方文档指南",
              fetched: true,
            },
          ],
        },
        "secret-1": {
          itemId: "secret-1",
          title: "机密备注",
          primaryType: "note",
          hasSecret: true,
          linkedWebpages: [
            {
              itemId: "hidden-web",
              url: "https://hidden.example.com/",
              title: "秘密条目子网页不应出现",
              fetched: true,
            },
          ],
        },
      },
      sections: [
        {
          id: "sec-links",
          kind: "cards",
          title: "整理结果",
          items: [
            { itemId: "note-1", reason: "包含参考文档链接" },
            { itemId: "secret-1", reason: "机密条目" },
          ],
        },
      ],
    };

    render(
      <PresentationHost
        raw={raw}
        runtime="tauri"
        surface="quick-search"
        onOpenItem={onOpenItem}
        onOpenUrl={onOpenUrl}
        onRunFollowup={vi.fn()}
      />,
    );

    const openChildBtn = screen.getByRole("button", {
      name: "查看网页详情：官方文档指南",
    });
    expect(openChildBtn.closest("button.pres-item-card-open")).toBeNull();
    expect(screen.queryByText("秘密条目子网页不应出现")).toBeNull();

    await user.click(openChildBtn);
    expect(onOpenItem).toHaveBeenCalledWith("child-web-1");
    expect(onOpenUrl).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole("button", { name: "打开网页：官方文档指南" }),
    );
    expect(onOpenUrl).toHaveBeenCalledWith("child-web-1");
  });
});
