import { beforeEach, describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "./DesktopBridge";
import { TauriDesktopBridge } from "./TauriDesktopBridge";

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

const item = {
  id: "item-1",
  title: "真实核心条目",
  primaryType: "note" as const,
  content: "来自本地核心的正文",
  tags: [],
  source: { kind: "text" as const, label: "手动输入", location: "inline:item-1" },
  securityLevel: "normal" as const,
  saveMode: "inline" as const,
  createdAt: "2026-11-26T12:00:00.000000+00:00",
  updatedAt: "2026-11-26T12:00:00.000000+00:00",
  revision: 1,
};

describe("TauriDesktopBridge", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("声明真实的本地核心持久化模式", () => {
    const bridge = new TauriDesktopBridge();

    expect(bridge.info.runtime).toBe("tauri");
    expect(bridge.info.storage).toBe("local-core");
    expect(bridge.info.persistence).toBe(true);
    expect(bridge.info.description).toContain("核心");
  });

  it("captureText 通过 Tauri 命令转发输入并返回核心 DTO", async () => {
    invokeMock.mockResolvedValueOnce({ item, jobId: null });
    const bridge = new TauriDesktopBridge();
    const input = { text: "要保存的正文", title: "标题" };

    const result = await bridge.captureText(input);

    expect(invokeMock).toHaveBeenCalledWith("capture_text", { input });
    expect(result.item.id).toBe("item-1");
    expect(result.jobId).toBeNull();
  });

  it("captureFile 通过 Tauri 命令传递用户选中的绝对路径", async () => {
    invokeMock.mockResolvedValueOnce({ item, jobId: "job-1" });
    const bridge = new TauriDesktopBridge();

    const result = await bridge.captureFile("C:\\docs\\report.pdf");

    expect(invokeMock).toHaveBeenCalledWith("capture_file", {
      path: "C:\\docs\\report.pdf",
    });
    expect(result.item.id).toBe("item-1");
    expect(result.jobId).toBe("job-1");
  });

  it("空查询走 list 形状的调用，非空查询带上查询和数量", async () => {
    invokeMock.mockResolvedValue({ items: [], total: 0, query: "" });
    const bridge = new TauriDesktopBridge();

    await bridge.searchItems();
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "",
      limit: null,
    });

    await bridge.searchItems({ query: "项目", limit: 20 });
    expect(invokeMock).toHaveBeenLastCalledWith("search_items", {
      query: "项目",
      limit: 20,
    });
  });

  it("getItem 与 openMainWindow 调用固定命令", async () => {
    invokeMock.mockResolvedValueOnce(item);
    invokeMock.mockResolvedValueOnce(undefined);
    const bridge = new TauriDesktopBridge();

    await expect(bridge.getItem("item-1")).resolves.toEqual(item);
    await bridge.openMainWindow();

    expect(invokeMock).toHaveBeenNthCalledWith(1, "get_item", { id: "item-1" });
    expect(invokeMock).toHaveBeenNthCalledWith(2, "open_main_window", {});
  });

  it("把 Rust CoreError 映射为稳定错误码，不伪装保存成功", async () => {
    invokeMock.mockRejectedValueOnce({
      code: "unauthorized",
      message: "本地核心拒绝了本次请求（令牌无效或核心已重启）。",
    });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.captureText({ text: "内容" })).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "unauthorized",
      message: "本地核心拒绝了本次请求（令牌无效或核心已重启）。",
    });
  });

  it("未知结构化错误码映射为 core_error，普通异常映射为 core_unavailable", async () => {
    invokeMock.mockRejectedValueOnce({ code: "future_code", message: "未知错误" });
    const bridge = new TauriDesktopBridge();

    await expect(bridge.searchItems()).rejects.toMatchObject({
      code: "core_error",
      message: "未知错误",
    });

    invokeMock.mockRejectedValue("命名管道不可用");
    const failure = await bridge.searchItems().catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(DesktopBridgeError);
    expect(failure).toMatchObject({
      code: "core_unavailable",
      message: "命名管道不可用",
    });
  });
});
