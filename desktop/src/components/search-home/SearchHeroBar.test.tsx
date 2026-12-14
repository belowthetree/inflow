import { useState } from "react";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
} from "../../bridge/types";
import { useOmniComposer } from "../../hooks/useOmniComposer";
import { useSearchWorkspace } from "../../hooks/useSearchWorkspace";
import { createBridgeStub } from "../../test/bridgeStub";
import { SearchHeroBar } from "./SearchHeroBar";

function makeTextResult(title: string): CaptureTextResult {
  return {
    item: {
      id: "item-1",
      title,
      primaryType: "note",
      content: title,
      tags: [],
      source: { kind: "text", label: "手动输入" },
      securityLevel: "normal",
      cloudPolicy: "cloud_allowed",
      hasSecret: false,
      saveMode: "inline",
      createdAt: "2026-12-14T00:00:00Z",
      updatedAt: "2026-12-14T00:00:00Z",
      revision: 1,
    },
    jobId: "job-1",
  };
}

function makeSecretResult(title: string): CaptureSecretResult {
  return {
    item: {
      ...makeTextResult(title).item,
      id: "secret-1",
      securityLevel: "private",
      hasSecret: true,
    },
    jobId: null,
  };
}

function HeroBarHarness({
  bridge,
  onCaptureText,
  onCaptureSecret,
  onOpenItem,
}: {
  bridge: DesktopBridge;
  onCaptureText: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  onCaptureSecret: (input: CaptureSecretInput) => Promise<CaptureSecretResult>;
  onOpenItem?: (itemId: string) => void;
}) {
  const [lastSubmitResult, setLastSubmitResult] = useState<string>("");
  const workspace = useSearchWorkspace(bridge);
  const omni = useOmniComposer({
    bridge,
    workspace,
    onCaptureText,
    onCaptureSecret,
    savedHint: "已保存",
  });

  return (
    <div>
      <SearchHeroBar
        variant="hero"
        omni={omni}
        onSubmitAgent={() => void workspace.submitToAgent()}
        onOpenItem={onOpenItem}
        searchMode={workspace.searchMode}
        onSearchModeChange={workspace.setSearchMode}
        categories={[]}
        categoryFilter={workspace.categoryFilter}
        onCategoryFilterChange={workspace.setCategoryFilter}
        tagFilters={workspace.tagFilters}
        onToggleTagFilter={workspace.toggleTagFilter}
        formatFilter={workspace.formatFilter}
        onFormatFilterChange={workspace.setFormatFilter}
        onClearFilters={workspace.clearFilters}
        hasActiveFilters={workspace.hasActiveFilters}
        agentPending={workspace.agent.pending}
      />
      <button
        type="button"
        data-testid="trigger-submit-capture"
        onClick={() => {
          void omni.submitCapture().then((ok) => {
            setLastSubmitResult(String(ok));
          });
        }}
      >
        直接调用提交
      </button>
      <span data-testid="last-submit-result">{lastSubmitResult}</span>
      <span data-testid="workspace-stage">{workspace.stage}</span>
      <span data-testid="workspace-query">{workspace.query}</span>
    </div>
  );
}

