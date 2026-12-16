import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { applyLocaleSettingsSnapshot } from "../i18n";
import { createBridgeStub } from "../test/bridgeStub";
import { CaptureOverlayApp } from "./CaptureOverlayApp";

type EventCallback = (event: { payload: unknown }) => void;

const listeners = new Map<string, Set<EventCallback>>();
const unlistenSpies: Array<ReturnType<typeof vi.fn>> = [];

const listenMock = vi.fn(async (eventName: string, cb: EventCallback) => {
  let set = listeners.get(eventName);
  if (!set) {
    set = new Set();
    listeners.set(eventName, set);
  }
  set.add(cb);
  const stop = vi.fn(() => {
    set?.delete(cb);
  });
  unlistenSpies.push(stop);
  return stop;
});

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: [string, EventCallback]) => listenMock(...args),
}));

function emitTauriEvent(eventName: string, payload: unknown): void {
  const callbacks = listeners.get(eventName);
  if (!callbacks) {
    return;
  }
  for (const cb of [...callbacks]) {
    cb({ payload });
  }
}

function createTauriBridgeStub(overrides: Partial<DesktopBridge> = {}) {
  const base = createBridgeStub();
  return createBridgeStub({
    ...overrides,
    info: { ...base.info, runtime: "tauri", ...overrides.info },
  });
}

