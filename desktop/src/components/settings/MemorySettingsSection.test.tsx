import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { MemorySettingsSection } from "./MemorySettingsSection";
import { DesktopBridgeError } from "../../bridge/DesktopBridge";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  MemoryClearBehaviorHistoryResult,
  MemoryEntryDetail,
  MemoryEntryPage,
  MemoryEntrySummary,
  MemorySettingsView,
} from "../../bridge/types";
import { TEST_MEMORY_SETTINGS, createBridgeStub } from "../../test/bridgeStub";

/** 一条可预测的条目摘要：默认偏好 / 候选 / 未确认。 */
function entry(
  overrides: Partial<MemoryEntrySummary> = {},
): MemoryEntrySummary {
  return {
    entryId: "mem-1",
    kind: "preference",
    status: "candidate",
    origin: "user",
    isDerived: false,
    pinned: false,
    userConfirmed: false,
    intent: "organize",
    evidenceState: "supported",
    revision: 1,
    updatedAt: "2026-01-02T03:04:05.000Z",
    ref: "iwmem1.ref-1",
    ...overrides,
  };
}

function page(
  entries: MemoryEntrySummary[],
  cursor: string | null = null,
): MemoryEntryPage {
  return { entries, count: entries.length, limit: 20, cursor };
}

function detail(
  summary: MemoryEntrySummary,
  content: string,
  nextOffset: number | null = null,
): MemoryEntryDetail {
  return { entry: summary, content, current: true, nextOffset };
}

function renderSection(overrides: Partial<DesktopBridge> = {}) {
  const bridge = createBridgeStub(overrides);
  const view = render(<MemorySettingsSection active bridge={bridge} />);
  return { bridge, ...view };
}

const firstPage = page([entry()], null);

