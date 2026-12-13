import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridgeInfo, SearchHistoryEntry } from "../../bridge/types";
import type { SearchHistoryController } from "../../hooks/useSearchHistory";
import { SearchHistoryDrawer } from "./SearchHistoryDrawer";

const INFO: DesktopBridgeInfo = {
  runtime: "tauri",
  bridgeName: "TauriDesktopBridge",
  storage: "local-core",
  persistence: true,
  description: "测试核心",
};

function makeEntry(
  overrides: Partial<SearchHistoryEntry> = {},
): SearchHistoryEntry {
  return {
    id: "hist-1",
    query: "项目周报",
    kind: "agent",
    searchMode: "hybrid",
    filters: {},
    sessionId: "sess-1",
    clickedItemId: null,
    resultCount: 3,
    pinned: false,
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
    ...overrides,
  };
}

function makeHistory(
  overrides: Partial<SearchHistoryController> = {},
): SearchHistoryController {
  return {
    entries: [],
    total: 0,
    filter: "",
    setFilter: vi.fn(),
    loading: false,
    error: null,
    busyId: null,
    clearing: false,
    refresh: vi.fn().mockResolvedValue(undefined),
    recordInstantClick: vi.fn().mockResolvedValue(undefined),
    togglePin: vi.fn().mockResolvedValue(undefined),
    remove: vi.fn().mockResolvedValue(true),
    clearAll: vi.fn().mockResolvedValue(true),
    ...overrides,
  };
}

describe("SearchHistoryDrawer 左侧抽屉", () => {
  it("按置顶与时间分组展示历史，并区分 AI 推荐与本地检索", async () => {
    const user = userEvent.setup();
    const pinnedEntry = makeEntry({
      id: "h-pin",
      query: "架构蓝图",
      kind: "agent",
      pinned: true,
    });
    const instantEntry = makeEntry({
      id: "h-inst",
      query: "密码记录",
      kind: "instant_click",
      sessionId: null,
      clickedItemId: "item-1",
    });
    const onSelectEntry = vi.fn();
    const history = makeHistory({
      entries: [pinnedEntry, instantEntry],
      total: 2,
    });

    render(
      <SearchHistoryDrawer
        open={true}
        onToggleOpen={vi.fn()}
        history={history}
        activeHistoryId="h-pin"
        onSelectEntry={onSelectEntry}
        onNewSearch={vi.fn()}
        taskOpen={false}
        runningTaskCount={2}
        onOpenTasks={vi.fn()}
        settingsOpen={false}
        onOpenSettings={vi.fn()}
        theme="light"
        onToggleTheme={vi.fn()}
        info={INFO}
        modeLabel="本地核心"
      />,
    );

    expect(screen.getByRole("region", { name: "置顶" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "今天" })).toBeInTheDocument();
    expect(screen.getByText("✦ AI 推荐")).toBeInTheDocument();
    expect(screen.getByText("本地检索")).toBeInTheDocument();

    // 底部任务中心与设置按钮
    expect(screen.getByRole("button", { name: "任务中心" })).toHaveTextContent("2");
    expect(screen.getByRole("button", { name: "设置" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /本地检索.*密码记录/ }));
    expect(onSelectEntry).toHaveBeenCalledWith(instantEntry);
  });

  it("支持置顶、二次确认单条删除以及带置顶选项的清空确认框", async () => {
    const user = userEvent.setup();
    const entry = makeEntry({ id: "h-1", query: "季度预算" });
    const history = makeHistory({ entries: [entry], total: 1 });

    render(
      <SearchHistoryDrawer
        open={true}
        onToggleOpen={vi.fn()}
        history={history}
        activeHistoryId={null}
        onSelectEntry={vi.fn()}
        onNewSearch={vi.fn()}
        taskOpen={false}
        runningTaskCount={0}
        onOpenTasks={vi.fn()}
        settingsOpen={false}
        onOpenSettings={vi.fn()}
        theme="light"
        onToggleTheme={vi.fn()}
        info={INFO}
        modeLabel="本地核心"
      />,
    );

    await user.click(screen.getByRole("button", { name: "置顶「季度预算」" }));
    expect(history.togglePin).toHaveBeenCalledWith(entry);

    await user.click(screen.getByRole("button", { name: "删除历史「季度预算」" }));
    await user.click(screen.getByRole("button", { name: "确认删除「季度预算」" }));
    expect(history.remove).toHaveBeenCalledWith("h-1");

    await user.click(screen.getByRole("button", { name: "清空" }));
    const dialog = screen.getByRole("dialog", { name: "清空搜索历史？" });
    expect(dialog).toHaveTextContent("您的本地条目库与持久记忆不会受到任何影响");
    await user.click(within(dialog).getByLabelText("同时清空已置顶的历史记录"));
    await user.click(within(dialog).getByRole("button", { name: "确认清空" }));
    expect(history.clearAll).toHaveBeenCalledWith(true);
  });

  it("底部保留使用说明入口，展开与折叠态均可点击打开", async () => {
    const user = userEvent.setup();
    const onOpenGuide = vi.fn();

    const { rerender } = render(
      <SearchHistoryDrawer
        open={true}
        onToggleOpen={vi.fn()}
        history={makeHistory()}
        activeHistoryId={null}
        onSelectEntry={vi.fn()}
        onNewSearch={vi.fn()}
        taskOpen={false}
        runningTaskCount={0}
        onOpenTasks={vi.fn()}
        settingsOpen={false}
        onOpenSettings={vi.fn()}
        theme="light"
        onToggleTheme={vi.fn()}
        guideOpen={false}
        onOpenGuide={onOpenGuide}
        info={INFO}
        modeLabel="本地核心"
      />,
    );

    const guideBtn = screen.getByRole("button", { name: "使用说明" });
    expect(guideBtn).toHaveAttribute("aria-haspopup", "dialog");
    expect(guideBtn).toHaveAttribute("aria-expanded", "false");
    expect(guideBtn).toHaveTextContent("使用说明");

    await user.click(guideBtn);
    expect(onOpenGuide).toHaveBeenCalledTimes(1);

    rerender(
      <SearchHistoryDrawer
        open={false}
        onToggleOpen={vi.fn()}
        history={makeHistory()}
        activeHistoryId={null}
        onSelectEntry={vi.fn()}
        onNewSearch={vi.fn()}
        taskOpen={false}
        runningTaskCount={0}
        onOpenTasks={vi.fn()}
        settingsOpen={false}
        onOpenSettings={vi.fn()}
        theme="light"
        onToggleTheme={vi.fn()}
        guideOpen={true}
        onOpenGuide={onOpenGuide}
        info={INFO}
        modeLabel="本地核心"
      />,
    );

    const collapsedGuideBtn = screen.getByRole("button", { name: "使用说明" });
    expect(collapsedGuideBtn).toHaveAttribute("aria-expanded", "true");
    await user.click(collapsedGuideBtn);
    expect(onOpenGuide).toHaveBeenCalledTimes(2);
  });
});
