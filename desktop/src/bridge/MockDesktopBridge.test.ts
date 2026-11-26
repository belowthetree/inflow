import { describe, expect, it, vi } from "vitest";
import { DesktopBridgeError } from "./DesktopBridge";
import { MockDesktopBridge } from "./MockDesktopBridge";
import { createDesktopBridge } from "./createDesktopBridge";

const fixedNow = () => new Date("2026-01-02T03:04:05.000Z");

describe("MockDesktopBridge", () => {
  it("从空库收入文本，标题取首行并保留正文", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });

    const before = await bridge.searchItems();
    expect(before.items).toEqual([]);
    expect(before.total).toBe(0);

    const result = await bridge.captureText({
      text: "  第一条笔记标题\n\n这是正文内容。  ",
      tags: ["草稿", "#草稿"],
    });

    expect(result.jobId).toBeNull();
    expect(result.item.title).toBe("第一条笔记标题");
    expect(result.item.content).toBe("第一条笔记标题\n\n这是正文内容。");
    expect(result.item.tags).toEqual(["草稿"]);
    expect(result.item.source).toEqual({ kind: "text", label: "手动输入" });
    expect(result.item.createdAt).toBe("2026-01-02T03:04:05.000Z");
    expect(result.item.revision).toBe(1);

    const after = await bridge.searchItems();
    expect(after.total).toBe(1);
    expect(after.items[0]?.id).toBe(result.item.id);
  });

  it("支持标题、正文、标签关键词搜索并限制结果数量", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const first = await bridge.captureText({
      text: "项目周报：悬浮球交互草案",
      tags: ["产品"],
    });
    await bridge.captureText({ text: "Tauri window drag notes", tags: ["tauri"] });

    expect((await bridge.searchItems({ query: "周报" })).items).toHaveLength(1);
    expect((await bridge.searchItems({ query: "悬浮球" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "产品" })).items[0]?.id).toBe(
      first.item.id,
    );
    expect((await bridge.searchItems({ query: "tauri" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "周报 悬浮球" })).total).toBe(1);
    expect((await bridge.searchItems({ query: "周报 不存在" })).total).toBe(0);
    expect((await bridge.searchItems({ query: "  " })).total).toBe(2);
    expect((await bridge.searchItems({ query: "", limit: 1 })).items).toHaveLength(
      1,
    );
  });

  it("getItem 返回副本，未知 ID 返回 null", async () => {
    const bridge = new MockDesktopBridge({ seed: false, now: fixedNow });
    const created = await bridge.captureText({
      text: "只读检查",
      tags: ["原始标签"],
    });

    const loaded = await bridge.getItem(created.item.id);
    expect(loaded?.title).toBe("只读检查");
    loaded?.tags.push("外部修改");
    if (loaded) {
      loaded.content = "外部修改";
    }

    const reloaded = await bridge.getItem(created.item.id);
    expect(reloaded?.tags).toEqual(["原始标签"]);
    expect(reloaded?.content).toBe("只读检查");
    expect(await bridge.getItem("missing-id")).toBeNull();
  });

  it("拒绝空内容，且不同实例的数据互不共享", async () => {
    const first = new MockDesktopBridge({ seed: false, now: fixedNow });
    const second = new MockDesktopBridge({ seed: false, now: fixedNow });

    await expect(first.captureText({ text: "   " })).rejects.toBeInstanceOf(
      DesktopBridgeError,
    );
    await expect(first.captureText({ text: "" })).rejects.toMatchObject({
      code: "invalid_input",
    });
    await expect(
      first.captureText({ text: "秘密内容", securityLevel: "secret" }),
    ).rejects.toMatchObject({ code: "invalid_input" });

    await first.captureText({ text: "仅存在于第一个实例" });
    expect((await first.searchItems()).total).toBe(1);
    expect((await second.searchItems()).total).toBe(0);
  });

  it("演示数据只在内存中，并明确声明 persistence=false", async () => {
    const bridge = new MockDesktopBridge({ now: fixedNow });
    const seeded = await bridge.searchItems();
    expect(seeded.total).toBeGreaterThan(0);
    expect(bridge.info.persistence).toBe(false);
    expect(bridge.info.storage).toBe("memory");
    expect(bridge.info.description).toContain("不会写入磁盘");
  });

  it("openMainWindow 交给宿主回调", async () => {
    const onOpenMainWindow = vi.fn();
    const bridge = new MockDesktopBridge({ seed: false, onOpenMainWindow });

    await bridge.openMainWindow();
    expect(onOpenMainWindow).toHaveBeenCalledTimes(1);
  });

  it("captureFile 在浏览器预览中明确拒绝本机文件", async () => {
    const bridge = new MockDesktopBridge({ seed: false });

    await expect(bridge.captureFile("C:\\docs\\report.pdf")).rejects.toMatchObject({
      name: "DesktopBridgeError",
      code: "invalid_input",
    });
  });

  it("非 Tauri 环境由 createDesktopBridge 选择 Mock", () => {
    const bridge = createDesktopBridge({ seedMockData: false });
    expect(bridge.info.runtime).toBe("mock");
    expect(bridge.info.bridgeName).toBe("MockDesktopBridge");
    expect(bridge.info.persistence).toBe(false);
  });
});