describe("CaptureOverlayApp 非激活采集浮窗", () => {
  beforeEach(() => {
    listeners.clear();
    unlistenSpies.length = 0;
    listenMock.mockClear();
  });

  afterEach(() => {
    listeners.clear();
    unlistenSpies.length = 0;
    applyLocaleSettingsSnapshot({
      preference: "zh-CN",
      resolved: "zh-CN",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });
  });

  it("按 seq 渲染 toast 并忽略重复或过期事件（含隐藏后冷启动重放）", async () => {
    const bridge = createTauriBridgeStub();
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledWith(
        "capture-overlay:update",
        expect.any(Function),
      );
      expect(listenMock).toHaveBeenCalledWith(
        "capture-overlay:hide",
        expect.any(Function),
      );
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 2,
        tone: "success",
        title: "已添加图片",
        message: "已保存「diagram.png」",
        itemId: "item-2",
      });
    });

    expect(screen.getByTestId("capture-toast")).toHaveAttribute(
      "data-tone",
      "success",
    );
    expect(screen.getByText("已添加图片")).toBeInTheDocument();
    expect(screen.getByText("已保存「diagram.png」")).toBeInTheDocument();

    // 重复或更小 seq 应被忽略。
    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 2,
        tone: "error",
        title: "重复消息",
        message: "不应覆盖",
      });
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 1,
        tone: "error",
        title: "过期消息",
        message: "不应覆盖",
      });
    });
    expect(screen.queryByText("重复消息")).not.toBeInTheDocument();
    expect(screen.queryByText("过期消息")).not.toBeInTheDocument();

    // capture-overlay:hide 清空视图，但保留单调 seq 水位。
    act(() => {
      emitTauriEvent("capture-overlay:hide", null);
    });
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 2,
        tone: "success",
        title: "迟到的重放",
        message: "不应重新出现",
      });
    });
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    // 更新更大的 seq 可正常重新展示。
    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 3,
        tone: "error",
        title: "添加失败",
        message: "文件超过大小上限",
      });
    });
    expect(screen.getByTestId("capture-toast")).toHaveAttribute(
      "data-tone",
      "error",
    );
    expect(screen.getByText("文件超过大小上限")).toBeInTheDocument();
  });

  it("鼠标移入/移出转发悬停状态", async () => {
    const bridge = createTauriBridgeStub();
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 1,
        tone: "info",
        title: "正在导入",
        message: "已收入队列",
      });
    });

    const slot = screen.getByTestId("capture-overlay-slot");
    fireEvent.mouseEnter(slot);
    fireEvent.mouseLeave(slot);

    expect(bridge.setCaptureOverlayHover).toHaveBeenNthCalledWith(1, true, 1);
    expect(bridge.setCaptureOverlayHover).toHaveBeenNthCalledWith(2, false, 1);
    expect(fireEvent.mouseDown(slot)).toBe(false);
  });

  it("点击查看只触发 openCapturedItemInMain 而不重复调用 dismissCaptureOverlay", async () => {
    const bridge = createTauriBridgeStub();
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 1,
        tone: "success",
        title: "已添加信息",
        message: "已收入「工作纪要」",
        itemId: "item-42",
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "查看" }));

    expect(bridge.openCapturedItemInMain).toHaveBeenCalledTimes(1);
    expect(bridge.openCapturedItemInMain).toHaveBeenCalledWith("item-42");
    expect(bridge.dismissCaptureOverlay).not.toHaveBeenCalled();
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
  });

  it("点击关闭按钮或按 Escape 会隐藏并调用 dismissCaptureOverlay，卸载时清理监听", async () => {
    const bridge = createTauriBridgeStub();
    const { unmount } = render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 1,
        tone: "success",
        title: "已添加信息",
        message: "已收入「条目一」",
        itemId: "item-1",
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "关闭提示" }));
    expect(bridge.dismissCaptureOverlay).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 2,
        tone: "success",
        title: "已添加信息",
        message: "已收入「条目二」",
        itemId: "item-2",
      });
    });
    expect(screen.getByTestId("capture-toast")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(bridge.dismissCaptureOverlay).toHaveBeenCalledTimes(2);
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();

    unmount();
    expect(unlistenSpies).toHaveLength(2);
    for (const stop of unlistenSpies) {
      expect(stop).toHaveBeenCalledTimes(1);
    }
  });

  it("划词胶囊支持文本/网页标签、单次确认、查看与 stale seq 拦截", async () => {
    const bridge = createTauriBridgeStub();
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 10,
        token: 41,
        previewText: "https://example.com/guide",
        charCount: 25,
        detectedKind: "webpage",
        sourceAppName: "chrome",
        sourceProcess: "chrome.exe",
      });
    });

    const webpageBtn = screen.getByTestId("selection-confirm");
    expect(webpageBtn).toHaveTextContent("添加网页");
    expect(webpageBtn).toHaveAttribute("title", "https://example.com/guide");

    // 过期或同 seq 不应覆盖当前选区。
    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 10,
        token: 99,
        previewText: "重复消息",
        charCount: 4,
        detectedKind: "text",
      });
    });
    expect(screen.getByTestId("selection-confirm")).toHaveTextContent("添加网页");

    // 更新更大 seq 文本选区 -> 添加为信息。
    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 11,
        token: 42,
        previewText: "一段需要保存的选中摘录",
        charCount: 11,
        detectedKind: "text",
        sourceAppName: "notepad",
        sourceProcess: "notepad.exe",
      });
    });
    expect(screen.getByTestId("selection-confirm")).toHaveTextContent(
      "添加为信息",
    );
    expect(fireEvent.mouseDown(screen.getByTestId("selection-confirm"))).toBe(
      false,
    );
    expect(fireEvent.mouseDown(screen.getByTestId("selection-more"))).toBe(
      false,
    );

    const selectionSlot = screen.getByTestId("capture-overlay-slot");
    fireEvent.mouseEnter(selectionSlot);
    expect(bridge.setCaptureOverlayHover).toHaveBeenLastCalledWith(true, 11);

    await act(async () => {
      fireEvent.click(screen.getByTestId("selection-confirm"));
    });

    expect(bridge.confirmSelectionCapture).toHaveBeenCalledTimes(1);
    expect(bridge.confirmSelectionCapture).toHaveBeenCalledWith(42, undefined);
    expect(screen.getByText("已添加")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("selection-view-item"));
    expect(bridge.openCapturedItemInMain).toHaveBeenCalledWith("item-sel-1");
    expect(bridge.dismissCaptureOverlay).not.toHaveBeenCalled();
    expect(screen.queryByTestId("selection-pill")).not.toBeInTheDocument();
  });

  it("划词更多菜单支持仅本地保存、在此应用中禁用及 Escape 逐级返回/关闭", async () => {
    const bridge = createTauriBridgeStub();
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 1,
        token: 7,
        previewText: "敏感工作备忘",
        charCount: 6,
        detectedKind: "text",
        sourceAppName: "notepad",
        sourceProcess: "notepad.exe",
      });
    });

    fireEvent.click(screen.getByTestId("selection-more"));
    expect(screen.getByTestId("selection-confirm-local")).toBeInTheDocument();
    expect(screen.getByTestId("selection-exclude-app")).toBeInTheDocument();

    // 首次 Escape 从更多菜单回到默认视图，不关闭浮窗。
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.getByTestId("selection-confirm")).toBeInTheDocument();
    expect(bridge.dismissCaptureOverlay).not.toHaveBeenCalled();

    // 再次 Escape 才隐藏并通知后端。
    fireEvent.keyDown(window, { key: "Escape" });
    expect(bridge.dismissCaptureOverlay).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("selection-pill")).not.toBeInTheDocument();

    // 重新打开并点击「仅本地保存」。
    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 2,
        token: 8,
        previewText: "本地保存段落",
        charCount: 6,
        detectedKind: "text",
        sourceAppName: "notepad",
        sourceProcess: "notepad.exe",
      });
    });
    fireEvent.click(screen.getByTestId("selection-more"));
    await act(async () => {
      fireEvent.click(screen.getByTestId("selection-confirm-local"));
    });
    expect(bridge.confirmSelectionCapture).toHaveBeenCalledWith(8, "local_only");
    expect(screen.getByText("已添加")).toBeInTheDocument();

    // 打开第三条并点击「在此应用中禁用」。
    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 3,
        token: 9,
        previewText: "忽略测试",
        charCount: 4,
        detectedKind: "text",
        sourceAppName: "notepad",
        sourceProcess: "notepad.exe",
      });
    });
    fireEvent.click(screen.getByTestId("selection-more"));
    await act(async () => {
      fireEvent.click(screen.getByTestId("selection-exclude-app"));
    });
    expect(bridge.excludeSelectionApp).toHaveBeenCalledWith("notepad.exe");
    expect(screen.queryByTestId("selection-pill")).not.toBeInTheDocument();
  });

  it("确认失败显示错误胶囊可关闭，且 toast 与 selection 可按递增 seq 无缝切换", async () => {
    const bridge = createTauriBridgeStub({
      confirmSelectionCapture: vi
        .fn()
        .mockRejectedValue(new Error("该划词内容已失效")),
    });
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 1,
        tone: "info",
        title: "已入队",
        message: "正在导入文件",
      });
    });
    expect(screen.getByTestId("capture-toast")).toBeInTheDocument();

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "selection",
        seq: 2,
        token: 12,
        previewText: "快速摘录",
        charCount: 4,
        detectedKind: "text",
        sourceAppName: "code",
        sourceProcess: "code.exe",
      });
    });
    expect(screen.queryByTestId("capture-toast")).not.toBeInTheDocument();
    expect(screen.getByTestId("selection-pill")).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(screen.getByTestId("selection-confirm"));
    });
    expect(screen.getByRole("alert")).toHaveTextContent("该划词内容已失效");

    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(bridge.dismissCaptureOverlay).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("selection-pill")).not.toBeInTheDocument();
  });

  it("按当前语言解析携带 noticeKind 的结构化外部采集通知", async () => {
    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "en",
      aiOutputLanguage: "follow_content",
    });
    const bridge = createTauriBridgeStub();
    render(<CaptureOverlayApp bridge={bridge} />);

    await waitFor(() => {
      expect(listenMock).toHaveBeenCalledTimes(2);
    });

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 1,
        tone: "success",
        title: "已添加图片",
        message: "已收入图片「shot.png」",
        noticeKind: "image_captured",
        params: { title: "shot.png" },
      });
    });
    expect(screen.getByText("Image saved")).toBeInTheDocument();
    expect(
      screen.getByText('Saved image "shot.png" · Parsing in background'),
    ).toBeInTheDocument();

    act(() => {
      emitTauriEvent("capture-overlay:update", {
        mode: "toast",
        seq: 2,
        tone: "error",
        title: "添加失败",
        message: "原始中文消息",
        noticeKind: "unknown_future_kind",
      });
    });
    expect(screen.getByText("添加失败")).toBeInTheDocument();
    expect(screen.getByText("原始中文消息")).toBeInTheDocument();
  });
});
