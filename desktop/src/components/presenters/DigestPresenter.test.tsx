import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { LibraryItem } from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import { FormatContentViewer } from "./FormatContentViewer";

const DIGEST_ITEM_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e10";
const SOURCE_ITEM_1 = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e11";
const SOURCE_ITEM_2 = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19e12";

function makeDigestItem(overrides: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: DIGEST_ITEM_ID,
    title: "Morning Tech Brief — 2026-12-18",
    primaryType: "note",
    content: [
      "## Overview",
      "",
      "Compiler pipeline latencies dropped by 18% [1].",
      "",
      "## Referenced Sources",
      "",
      `- [2] **Runtime Benchmarks** — [View source](inflow://item/${SOURCE_ITEM_2})`,
    ].join("\n"),
    summary: "Daily briefing covering compiler and runtime notes.",
    tags: ["digest"],
    category: "笔记",
    format: "markdown",
    source: {
      kind: "text",
      label: "Morning Tech Brief",
      labelKind: "subscription_digest",
    },
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    hasSecret: false,
    saveMode: "inline",
    digestMeta: {
      digestId: "digest-1",
      digestName: "Morning Tech Brief",
      runId: "run-1",
      cadence: "daily",
      generationMode: "llm",
      windowStartAt: "2026-12-17T01:00:00.000Z",
      windowEndAt: "2026-12-18T01:00:00.000Z",
      sourceItemCount: 3,
      citedItemCount: 2,
      excludedPrivateCount: 1,
      modelId: "deepseek-v4.1-flash",
      citations: [
        {
          index: 1,
          itemId: SOURCE_ITEM_1,
          title: "Compiler Pipeline Tuning",
          subscriptionId: "sub-1",
          subscriptionName: "Rust Feed",
          sourceUrl: "https://example.org/compiler",
          publishedAt: "2026-12-18T00:15:00.000Z",
          cited: true,
        },
        {
          index: 2,
          itemId: SOURCE_ITEM_2,
          title: "Runtime Benchmarks",
          subscriptionId: "sub-2",
          subscriptionName: "Systems Weekly",
          sourceUrl: "https://example.org/runtime",
          publishedAt: "2026-12-18T00:30:00.000Z",
          cited: true,
        },
      ],
    },
    createdAt: "2026-12-18T01:01:00.000Z",
    updatedAt: "2026-12-18T01:01:00.000Z",
    revision: 1,
    ...overrides,
  };
}

describe("DigestPresenter 订阅简报查看器", () => {
  it("渲染简报元信息、隐私跳过提示，并支持正文 [k] / inflow://item/ 与底部来源清单跳转", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const bridge = createBridgeStub();
    const { container } = render(
      <FormatContentViewer
        item={makeDigestItem()}
        runtime="tauri"
        bridge={bridge}
        onOpenItem={onOpenItem}
      />,
    );

    const region = screen.getByRole("region", { name: "周期订阅简报正文" });
    expect(region).toBeInTheDocument();
    expect(region).toHaveTextContent("Morning Tech Brief");
    expect(region).toHaveTextContent("每日简报");
    expect(region).toHaveTextContent("AI 总结（deepseek-v4.1-flash）");
    expect(region).toHaveTextContent("来源 3 条 · 引用 2 条");
    expect(region).toHaveTextContent("跳过 1 条私密 / 仅本地条目");

    // Inline `[1]` button triggers onOpenItem(SOURCE_ITEM_1)
    await user.click(screen.getByRole("button", { name: "[1]" }));
    expect(onOpenItem).toHaveBeenNthCalledWith(1, SOURCE_ITEM_1);

    // Inline `inflow://item/<uuid>` renders a button (never an `<a href="inflow://...">`)
    expect(
      container.querySelector('a[href^="inflow://"]'),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "View source" }));
    expect(onOpenItem).toHaveBeenNthCalledWith(2, SOURCE_ITEM_2);

    // Footer provenance list buttons open each cited source item
    const openButtons = screen.getAllByRole("button", { name: "查看原条目" });
    expect(openButtons).toHaveLength(2);
    await user.click(openButtons[0]);
    expect(onOpenItem).toHaveBeenNthCalledWith(3, SOURCE_ITEM_1);
  });
});
