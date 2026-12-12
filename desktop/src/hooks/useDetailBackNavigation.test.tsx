import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import {
  isBackspaceBackEvent,
  isEditableTarget,
  isMouseBackEvent,
  useDetailBackNavigation,
} from "./useDetailBackNavigation";

function Harness({ onBack }: { onBack: () => void }) {
  const [active, setActive] = useState(true);
  useDetailBackNavigation(active, onBack);
  return (
    <div>
      <button type="button" onClick={() => setActive(false)}>
        停用
      </button>
      <input aria-label="可编辑输入框" />
      <div contentEditable aria-label="富文本" />
    </div>
  );
}

function backspaceEvent(
  overrides: Partial<KeyboardEvent> = {},
): KeyboardEvent {
  return {
    key: "Backspace",
    isComposing: false,
    keyCode: 8,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    target: document.body,
    ...overrides,
  } as unknown as KeyboardEvent;
}

describe("useDetailBackNavigation 详情返回", () => {
  it("退格键触发返回", () => {
    const onBack = vi.fn();
    render(<Harness onBack={onBack} />);

    fireEvent.keyDown(document.body, { key: "Backspace" });

    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("鼠标后退键（button 3）触发返回，左键与前进键不触发", () => {
    const onBack = vi.fn();
    render(<Harness onBack={onBack} />);

    fireEvent.mouseDown(document.body, { button: 0 });
    fireEvent.mouseDown(document.body, { button: 1 });
    fireEvent.mouseDown(document.body, { button: 4 });
    expect(onBack).not.toHaveBeenCalled();

    fireEvent.mouseDown(document.body, { button: 3 });
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("焦点在可编辑元素里时退格键不返回", () => {
    const onBack = vi.fn();
    render(<Harness onBack={onBack} />);

    fireEvent.keyDown(screen.getByLabelText("可编辑输入框"), {
      key: "Backspace",
    });
    fireEvent.keyDown(screen.getByLabelText("富文本"), { key: "Backspace" });

    expect(onBack).not.toHaveBeenCalled();
  });

  it("未激活时不监听", () => {
    const onBack = vi.fn();
    render(<Harness onBack={onBack} />);

    fireEvent.click(screen.getByRole("button", { name: "停用" }));
    fireEvent.keyDown(document.body, { key: "Backspace" });
    fireEvent.mouseDown(document.body, { button: 3 });

    expect(onBack).not.toHaveBeenCalled();
  });

  it("输入法合成态、带修饰键的退格都不算返回", () => {
    expect(isBackspaceBackEvent(backspaceEvent())).toBe(true);
    expect(isBackspaceBackEvent(backspaceEvent({ isComposing: true }))).toBe(
      false,
    );
    expect(isBackspaceBackEvent(backspaceEvent({ keyCode: 229 }))).toBe(false);
    expect(isBackspaceBackEvent(backspaceEvent({ ctrlKey: true }))).toBe(false);
    expect(isBackspaceBackEvent(backspaceEvent({ metaKey: true }))).toBe(false);
    expect(isBackspaceBackEvent(backspaceEvent({ altKey: true }))).toBe(false);
    expect(
      isBackspaceBackEvent(backspaceEvent({ key: "Escape" })),
    ).toBe(false);
  });

  it("可编辑目标与鼠标后退键判定", () => {
    const input = document.createElement("input");
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    const child = document.createElement("span");
    editable.appendChild(child);

    expect(isEditableTarget(input)).toBe(true);
    expect(isEditableTarget(child)).toBe(true);
    expect(isEditableTarget(document.body)).toBe(false);
    expect(isEditableTarget(null)).toBe(false);

    expect(isMouseBackEvent({ button: 3 } as MouseEvent)).toBe(true);
    expect(isMouseBackEvent({ button: 4 } as MouseEvent)).toBe(false);
    expect(isMouseBackEvent({ button: 0 } as MouseEvent)).toBe(false);
  });
});
