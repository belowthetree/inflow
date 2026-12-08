import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useRef, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { HybridSearchHit } from "../../bridge/types";
import type { ResultViewMode } from "../../hooks/useSearchWorkspace";
import { SearchResultFeed, focusResultNavigation } from "./SearchResultFeed";

function makeHit(overrides: Partial<HybridSearchHit> = {}): HybridSearchHit {
  return {
    itemId: "item-1",
    documentId: "doc-1",
    chunkId: "chunk-1",
    title: "测试条目",
    primaryType: "note",
    category: null,
    tags: [],
    snippet: "正文摘录片段",
    score: 0.9,
    updatedAt: "2026-12-08T10:00:00.000Z",
    sourceLocator: null,
    cloudPolicy: "local_only",
    securityLevel: "normal",
    hasSecret: false,
    ...overrides,
  };
}

function makeImageHit(itemId: string, title: string): HybridSearchHit {
  return makeHit({
    itemId,
    title,
    primaryType: "image",
    format: "image",
    assetPreview: {
      assetId: `${itemId}-asset`,
      mimeType: "image/png",
      originalName: `${itemId}.png`,
      sizeBytes: 2048,
      previewKind: "image",
    },
  });
}

/** 当前渲染出的导航按钮（媒体瓦片或结果卡主按钮），按 DOM 顺序。 */
function navNodes(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>("[data-hit-nav]"));
}

interface HarnessProps {
  hits: HybridSearchHit[];
  viewMode?: ResultViewMode;
  onSelectHit?: (hit: HybridSearchHit) => void;
}

/** 受控外壳：与主窗口 / 快速搜索浮窗一样把 activeHitId 交给 useState 管理。 */
function Harness({
  hits,
  viewMode = "list",
  onSelectHit = vi.fn(),
}: HarnessProps) {
  const [activeHitId, setActiveHitId] = useState<string | null>(null);
  const resultsRef = useRef<HTMLDivElement | null>(null);
  return (
    <>
      <input id="harness-input" aria-label="搜索" />
      <button
        type="button"
        onClick={() => focusResultNavigation(resultsRef.current)}
      >
        进入结果
      </button>
      <SearchResultFeed
        hits={hits}
        runtime="mock"
        viewMode={viewMode}
        loading={false}
        error={null}
        degraded={false}
        degradedReason={null}
        query="测试"
        selectedItemId={null}
        containerRef={resultsRef}
        activeHitId={activeHitId}
        onActiveHitChange={setActiveHitId}
        onFocusInput={() => document.getElementById("harness-input")?.focus()}
        onSelectHit={onSelectHit}
        onRetry={vi.fn()}
        onAskAgent={vi.fn()}
        onFilterCategory={vi.fn()}
        onFilterTag={vi.fn()}
      />
    </>
  );
}

const HIT_A = makeHit({ itemId: "a", title: "条目 A" });
const HIT_B = makeHit({ itemId: "b", title: "条目 B" });
const HIT_C = makeHit({ itemId: "c", title: "条目 C" });

describe("SearchResultFeed 键盘导航", () => {
  it("roving tabindex 只让游标结果可 Tab 到达，↑/↓ 循环切换、Home/End 跳首末条", async () => {
    const user = userEvent.setup();
    render(<Harness hits={[HIT_A, HIT_B, HIT_C]} />);

    const nodes = navNodes();
    expect(nodes.map((node) => node.dataset.hitNav)).toEqual(["a", "b", "c"]);
    // 无游标时第一条是 Tab 入口，其余不占 Tab 顺序
    expect(nodes.map((node) => node.tabIndex)).toEqual([0, -1, -1]);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    expect(document.activeElement).toBe(nodes[0]);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(nodes[1]);
    expect(nodes[1]).toHaveAttribute("aria-current", "true");
    expect(nodes[0]).not.toHaveAttribute("aria-current");

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(nodes[2]);

    // 末条按 ↓ 回首条
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(nodes[0]);

    // 首条按 ↑ 去末条
    await user.keyboard("{ArrowUp}");
    expect(document.activeElement).toBe(nodes[2]);

    await user.keyboard("{Home}");
    expect(document.activeElement).toBe(nodes[0]);

    await user.keyboard("{End}");
    expect(document.activeElement).toBe(nodes[2]);
    expect(nodes.map((node) => node.tabIndex)).toEqual([-1, -1, 0]);
  });

  it("智能混排的媒体瓦片排在结果卡之前并纳入导航序列", async () => {
    const user = userEvent.setup();
    render(
      <Harness
        hits={[
          makeImageHit("img-1", "图片 A"),
          makeImageHit("img-2", "图片 B"),
          makeHit({ itemId: "note-1", title: "笔记 C" }),
        ]}
        viewMode="auto"
      />,
    );

    expect(navNodes().map((node) => node.dataset.hitNav)).toEqual([
      "img-1",
      "img-2",
      "note-1",
    ]);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    expect(document.activeElement).toBe(navNodes()[0]);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[1]);

    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[2]);

    // 从最后一张结果卡继续按 ↓ 回到第一张媒体瓦片
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[0]);
  });

  it("只移动游标不打开条目，Enter 打开当前游标，带修饰键的方向键不拦截", async () => {
    const user = userEvent.setup();
    const onSelectHit = vi.fn();
    render(<Harness hits={[HIT_A, HIT_B]} onSelectHit={onSelectHit} />);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    await user.keyboard("{ArrowDown}");
    expect(onSelectHit).not.toHaveBeenCalled();

    fireEvent.keyDown(document.activeElement as HTMLElement, {
      key: "ArrowDown",
      ctrlKey: true,
    });
    expect(document.activeElement).toBe(navNodes()[1]);

    await user.keyboard("{Enter}");
    expect(onSelectHit).toHaveBeenCalledTimes(1);
    expect(onSelectHit.mock.calls[0]?.[0]?.itemId).toBe("b");
  });

  it("结果刷新让游标节点卸载时恢复焦点，结果清空则回搜索框", async () => {
    const user = userEvent.setup();
    const { rerender } = render(<Harness hits={[HIT_A, HIT_B]} />);

    await user.click(screen.getByRole("button", { name: "进入结果" }));
    await user.keyboard("{ArrowDown}");
    expect(document.activeElement).toBe(navNodes()[1]);

    // 当前游标条目从结果里消失：焦点落到 body 后恢复到剩下的第一条
    rerender(<Harness hits={[HIT_A]} />);
    expect(navNodes().map((node) => node.dataset.hitNav)).toEqual(["a"]);
    expect(document.activeElement).toBe(navNodes()[0]);

    // 结果被清空：没有可落焦的结果，焦点回退到搜索框
    rerender(<Harness hits={[]} />);
    expect(document.activeElement).toBe(screen.getByLabelText("搜索"));
  });

  it("没有结果区或没有结果时 focusResultNavigation 返回 false", () => {
    expect(focusResultNavigation(null)).toBe(false);
    expect(focusResultNavigation(document.createElement("div"))).toBe(false);
  });
});