describe("MemorySettingsSection", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("三个开关的初始值来自 getMemorySettings，全部未改时保存禁用", async () => {
    const settings: MemorySettingsView = {
      demandCollectionEnabled: false,
      storeQueryText: true,
      sessionPreferenceCandidates: true,
      settingsRevision: 4,
      defaults: false,
    };
    const bridge = createBridgeStub({
      getMemorySettings: vi.fn().mockResolvedValue(settings),
      memoryFind: vi.fn().mockResolvedValue(page([], null)),
    });
    render(<MemorySettingsSection active bridge={bridge} />);

    expect(await screen.findByTestId("memory-demand-collection")).not.toBeChecked();
    expect(screen.getByTestId("memory-store-query-text")).toBeChecked();
    expect(screen.getByTestId("memory-session-preferences")).toBeChecked();
    expect(screen.getByTestId("memory-settings-revision")).toHaveTextContent(
      "设置版本 4",
    );
    expect(
      screen.queryByTestId("memory-settings-defaults-badge"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("memory-settings-save")).toBeDisabled();
    expect(bridge.getMemorySettings).toHaveBeenCalledTimes(1);
    expect(bridge.updateMemorySettings).not.toHaveBeenCalled();
  });

  it("保存只提交被改动的字段，成功后用返回的 view 覆盖并按新版本显示", async () => {
    const user = userEvent.setup();
    const updateMemorySettings = vi.fn().mockResolvedValue({
      ...TEST_MEMORY_SETTINGS,
      sessionPreferenceCandidates: true,
      settingsRevision: 7,
      defaults: false,
    });
    const bridge = createBridgeStub({
      memoryFind: vi.fn().mockResolvedValue(page([], null)),
      updateMemorySettings,
    });
    render(<MemorySettingsSection active bridge={bridge} />);

    const sessionToggle = await screen.findByTestId(
      "memory-session-preferences",
    );
    expect(screen.getByTestId("memory-settings-save")).toBeDisabled();
    await user.click(sessionToggle);
    expect(screen.getByTestId("memory-settings-save")).toBeEnabled();

    await user.click(screen.getByTestId("memory-settings-save"));

    expect(updateMemorySettings).toHaveBeenCalledWith({
      sessionPreferenceCandidates: true,
    });
    expect(await screen.findByTestId("memory-settings-saved")).toHaveTextContent(
      "版本 7",
    );
    expect(screen.getByTestId("memory-settings-revision")).toHaveTextContent(
      "设置版本 7",
    );
    // 保存成功后的视图 defaults=false，默认设置徽标消失，按钮回到禁用。
    expect(
      screen.queryByTestId("memory-settings-defaults-badge"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("memory-settings-save")).toBeDisabled();
    expect(sessionToggle).toBeChecked();
  });

  it("defaults 为 true 时显示默认设置徽标", async () => {
    renderSection({ memoryFind: vi.fn().mockResolvedValue(page([], null)) });

    expect(
      await screen.findByTestId("memory-settings-defaults-badge"),
    ).toHaveTextContent("默认设置");
  });

  it("清除行为历史先申请一次性令牌，确认后才消费令牌并刷新条目", async () => {
    const user = userEvent.setup();
    const token = "once-token-8f3a-secret";
    const consoleSpies = [
      vi.spyOn(console, "log").mockImplementation(() => undefined),
      vi.spyOn(console, "info").mockImplementation(() => undefined),
      vi.spyOn(console, "warn").mockImplementation(() => undefined),
      vi.spyOn(console, "error").mockImplementation(() => undefined),
    ];
    const memoryRequestConfirmation = vi.fn().mockResolvedValue({
      token,
      operation: "memory_clear_behavior_history",
    });
    const memoryClearBehaviorHistory = vi
      .fn<DesktopBridge["memoryClearBehaviorHistory"]>()
      .mockResolvedValue({
        clearedEvents: 3,
        clearedDerivedDemands: 2,
        keptEntries: 5,
        occurredAt: "2026-01-02T03:04:05.000Z",
      } satisfies MemoryClearBehaviorHistoryResult);
    const memoryFind = vi.fn().mockResolvedValue(firstPage);
    const bridge = createBridgeStub({
      memoryFind,
      memoryRequestConfirmation,
      memoryClearBehaviorHistory,
    });
    render(<MemorySettingsSection active bridge={bridge} />);

    await user.click(await screen.findByTestId("memory-clear-history"));

    expect(memoryRequestConfirmation).toHaveBeenCalledWith({
      operation: "memory_clear_behavior_history",
    });
    // 令牌到手后先弹确认，此时尚未清除任何数据。
    const confirm = await screen.findByTestId("memory-clear-history-confirm");
    expect(memoryClearBehaviorHistory).not.toHaveBeenCalled();
    expect(localStorage.length).toBe(0);
    expect(document.body.innerHTML).not.toContain(token);
    expect(window.location.href).not.toContain(token);

    await user.click(confirm);

    await waitFor(() =>
      expect(memoryClearBehaviorHistory).toHaveBeenCalledWith({
        confirmationToken: token,
      }),
    );
    expect(await screen.findByTestId("memory-clear-result")).toHaveTextContent(
      "已清除 3 条行为事件与 2 条派生需求，保留了 5 条用户条目",
    );
    // 清除成功后重新读取第一页条目。
    await waitFor(() => expect(memoryFind).toHaveBeenCalledTimes(2));

    // 令牌只在内存：不落 localStorage、不写 console、不进入 DOM 或错误文案。
    expect(localStorage.length).toBe(0);
    expect(JSON.stringify({ ...localStorage })).not.toContain(token);
    expect(document.body.innerHTML).not.toContain(token);
    const logged = consoleSpies.flatMap((spy) =>
      spy.mock.calls.map((args) => args.map(String).join(" ")),
    );
    // 令牌不写 console：整个流程里没有任何一行日志带着它（也不该有日志）。
    expect(logged.join("\n")).not.toContain(token);
    expect(logged).toHaveLength(0);
    expect(screen.queryByText(token)).not.toBeInTheDocument();
  });

  it("运行中切走分区会丢弃一次性令牌，重新进入必须重新发起确认", async () => {
    const user = userEvent.setup();
    const getMemorySettings = vi
      .fn<DesktopBridge["getMemorySettings"]>()
      .mockResolvedValue({ ...TEST_MEMORY_SETTINGS });
    const memoryFind = vi
      .fn<DesktopBridge["memoryFind"]>()
      .mockResolvedValue(firstPage);
    const memoryRequestConfirmation = vi
      .fn<DesktopBridge["memoryRequestConfirmation"]>()
      .mockResolvedValueOnce({
        token: "token-first",
        operation: "memory_clear_behavior_history",
      })
      .mockResolvedValueOnce({
        token: "token-second",
        operation: "memory_clear_behavior_history",
      });
    const memoryClearBehaviorHistory = vi
      .fn<DesktopBridge["memoryClearBehaviorHistory"]>()
      .mockResolvedValue({
        clearedEvents: 0,
        clearedDerivedDemands: 0,
        keptEntries: 0,
        occurredAt: "2026-01-02T03:04:05.000Z",
      });
    const bridge = createBridgeStub({
      getMemorySettings,
      memoryFind,
      memoryRequestConfirmation,
      memoryClearBehaviorHistory,
    });
    const view = render(<MemorySettingsSection active bridge={bridge} />);

    await user.click(await screen.findByTestId("memory-clear-history"));
    expect(
      await screen.findByTestId("memory-clear-history-confirm"),
    ).toBeInTheDocument();

    // 切走分区：确认步骤与令牌一起丢弃。
    view.rerender(<MemorySettingsSection active={false} bridge={bridge} />);
    view.rerender(<MemorySettingsSection active bridge={bridge} />);
    // 重新进入会重新读取设置与条目；等这两个请求落地，避免测试外的状态更新。
    await waitFor(() => expect(getMemorySettings).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(memoryFind).toHaveBeenCalledTimes(2));

    expect(
      screen.queryByTestId("memory-clear-history-confirm"),
    ).not.toBeInTheDocument();
    expect(memoryClearBehaviorHistory).not.toHaveBeenCalled();

    // 旧令牌已丢弃：必须重新申请，确认后消费的是新令牌。
    await user.click(screen.getByTestId("memory-clear-history"));
    expect(memoryRequestConfirmation).toHaveBeenCalledTimes(2);
    await user.click(await screen.findByTestId("memory-clear-history-confirm"));
    await waitFor(() =>
      expect(memoryClearBehaviorHistory).toHaveBeenCalledWith({
        confirmationToken: "token-second",
      }),
    );
    expect(memoryClearBehaviorHistory).toHaveBeenCalledTimes(1);
  });

  it("令牌过期时显示确认已过期，不复用令牌且不把令牌拼进错误文案", async () => {
    const user = userEvent.setup();
    const token = "expired-token-do-not-print";
    const memoryRequestConfirmation = vi
      .fn<DesktopBridge["memoryRequestConfirmation"]>()
      .mockResolvedValue({
        token,
        operation: "memory_clear_behavior_history",
      });
    const memoryClearBehaviorHistory = vi
      .fn<DesktopBridge["memoryClearBehaviorHistory"]>()
      .mockRejectedValue(
        new DesktopBridgeError(
          "一次性确认令牌无效或已使用。",
          "memory_confirmation_required",
        ),
      );
    const bridge = createBridgeStub({
      memoryFind: vi.fn().mockResolvedValue(firstPage),
      memoryRequestConfirmation,
      memoryClearBehaviorHistory,
    });
    render(<MemorySettingsSection active bridge={bridge} />);

    await user.click(await screen.findByTestId("memory-clear-history"));
    await user.click(await screen.findByTestId("memory-clear-history-confirm"));

    const message = await screen.findByText("确认已过期，请重新发起");
    expect(message).toBeInTheDocument();
    // 令牌确实交给了消费方，但不会出现在错误文案或页面任何文本里。
    expect(memoryClearBehaviorHistory).toHaveBeenCalledWith({
      confirmationToken: token,
    });
    expect(message.textContent).not.toContain(token);
    expect(document.body.innerHTML).not.toContain(token);
    // 失败后确认步骤关闭，用户需要重新申请令牌。
    expect(
      screen.queryByTestId("memory-clear-history-confirm"),
    ).not.toBeInTheDocument();
    expect(screen.getByTestId("memory-clear-history")).toBeEnabled();
    expect(memoryClearBehaviorHistory).toHaveBeenCalledTimes(1);
  });

  it("条目列表渲染标题与徽标且不含正文，cursor 为 null 时隐藏加载更多", async () => {
    const pinned = entry({
      entryId: "mem-pinned",
      pinned: true,
      userConfirmed: false,
      evidenceState: "missing",
      ref: "iwmem1.pinned-1",
    });
    const note = entry({
      entryId: "mem-note",
      kind: "note",
      status: "active",
      intent: null,
      pinned: false,
      userConfirmed: true,
      evidenceState: "supported",
      revision: 3,
      ref: "iwmem1.note-3",
    });
    const memoryRead = vi
      .fn<DesktopBridge["memoryRead"]>()
      .mockResolvedValue(detail(pinned, "列表里不应出现的正文"));
    renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([pinned, note], null)),
      memoryRead,
    });

    const items = await screen.findAllByTestId("memory-entry");
    expect(items).toHaveLength(2);

    const first = items[0];
    expect(within(first).getByText("整理偏好")).toBeInTheDocument();
    expect(within(first).getByText("偏好")).toBeInTheDocument();
    expect(within(first).getByText("候选")).toBeInTheDocument();
    expect(within(first).getByText("已固定")).toBeInTheDocument();
    expect(within(first).getByText("未确认")).toBeInTheDocument();
    expect(within(first).getByText("证据缺失")).toBeInTheDocument();

    const second = items[1];
    // 没有 intent 时标题与 kind 徽标都是「笔记」，两处都要出现。
    expect(within(second).getAllByText("笔记")).toHaveLength(2);
    expect(within(second).getByText("生效")).toBeInTheDocument();
    expect(within(second).getByText("已确认")).toBeInTheDocument();
    expect(within(second).getByText("证据充分")).toBeInTheDocument();
    expect(within(second).queryByText("已固定")).not.toBeInTheDocument();

    const list = await screen.findByTestId("memory-entry-list");
    expect(within(list).queryByText("列表里不应出现的正文")).not.toBeInTheDocument();
    expect(memoryRead).not.toHaveBeenCalled();
    expect(screen.queryByTestId("memory-load-more")).not.toBeInTheDocument();
  });

  it("加载更多条目按 cursor 追加并隐藏到最后一页", async () => {
    const user = userEvent.setup();
    const first = entry({ entryId: "mem-a", ref: "iwmem1.a" });
    const second = entry({
      entryId: "mem-b",
      kind: "demand",
      intent: "retrieve",
      ref: "iwmem1.b",
    });
    const memoryFind = vi
      .fn<DesktopBridge["memoryFind"]>()
      .mockResolvedValueOnce(page([first], "cursor-page-2"))
      .mockResolvedValueOnce(page([second], null));
    renderSection({ memoryFind });

    expect(await screen.findAllByTestId("memory-entry")).toHaveLength(1);
    await user.click(screen.getByTestId("memory-load-more"));

    await waitFor(() =>
      expect(screen.getAllByTestId("memory-entry")).toHaveLength(2),
    );
    expect(memoryFind).toHaveBeenNthCalledWith(2, {
      limit: 20,
      cursor: "cursor-page-2",
    });
    expect(screen.getByText("检索需求")).toBeInTheDocument();
    expect(screen.queryByTestId("memory-load-more")).not.toBeInTheDocument();
  });

  it("点条目读取正文，nextOffset 非空时追加下一页", async () => {
    const user = userEvent.setup();
    const summary = entry({ ref: "iwmem1.page-1", revision: 2 });
    const memoryRead = vi
      .fn<DesktopBridge["memoryRead"]>()
      .mockResolvedValueOnce(detail(summary, "第一页", 3))
      .mockResolvedValueOnce(detail({ ...summary, revision: 2 }, "第二页", null));
    renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([summary], null)),
      memoryRead,
    });

    const item = await screen.findByTestId("memory-entry");
    await user.click(within(item).getByRole("button"));

    expect(await screen.findByTestId("memory-entry-content")).toHaveTextContent(
      "第一页",
    );
    expect(memoryRead).toHaveBeenNthCalledWith(1, "iwmem1.page-1");

    await user.click(screen.getByTestId("memory-entry-content-more"));

    await waitFor(() =>
      expect(screen.getByTestId("memory-entry-content")).toHaveTextContent(
        "第一页第二页",
      ),
    );
    expect(memoryRead).toHaveBeenNthCalledWith(2, "iwmem1.page-1", 3);
    expect(
      screen.queryByTestId("memory-entry-content-more"),
    ).not.toBeInTheDocument();
  });

  it("反馈带 expectedRevision，成功后替换列表里的那一条", async () => {
    const user = userEvent.setup();
    const summary = entry({ revision: 4, ref: "iwmem1.feedback-4" });
    const updated: MemoryEntrySummary = {
      ...summary,
      status: "active",
      userConfirmed: true,
      revision: 5,
      updatedAt: "2026-01-03T03:04:05.000Z",
      ref: "iwmem1.feedback-5",
    };
    const memoryFeedback = vi
      .fn<DesktopBridge["memoryFeedback"]>()
      .mockResolvedValue(updated);
    renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([summary], null)),
      memoryRead: vi.fn().mockResolvedValue(detail(summary, "正文")),
      memoryFeedback,
    });

    const item = await screen.findByTestId("memory-entry");
    expect(within(item).getByText("未确认")).toBeInTheDocument();
    await user.click(within(item).getByRole("button"));
    await screen.findByTestId("memory-entry-content");

    await user.click(screen.getByTestId("memory-feedback-confirm"));

    expect(memoryFeedback).toHaveBeenCalledWith({
      entryId: "mem-1",
      action: "confirm",
      expectedRevision: 4,
    });
    await waitFor(() =>
      expect(screen.getByTestId("memory-entry")).toHaveTextContent("已确认"),
    );
    expect(screen.getAllByTestId("memory-entry")).toHaveLength(1);
    expect(
      screen.queryByTestId("memory-entry-list"),
    ).not.toHaveTextContent("未确认");
  });

  it("已 pinned 的条目反馈按钮改为取消固定并发送 unpin", async () => {
    const user = userEvent.setup();
    const summary = entry({ pinned: true, revision: 2 });
    const memoryFeedback = vi
      .fn<DesktopBridge["memoryFeedback"]>()
      .mockResolvedValue({ ...summary, pinned: false, revision: 3 });
    renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([summary], null)),
      memoryRead: vi.fn().mockResolvedValue(detail(summary, "正文")),
      memoryFeedback,
    });

    const item = await screen.findByTestId("memory-entry");
    await user.click(within(item).getByRole("button"));
    await screen.findByTestId("memory-entry-content");

    const pinButton = screen.getByTestId("memory-feedback-pin");
    expect(pinButton).toHaveTextContent("取消固定");
    await user.click(pinButton);

    expect(memoryFeedback).toHaveBeenCalledWith({
      entryId: "mem-1",
      action: "unpin",
      expectedRevision: 2,
    });
  });

  it("版本冲突给出重新读取文案并自动重读该条", async () => {
    const user = userEvent.setup();
    const summary = entry({ revision: 1 });
    const memoryRead = vi
      .fn<DesktopBridge["memoryRead"]>()
      .mockResolvedValueOnce(detail(summary, "第一次正文"))
      .mockResolvedValueOnce(
        detail({ ...summary, revision: 2 }, "重新读取的正文"),
      );
    renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([summary], null)),
      memoryRead,
      memoryFeedback: vi
        .fn<DesktopBridge["memoryFeedback"]>()
        .mockRejectedValue(
          new DesktopBridgeError("记忆条目版本冲突。", "memory_revision_conflict"),
        ),
    });

    const item = await screen.findByTestId("memory-entry");
    await user.click(within(item).getByRole("button"));
    await screen.findByText("第一次正文");

    await user.click(screen.getByTestId("memory-feedback-confirm"));

    expect(
      await screen.findByText("条目已被修改，请重新读取"),
    ).toBeInTheDocument();
    await waitFor(() => expect(memoryRead).toHaveBeenCalledTimes(2));
    expect(
      await screen.findByText("重新读取的正文"),
    ).toBeInTheDocument();
  });

  it("memory_not_found / memory_suppressed / memory_invalid_ref 的文案映射", async () => {
    const user = userEvent.setup();

    const notFound = renderSection({
      memoryFind: vi
        .fn<DesktopBridge["memoryFind"]>()
        .mockRejectedValue(
          new DesktopBridgeError("记忆条目不存在。", "memory_not_found"),
        ),
    });
    expect(
      await screen.findByText("条目不存在或已被遗忘"),
    ).toBeInTheDocument();
    notFound.unmount();

    const invalidRef = renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([entry()], null)),
      memoryRead: vi
        .fn<DesktopBridge["memoryRead"]>()
        .mockRejectedValue(
          new DesktopBridgeError("记忆引用无效。", "memory_invalid_ref"),
        ),
    });
    await user.click(
      within(await screen.findByTestId("memory-entry")).getByRole("button"),
    );
    expect(await screen.findByText("引用已失效")).toBeInTheDocument();
    invalidRef.unmount();

    renderSection({
      memoryFind: vi.fn().mockResolvedValue(page([entry()], null)),
      memoryRead: vi
        .fn<DesktopBridge["memoryRead"]>()
        .mockRejectedValue(
          new DesktopBridgeError("主题已被遗忘。", "memory_suppressed"),
        ),
    });
    await user.click(
      within(await screen.findByTestId("memory-entry")).getByRole("button"),
    );
    expect(await screen.findByText("该主题已被遗忘")).toBeInTheDocument();
  });

  it("memory_cursor_expired 与 validation_error(field=limit) 的文案映射", async () => {
    const user = userEvent.setup();

    const expired = renderSection({
      memoryFind: vi
        .fn<DesktopBridge["memoryFind"]>()
        .mockResolvedValueOnce(page([entry()], "stale-cursor"))
        .mockRejectedValueOnce(
          new DesktopBridgeError("记忆游标已过期。", "memory_cursor_expired"),
        ),
    });
    await user.click(await screen.findByTestId("memory-load-more"));
    expect(
      await screen.findByText("列表已过期，请重新加载"),
    ).toBeInTheDocument();
    expired.unmount();

    renderSection({
      memoryFind: vi
        .fn<DesktopBridge["memoryFind"]>()
        .mockRejectedValue(
          new DesktopBridgeError("limit 必须是 1–100 的整数。", "validation_error", {
            field: "limit",
          }),
        ),
    });
    expect(
      await screen.findByText("条目数量必须是 1–100 的整数。"),
    ).toBeInTheDocument();
  });

  it("其它错误走 describeError 的真实文案", async () => {
    renderSection({
      memoryFind: vi
        .fn<DesktopBridge["memoryFind"]>()
        .mockRejectedValue(new Error("核心连接中断")),
    });

    expect(await screen.findByText("核心连接中断")).toBeInTheDocument();
  });
});