describe("SearchHeroBar 统一搜索与收入输入台", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });
  afterEach(() => {
    window.localStorage.clear();
  });

  it("自动模式优先检测类密码并弹出确认框，确认后抽出描述与密码提交且不触发搜索", async () => {
    const user = userEvent.setup();
    const searchHybrid = vi.fn<DesktopBridge["searchHybrid"]>();
    const onCaptureText = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >();
    const onCaptureSecret = vi.fn<
      (input: CaptureSecretInput) => Promise<CaptureSecretResult>
    >(async () => makeSecretResult("公司 Wi-Fi"));
    const bridge = createBridgeStub({ searchHybrid });

    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={onCaptureText}
        onCaptureSecret={onCaptureSecret}
      />,
    );

    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "公司 Wi-Fi 密码：Kx9#mP2q" } });

    const confirmRegion = screen.getByRole("region", { name: "密码识别确认" });
    expect(confirmRegion).toHaveTextContent("本地加密");
    expect(confirmRegion).toHaveTextContent("公司 Wi-Fi");
    expect(confirmRegion).toHaveTextContent("8 位");

    // 临时查看与隐藏候选密码明文
    await user.click(screen.getByRole("button", { name: "临时查看候选密码" }));
    expect(confirmRegion).toHaveTextContent("Kx9#mP2q");
    await user.click(screen.getByRole("button", { name: "隐藏候选密码" }));
    expect(confirmRegion).not.toHaveTextContent("Kx9#mP2q");

    // 等待超过防抖窗口，确认未调用检索
    await new Promise((r) => setTimeout(r, 220));
    expect(searchHybrid).not.toHaveBeenCalled();

    // 确认为密码：抽出描述与掩码密码，且仅渲染一个「改为搜索」按钮
    await user.click(screen.getByRole("button", { name: "确认为密码" }));
    expect(screen.getByRole("searchbox")).toHaveValue("公司 Wi-Fi");
    expect(screen.getAllByRole("button", { name: "改为搜索" })).toHaveLength(1);
    const secretField = screen.getByLabelText("密码");
    expect(secretField).toHaveAttribute("type", "password");
    expect(secretField).toHaveValue("Kx9#mP2q");
    expect(window.localStorage.length).toBe(0);

    await user.click(screen.getByRole("button", { name: "收入信息库" }));
    expect(onCaptureSecret).toHaveBeenCalledWith({
      description: "公司 Wi-Fi",
      secret: "Kx9#mP2q",
      title: undefined,
      cloudPolicy: "cloud_allowed",
    });
    expect(onCaptureText).not.toHaveBeenCalled();
    expect(await screen.findByRole("status")).toHaveTextContent("已收入「公司 Wi-Fi」");
    expect(screen.getByRole("searchbox")).toHaveValue("");
  });

  it("拒绝密码确认后销毁候选明文并按后续规则继续判定", async () => {
    const user = userEvent.setup();
    const searchHybrid = vi
      .fn<DesktopBridge["searchHybrid"]>()
      .mockResolvedValue({
        query: "公司 Wi-Fi 密码：Kx9#mP2q",
        mode: "hybrid",
        count: 0,
        degraded: false,
        degradedReason: null,
        hits: [],
      });
    const bridge = createBridgeStub({ searchHybrid });

    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={vi.fn(async () => makeTextResult("note"))}
        onCaptureSecret={vi.fn()}
      />,
    );

    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "公司 Wi-Fi 密码：Kx9#mP2q" } });
    expect(screen.getByRole("region", { name: "密码识别确认" })).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "不是密码，继续其他判断" }),
    );
    expect(
      screen.queryByRole("region", { name: "密码识别确认" }),
    ).not.toBeInTheDocument();
    expect(input).toHaveValue("公司 Wi-Fi 密码：Kx9#mP2q");

    await waitFor(() => {
      expect(searchHybrid).toHaveBeenCalledTimes(1);
    });
  });

  it("纯网页链接自动识别并按 Enter 收入网页，多行文本自动展开并支持 Ctrl+Enter 收入", async () => {
    const user = userEvent.setup();
    const onCaptureText = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >(async (input) => makeTextResult(input.title ?? input.text));
    const bridge = createBridgeStub();

    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={onCaptureText}
        onCaptureSecret={vi.fn()}
      />,
    );

    const input = screen.getByRole("searchbox");
    await user.type(input, "example.com/article");
    expect(
      screen.getByText(/检测到纯网页链接，提交后将自动识别为网页链接卡片/),
    ).toBeInTheDocument();
    await user.keyboard("{Enter}");
    expect(onCaptureText).toHaveBeenCalledWith({
      text: "example.com/article",
      title: undefined,
      cloudPolicy: undefined,
    });

    // 多行文本自动展开：Enter 换行，Ctrl+Enter 提交
    fireEvent.change(input, { target: { value: "第一行笔记\n第二行笔记" } });
    expect(
      screen.getByRole("button", { name: "收入信息库" }),
    ).toBeInTheDocument();
    fireEvent.keyDown(input, { key: "Enter", ctrlKey: true });

    await waitFor(() => {
      expect(onCaptureText).toHaveBeenCalledTimes(2);
    });
    expect(onCaptureText).toHaveBeenLastCalledWith({
      text: "第一行笔记\n第二行笔记",
      title: undefined,
      cloudPolicy: undefined,
    });
  });

  it("左侧开关记住上一次选择，在刷新挂载后仍保留", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();
    const { unmount } = render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={vi.fn(async () => makeTextResult("ok"))}
        onCaptureSecret={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("radio", { name: "添加信息" }));
    expect(window.localStorage.getItem("inflow.omni.mode")).toBe("capture_text");
    expect(
      screen.getByRole("button", { name: "收入信息库" }),
    ).toBeInTheDocument();

    unmount();
    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={vi.fn(async () => makeTextResult("ok"))}
        onCaptureSecret={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("radio", { name: "添加信息" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("输入法合成态下不误触发 Enter 提交或 Tab 切换", () => {
    const bridge = createBridgeStub();
    const onCaptureText = vi.fn();

    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={onCaptureText}
        onCaptureSecret={vi.fn()}
      />,
    );

    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "https://example.com" } });
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });

    expect(onCaptureText).not.toHaveBeenCalled();
  });

  it("自动确认进入密码态后按 Escape 清空密码并把剩余描述同步到检索", async () => {
    const user = userEvent.setup();
    const bridge = createBridgeStub();

    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={vi.fn(async () => makeTextResult("ok"))}
        onCaptureSecret={vi.fn()}
      />,
    );

    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "公司 Wi-Fi 密码：Kx9#mP2q" } });
    await user.click(screen.getByRole("button", { name: "确认为密码" }));

    const secretField = screen.getByLabelText("密码");
    expect(secretField).toHaveValue("Kx9#mP2q");
    expect(screen.getAllByRole("button", { name: "改为搜索" })).toHaveLength(1);

    fireEvent.keyDown(secretField, { key: "Escape" });

    expect(screen.queryByLabelText("密码")).not.toBeInTheDocument();
    expect(screen.getByRole("searchbox")).toHaveValue("公司 Wi-Fi");
    expect(screen.getByTestId("workspace-query")).toHaveTextContent(
      "公司 Wi-Fi",
    );
  });

  it("待确认密码状态直接调用 submitCapture() 被拦截，不会落入普通文本收入", async () => {
    const user = userEvent.setup();
    const onCaptureText = vi.fn<
      (input: CaptureTextInput) => Promise<CaptureTextResult>
    >(async () => makeTextResult("should-not-save"));
    const onCaptureSecret = vi.fn<
      (input: CaptureSecretInput) => Promise<CaptureSecretResult>
    >(async () => makeSecretResult("secret"));
    const bridge = createBridgeStub();

    render(
      <HeroBarHarness
        bridge={bridge}
        onCaptureText={onCaptureText}
        onCaptureSecret={onCaptureSecret}
      />,
    );

    const input = screen.getByRole("searchbox");
    fireEvent.change(input, { target: { value: "生产库密码：Kx9#mP2q" } });
    expect(
      screen.getByRole("region", { name: "密码识别确认" }),
    ).toBeInTheDocument();

    await user.click(screen.getByTestId("trigger-submit-capture"));

    await waitFor(() => {
      expect(screen.getByTestId("last-submit-result")).toHaveTextContent(
        "false",
      );
    });
    expect(onCaptureText).not.toHaveBeenCalled();
    expect(onCaptureSecret).not.toHaveBeenCalled();
  });

  it("窗口缩放导致输入框宽度变窄折行时，ResizeObserver 触发重测并自动展开高度", () => {
    const originalResizeObserver = globalThis.ResizeObserver;
    let resizeCallback: ResizeObserverCallback | null = null;

    class ResizeObserverMock {
      constructor(cb: ResizeObserverCallback) {
        resizeCallback = cb;
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }

    globalThis.ResizeObserver =
      ResizeObserverMock as unknown as typeof ResizeObserver;

    try {
      const bridge = createBridgeStub();
      render(
        <HeroBarHarness
          bridge={bridge}
          onCaptureText={vi.fn(async () => makeTextResult("ok"))}
          onCaptureSecret={vi.fn()}
        />,
      );

      const input = screen.getByRole("searchbox") as HTMLTextAreaElement;
      const pill = input.closest(".search-hero-pill");
      expect(pill).not.toBeNull();

      let currentWidth = 480;
      let currentScrollHeight = 30;
      vi.spyOn(input, "getBoundingClientRect").mockImplementation(() => ({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: currentWidth,
        bottom: currentScrollHeight,
        width: currentWidth,
        height: currentScrollHeight,
        toJSON: () => ({}),
      }));
      Object.defineProperty(input, "scrollHeight", {
        configurable: true,
        get: () => currentScrollHeight,
      });

      fireEvent.change(input, {
        target: { value: "宽窗口时位于单行的检索文本在窄窗口会自动折行" },
      });
      expect(pill).not.toHaveClass("is-expanded");

      // 模拟窗口变窄导致文本折行
      currentWidth = 220;
      currentScrollHeight = 72;
      act(() => {
        resizeCallback?.(
          [
            {
              target: input,
              contentRect: {
                width: 220,
                height: 30,
                top: 0,
                left: 0,
                right: 220,
                bottom: 30,
                x: 0,
                y: 0,
                toJSON: () => ({}),
              },
              borderBoxSize: [],
              contentBoxSize: [],
              devicePixelContentBoxSize: [],
            } as ResizeObserverEntry,
          ],
          {} as ResizeObserver,
        );
      });

      expect(pill).toHaveClass("is-expanded");
      expect(input.style.height).toBe("72px");
    } finally {
      globalThis.ResizeObserver = originalResizeObserver;
    }
  });
});
