import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { createBridgeStub } from "../test/bridgeStub";
import { ItemQuickActions } from "./ItemQuickActions";

const SECRET = "s3cr3t-value";

function stubClipboard(): ReturnType<typeof vi.fn> {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(window.navigator, "clipboard", {
    value: { writeText },
    configurable: true,
  });
  return writeText;
}

function removeClipboard(): void {
  Object.defineProperty(window.navigator, "clipboard", {
    value: undefined,
    configurable: true,
  });
}

function renderPanel(
  overrides: {
    bridge?: DesktopBridge;
    hasSecret?: boolean;
    isLocalPath?: boolean;
    sourceUrl?: string | null;
    onClose?: () => void;
  } = {},
) {
  const bridge = overrides.bridge ?? createBridgeStub();
  const onClose = overrides.onClose ?? vi.fn();
  render(
    <ItemQuickActions
      itemId="item-1"
      title="测试条目"
      hasSecret={overrides.hasSecret ?? false}
      isLocalPath={overrides.isLocalPath ?? false}
      sourceUrl={overrides.sourceUrl}
      bridge={bridge}
      onClose={onClose}
    />,
  );
  return { bridge, onClose };
}

describe("ItemQuickActions 卡片右键快捷操作", () => {
  it("面板挂载即把焦点移入第一个按钮", () => {
    renderPanel({ isLocalPath: true });
    expect(document.activeElement).toBe(
      screen.getByRole("button", { name: "打开" }),
    );
  });

  it("密码卡只提供复制：解密后写入剪贴板，明文不出现在 DOM", async () => {
    const writeText = stubClipboard();
    const bridge = createBridgeStub({
      revealSecret: vi
        .fn<DesktopBridge["revealSecret"]>()
        .mockResolvedValue({ secret: SECRET }),
    });
    renderPanel({ bridge, hasSecret: true });

    expect(
      screen.queryByRole("button", { name: "打开" }),
    ).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "复制" }));

    expect(await screen.findByRole("status")).toHaveTextContent(
      "已复制密码到剪贴板",
    );
    expect(bridge.revealSecret).toHaveBeenCalledWith("item-1");
    expect(writeText).toHaveBeenCalledWith(SECRET);
    expect(document.body.textContent ?? "").not.toContain(SECRET);
  });

  it("解密失败按稳定原因给文案，不回显任何明文", async () => {
    stubClipboard();
    // 测试桩默认拒绝：secret_store_error / no_secret。
    const { bridge } = renderPanel({ hasSecret: true });

    fireEvent.click(screen.getByRole("button", { name: "复制" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "这条记录没有保存密码",
    );
    expect(bridge.revealSecret).toHaveBeenCalledTimes(1);
  });

  it("剪贴板不可用时不触发解密", async () => {
    removeClipboard();
    const bridge = createBridgeStub({
      revealSecret: vi
        .fn<DesktopBridge["revealSecret"]>()
        .mockResolvedValue({ secret: SECRET }),
    });
    renderPanel({ bridge, hasSecret: true });

    fireEvent.click(screen.getByRole("button", { name: "复制" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "无法访问剪贴板",
    );
    expect(bridge.revealSecret).not.toHaveBeenCalled();
  });

  it("文件 / 文件夹卡提供打开与定位，并调用对应桥接方法", async () => {
    const { bridge } = renderPanel({ isLocalPath: true });

    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    await waitFor(() =>
      expect(bridge.openItemWithDefaultApp).toHaveBeenCalledWith({
        itemId: "item-1",
      }),
    );
    // 测试桩是 mock 运行时：如实说明没有真正打开本机文件。
    expect(await screen.findByRole("status")).toHaveTextContent(
      "未真正打开本机文件",
    );

    fireEvent.click(screen.getByRole("button", { name: "定位" }));
    await waitFor(() =>
      expect(bridge.revealItemInFileManager).toHaveBeenCalledWith({
        itemId: "item-1",
      }),
    );
  });

  it("桥接失败时展示真实错误", async () => {
    const bridge = createBridgeStub({
      openItemWithDefaultApp: vi
        .fn<DesktopBridge["openItemWithDefaultApp"]>()
        .mockRejectedValue(new Error("无法用系统默认程序打开该文件。")),
    });
    renderPanel({ bridge, isLocalPath: true });

    fireEvent.click(screen.getByRole("button", { name: "打开" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "无法用系统默认程序打开该文件。",
    );
  });

  it("Esc 关闭面板且不冒泡到窗口级监听", () => {
    const onClose = vi.fn();
    const windowKeyDown = vi.fn();
    window.addEventListener("keydown", windowKeyDown);
    renderPanel({ isLocalPath: true, onClose });

    fireEvent.keyDown(screen.getByRole("group"), { key: "Escape" });

    expect(onClose).toHaveBeenCalledTimes(1);
    expect(windowKeyDown).not.toHaveBeenCalled();
    window.removeEventListener("keydown", windowKeyDown);
  });

  it("↑/↓ 在面板按钮之间移动焦点", () => {
    renderPanel({ isLocalPath: true });
    const open = screen.getByRole("button", { name: "打开" });
    const reveal = screen.getByRole("button", { name: "定位" });
    expect(document.activeElement).toBe(open);

    fireEvent.keyDown(screen.getByRole("group"), { key: "ArrowDown" });
    expect(document.activeElement).toBe(reveal);

    fireEvent.keyDown(screen.getByRole("group"), { key: "ArrowDown" });
    expect(document.activeElement).toBe(open);

    fireEvent.keyDown(screen.getByRole("group"), { key: "ArrowUp" });
    expect(document.activeElement).toBe(reveal);
  });

  it("网页卡提供打开网页与复制链接，不显示本机打开/定位", async () => {
    const writeText = stubClipboard();
    const { bridge } = renderPanel({
      sourceUrl: "https://example.com/article",
    });

    expect(
      screen.queryByRole("button", { name: "打开" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "定位" }),
    ).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "打开网页" }));
    await waitFor(() =>
      expect(bridge.openItemUrl).toHaveBeenCalledWith({ itemId: "item-1" }),
    );
    expect(await screen.findByRole("status")).toHaveTextContent("未真正打开网页");

    fireEvent.click(screen.getByRole("button", { name: "复制链接" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("https://example.com/article"),
    );
    expect(await screen.findByRole("status")).toHaveTextContent(
      "已复制网页链接",
    );
  });
});
