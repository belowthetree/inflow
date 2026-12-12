import { useEffect, useRef } from "react";

/** 鼠标后退键（XButton1）在 DOM 鼠标事件里的 `button` 取值。 */
const MOUSE_BACK_BUTTON = 3;

/** 焦点是否落在可编辑元素里（输入框、文本域、下拉或 contenteditable）。 */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  return (
    target.closest(
      'input, textarea, select, [contenteditable=""], [contenteditable="true"]',
    ) !== null
  );
}

/**
 * 这次退格键是否应被当作「返回」：输入法合成态、带修饰键、焦点在可编辑元素里时都不算。
 */
export function isBackspaceBackEvent(event: KeyboardEvent): boolean {
  if (event.key !== "Backspace") {
    return false;
  }
  if (event.isComposing || event.keyCode === 229) {
    return false;
  }
  if (event.ctrlKey || event.metaKey || event.altKey) {
    return false;
  }
  return !isEditableTarget(event.target);
}

/** 这次鼠标事件是否来自鼠标后退键。 */
export function isMouseBackEvent(event: MouseEvent): boolean {
  return event.button === MOUSE_BACK_BUTTON;
}

/**
 * 详情界面打开期间，把鼠标后退键与退格键接成「返回卡片列表」。
 *
 * - 鼠标后退键在 `mousedown` 上就返回，并在 `mouseup` 上拦掉浏览器自带的后退导航；
 * - 退格键只在焦点不在可编辑元素、且不是输入法合成态时才算返回；
 * - 焦点还原（回到选中的那张卡片）由调用方在 `onBack` 里负责。
 */
export function useDetailBackNavigation(
  active: boolean,
  onBack: () => void,
): void {
  const onBackRef = useRef(onBack);
  onBackRef.current = onBack;

  useEffect(() => {
    if (!active) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!isBackspaceBackEvent(event)) {
        return;
      }
      event.preventDefault();
      onBackRef.current();
    };
    const handleMouseDown = (event: MouseEvent) => {
      if (!isMouseBackEvent(event)) {
        return;
      }
      event.preventDefault();
      onBackRef.current();
    };
    const handleMouseUp = (event: MouseEvent) => {
      if (isMouseBackEvent(event)) {
        event.preventDefault();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("mousedown", handleMouseDown);
    window.addEventListener("mouseup", handleMouseUp);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("mousedown", handleMouseDown);
      window.removeEventListener("mouseup", handleMouseUp);
    };
  }, [active]);
}
