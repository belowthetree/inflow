import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { PresentationHost } from "./PresentationHost";
import { WIDGET_SANDBOX_CSP } from "./WidgetSandboxFrame";

describe("PresentationHost 双轨呈现与沙箱安全", () => {
  it("渲染 Track A 结构化块（指标/条目卡/对比表/时间线/关系图/追问）并响应点击", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onRunFollowup = vi.fn();

    const raw = {
      schemaVersion: 1,
      title: "季度研发综述",
      subtitle: "已核验 2 条本地记录",
      layout: "stack",
      blocks: [
        {
          type: "callout",
          tone: "insight",
          title: "核心结论",
          body: "Tauri 壳只处理系统边界，核心服务保持统一。",
          itemIds: ["item-1"],
        },
        {
          type: "metric_strip",
          metrics: [{ label: "推荐条目", value: "2 条" }],
        },
        {
          type: "item_cards",
          heading: "推荐资料",
          display: "grid",
          items: [
            {
              itemId: "item-1",
              badge: "Agent 新发现",
              reason: "涵盖桌面架构边界",
              resolved: {
                itemId: "item-1",
                title: "桌面架构笔记",
                primaryType: "note",
                format: "markdown",
                category: "架构",
                tags: ["Tauri"],
                hasSecret: false,
              },
            },
            {
              itemId: "item-secret",
              badge: "关键依据",
              resolved: {
                itemId: "item-secret",
                title: "生产库账号说明",
                primaryType: "note",
                hasSecret: true,
                tags: [],
              },
            },
          ],
        },
        {
          type: "comparison_table",
          heading: "维度对比",
          columns: ["分类"],
          rows: [{ label: "桌面架构笔记", itemId: "item-1", cells: ["架构"] }],
        },
        {
          type: "timeline",
          heading: "时间线",
          events: [
            {
              dateLabel: "2026-12",
              title: "Search-First 上线",
              summary: "重构主页与历史抽屉",
              itemIds: ["item-1"],
            },
          ],
        },
        {
          type: "relation_map",
          heading: "关联图谱",
          nodes: [
            { id: "n1", label: "架构笔记", itemId: "item-1" },
            { id: "n2", label: "安全基线" },
          ],
          edges: [{ from: "n1", to: "n2", label: "依赖" }],
        },
        {
          type: "followup_queries",
          heading: "继续探索",
          queries: [
            { label: "导出对比", query: "把两份架构文档做对比", intent: "compare" },
          ],
        },
      ],
    };

    render(
      <PresentationHost
        raw={raw}
        runtime="mock"
        allowWidgets={true}
        onOpenItem={onOpenItem}
        onRunFollowup={onRunFollowup}
        onFillSearch={vi.fn()}
      />,
    );

    expect(screen.getByText("季度研发综述")).toBeInTheDocument();
    expect(screen.getByText("核心结论")).toBeInTheDocument();
    expect(screen.getByText("2 条")).toBeInTheDocument();
    expect(
      screen.getByText(/加密密码条目 · 点击打开详情按需本地解密/),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /桌面架构笔记.*架构/ }));
    expect(onOpenItem).toHaveBeenCalledWith("item-1");

    await user.click(screen.getByRole("button", { name: /导出对比/ }));
    expect(onRunFollowup).toHaveBeenCalledWith("把两份架构文档做对比");
  });

  it("Track B 沙箱 iframe 严格不含 allow-same-origin、携带零网络 CSP 且支持查看源码与关闭降级", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onFillSearch = vi.fn();
    const onEnableWidgets = vi.fn();

    const raw = {
      schemaVersion: 1,
      layout: "stack",
      blocks: [
        {
          type: "widget_slot",
          widgetId: "w-1",
          title: "分类柱状图",
          summary: "离线分布视图",
          runtime: "sandbox_html_v1",
          payload: {
            widgetId: "w-1",
            title: "分类柱状图",
            summary: "离线分布视图",
            html: "<div>Chart</div>",
            css: "div{color:red}",
            js: "window.iwHost?.resize(240);",
            height: 220,
            allowedItemIds: ["item-allowed"],
            allowedItems: [],
          },
        },
      ],
    };

    const { rerender } = render(
      <PresentationHost
        raw={raw}
        runtime="tauri"
        allowWidgets={true}
        onEnableWidgets={onEnableWidgets}
        onOpenItem={onOpenItem}
        onRunFollowup={vi.fn()}
        onFillSearch={onFillSearch}
      />,
    );

    const iframe = screen.getByTitle("分类柱状图") as HTMLIFrameElement;
    // 安全不变量 1：sandbox 只能是 allow-scripts，绝不含 allow-same-origin
    expect(iframe.getAttribute("sandbox")).toBe("allow-scripts");
    expect(iframe.getAttribute("sandbox")).not.toContain("allow-same-origin");
    // 安全不变量 2：srcDoc 内嵌零网络 CSP
    const srcDoc = iframe.getAttribute("srcdoc") ?? "";
    expect(srcDoc).toContain(WIDGET_SANDBOX_CSP);
    expect(srcDoc).toContain("connect-src 'none'");

    // 安全不变量 3：错误 nonce 的 postMessage 必须被忽略
    fireEvent(
      window,
      new MessageEvent("message", {
        source: iframe.contentWindow,
        data: { type: "iw:openItem", nonce: "wrong-nonce", itemId: "item-allowed" },
      }),
    );
    expect(onOpenItem).not.toHaveBeenCalled();

    // 可查看只读源码
    await user.click(screen.getByRole("button", { name: "查看源码" }));
    expect(screen.getByText(/<div>Chart<\/div>/)).toBeInTheDocument();

    // 关闭即时沙箱后优雅降级，不渲染 iframe
    rerender(
      <PresentationHost
        raw={raw}
        runtime="tauri"
        allowWidgets={false}
        onEnableWidgets={onEnableWidgets}
        onOpenItem={onOpenItem}
        onRunFollowup={vi.fn()}
        onFillSearch={onFillSearch}
      />,
    );
    expect(screen.queryByTitle("分类柱状图")).not.toBeInTheDocument();
    expect(screen.getByText("离线分布视图")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "启用离线沙箱渲染" }));
    expect(onEnableWidgets).toHaveBeenCalledTimes(1);
  });

  it("Agent 推荐的条目卡片提供重新分析按钮，点击触发重分析而不打开详情", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onReanalyze = vi.fn().mockResolvedValue({
      item: { id: "item-1" },
      jobId: "job-1",
      jobType: "process_pipeline",
      alreadyActive: false,
    });
    const raw = {
      schemaVersion: 1,
      layout: "stack",
      blocks: [
        {
          type: "item_cards",
          heading: "推荐资料",
          display: "grid",
          items: [
            {
              itemId: "item-1",
              reason: "核心设计笔记",
              resolved: {
                itemId: "item-1",
                title: "桌面架构笔记",
                primaryType: "note",
                format: "markdown",
                category: "架构",
                tags: ["Tauri"],
                hasSecret: false,
              },
            },
          ],
        },
      ],
    };

    render(
      <PresentationHost
        raw={raw}
        runtime="mock"
        allowWidgets={false}
        onOpenItem={onOpenItem}
        onRunFollowup={vi.fn()}
        onFillSearch={vi.fn()}
        onReanalyze={onReanalyze}
      />,
    );

    await user.click(screen.getByRole("button", { name: "重新分析" }));
    expect(onReanalyze).toHaveBeenCalledWith("item-1");
    expect(onOpenItem).not.toHaveBeenCalled();
    expect(await screen.findByRole("button", { name: "已加入分析" })).toBeInTheDocument();
  });
});
