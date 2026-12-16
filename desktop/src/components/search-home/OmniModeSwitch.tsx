import { useEffect, useRef, useState } from "react";
import type {
  CSSProperties,
  KeyboardEvent,
  PointerEvent as ReactPointerEvent,
} from "react";
import { useI18n } from "../../i18n";
import { OMNI_MODES } from "../../lib/omniModeSettings";
import type { OmniManualMode } from "../../lib/omniModeSettings";

export interface OmniModeSwitchProps {
  mode: OmniManualMode;
  /** 为 true 时（手动密码档或自动确认进入密码态）滑块圆球使用低饱和加密红底 `--c-red-soft`。 */
  secretAccent?: boolean;
  compact?: boolean;
  disabled?: boolean;
  onChange: (mode: OmniManualMode) => void;
}

function ModeIcon({ mode }: { mode: OmniManualMode }) {
  if (mode === "auto") {
    return (
      <svg
        viewBox="0 0 24 24"
        width="14"
        height="14"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
      >
        <path d="M12 3.5 14.1 9.4 20 11.5l-5.9 2.1L12 19.5l-2.1-5.9L4 11.5l5.9-2.1Z" />
      </svg>
    );
  }
  if (mode === "search") {
    return (
      <svg
        viewBox="0 0 24 24"
        width="14"
        height="14"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
      >
        <circle cx="11" cy="11" r="6" />
        <path d="m15.6 15.6 4.2 4.2" />
      </svg>
    );
  }
  if (mode === "capture_text") {
    return (
      <svg
        viewBox="0 0 24 24"
        width="14"
        height="14"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
        focusable="false"
      >
        <path d="M12 5v14M5 12h14" />
      </svg>
    );
  }
  return (
    <svg
      viewBox="0 0 24 24"
      width="13.5"
      height="13.5"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <rect x="5" y="10.5" width="14" height="9.5" rx="2.2" />
      <path d="M8.5 10.5V7.8a3.5 3.5 0 0 1 7 0v2.7" />
    </svg>
  );
}

/**
 * 统一输入台左侧 4 档药丸圆球开关（自动识别 / 搜索 / 添加信息 / 添加密码）。
 *
 * 支持点击任意档位、按住滑块圆球横向拖拽吸附，以及标准无障碍 `radiogroup` 键盘操作。
 */
export function OmniModeSwitch({
  mode,
  secretAccent = false,
  compact = false,
  disabled = false,
  onChange,
}: OmniModeSwitchProps) {
  const { t } = useI18n();
  const trackRef = useRef<HTMLDivElement | null>(null);
  const radioRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const [dragRatio, setDragRatio] = useState<number | null>(null);
  const dragRatioRef = useRef<number | null>(null);
  const dragStateRef = useRef<{
    startX: number;
    startIndex: number;
    moved: boolean;
  } | null>(null);
  const suppressClickRef = useRef(false);

  const activeIndex = Math.max(
    0,
    OMNI_MODES.findIndex((item) => item.value === mode),
  );
  const currentPos = dragRatio ?? activeIndex;
  const maxIndex = OMNI_MODES.length - 1;
  const isSecretVisual = secretAccent || mode === "capture_secret";

  useEffect(() => {
    const handlePointerMove = (event: PointerEvent) => {
      const state = dragStateRef.current;
      if (!state) {
        return;
      }
      const dx = event.clientX - state.startX;
      if (!state.moved && Math.abs(dx) <= 4) {
        return;
      }
      state.moved = true;
      const rect = trackRef.current?.getBoundingClientRect();
      const fallbackSlot = compact ? 24 : 28;
      const slotWidth =
        rect && rect.width > 16
          ? (rect.width - 8) / OMNI_MODES.length
          : fallbackSlot;
      const ratio = Math.max(
        0,
        Math.min(maxIndex, state.startIndex + dx / Math.max(slotWidth, 12)),
      );
      dragRatioRef.current = ratio;
      setDragRatio(ratio);
    };

    const finishDrag = () => {
      const state = dragStateRef.current;
      if (!state) {
        return;
      }
      dragStateRef.current = null;
      const ratio = dragRatioRef.current;
      dragRatioRef.current = null;
      setDragRatio(null);

      if (state.moved && ratio !== null) {
        suppressClickRef.current = true;
        window.setTimeout(() => {
          suppressClickRef.current = false;
        }, 0);
        const targetIndex = Math.max(0, Math.min(maxIndex, Math.round(ratio)));
        const targetMode = OMNI_MODES[targetIndex]?.value;
        if (targetMode && targetMode !== mode) {
          onChange(targetMode);
        }
      }
    };

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", finishDrag);
    window.addEventListener("pointercancel", finishDrag);
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", finishDrag);
      window.removeEventListener("pointercancel", finishDrag);
    };
  }, [compact, maxIndex, mode, onChange]);

  const handlePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (disabled || event.button !== 0) {
      return;
    }
    dragStateRef.current = {
      startX: event.clientX,
      startIndex: activeIndex,
      moved: false,
    };
    dragRatioRef.current = activeIndex;
  };

  const handleKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    if (disabled) {
      return;
    }
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") {
      nextIndex = (index + 1) % OMNI_MODES.length;
    } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
      nextIndex = (index - 1 + OMNI_MODES.length) % OMNI_MODES.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = maxIndex;
    }
    if (nextIndex === null) {
      return;
    }
    event.preventDefault();
    const target = OMNI_MODES[nextIndex];
    if (!target) {
      return;
    }
    onChange(target.value);
    radioRefs.current[nextIndex]?.focus();
  };

  return (
    <div
      ref={trackRef}
      className={`omni-mode-switch${compact ? " is-compact" : ""}${isSecretVisual ? " is-secret-accent" : ""}${dragRatio !== null ? " is-dragging" : ""}`}
      role="radiogroup"
      aria-label={t("search.omni.groupAria")}
      data-mode={mode}
      onPointerDown={handlePointerDown}
    >
      <span
        className="omni-mode-thumb"
        aria-hidden="true"
        style={{ "--omni-pos": String(currentPos) } as CSSProperties}
      />
      {OMNI_MODES.map((item, index) => {
        const selected = mode === item.value;
        return (
          <button
            key={item.value}
            ref={(node) => {
              radioRefs.current[index] = node;
            }}
            type="button"
            role="radio"
            aria-checked={selected}
            aria-label={item.label}
            title={t("search.omni.modeTitle", {
              label: item.label,
              hint: item.hint,
            })}
            tabIndex={selected ? 0 : -1}
            disabled={disabled}
            className={`omni-mode-btn${selected ? " is-active" : ""}`}
            data-omni-mode={item.value}
            onClick={() => {
              if (suppressClickRef.current) {
                return;
              }
              if (item.value !== mode) {
                onChange(item.value);
              }
            }}
            onKeyDown={(event) => handleKeyDown(event, index)}
          >
            <ModeIcon mode={item.value} />
          </button>
        );
      })}
    </div>
  );
}
