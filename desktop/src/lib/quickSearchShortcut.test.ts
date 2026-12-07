import { describe, expect, it } from "vitest";
import {
  parseQuickSearchShortcut,
  shortcutFromKeyboardEvent,
} from "./quickSearchShortcut";

describe("quickSearchShortcut", () => {
  it("规范化常见快捷键写法与修饰键顺序", () => {
    expect(parseQuickSearchShortcut("alt + space")).toEqual({
      ok: true,
      value: {
        canonical: "Alt+Space",
        ctrl: false,
        alt: true,
        shift: false,
        win: false,
        key: "Space",
      },
    });

    expect(parseQuickSearchShortcut("shift + option + control + k")).toEqual({
      ok: true,
      value: {
        canonical: "Ctrl+Alt+Shift+K",
        ctrl: true,
        alt: true,
        shift: true,
        win: false,
        key: "K",
      },
    });
  });

  it("拒绝裸键、仅 Shift 与系统保留组合", () => {
    expect(parseQuickSearchShortcut("").ok).toBe(false);
    expect(parseQuickSearchShortcut("Space").ok).toBe(false);
    expect(parseQuickSearchShortcut("Shift+K").ok).toBe(false);
    expect(parseQuickSearchShortcut("Alt+F4").ok).toBe(false);
    expect(parseQuickSearchShortcut("Alt+Tab").ok).toBe(false);
    expect(parseQuickSearchShortcut("Win+L").ok).toBe(false);
    expect(parseQuickSearchShortcut("Ctrl+Alt+Delete").ok).toBe(false);
  });

  it("从键盘事件录制快捷键并忽略纯修饰键", () => {
    expect(
      shortcutFromKeyboardEvent({
        ctrlKey: true,
        altKey: false,
        shiftKey: false,
        metaKey: false,
        code: "ControlLeft",
        key: "Control",
      }),
    ).toBeNull();

    expect(
      shortcutFromKeyboardEvent({
        ctrlKey: true,
        altKey: true,
        shiftKey: false,
        metaKey: false,
        code: "KeyK",
        key: "k",
      }),
    ).toEqual({ ok: true, shortcut: "Ctrl+Alt+K" });

    expect(
      shortcutFromKeyboardEvent({
        ctrlKey: false,
        altKey: true,
        shiftKey: false,
        metaKey: false,
        code: "Space",
        key: " ",
      }),
    ).toEqual({ ok: true, shortcut: "Alt+Space" });
  });
});
