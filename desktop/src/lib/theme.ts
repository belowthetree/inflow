import { useCallback, useState } from "react";

/**
 * 界面主题（浅色「焦糖暖纸」/ 深色「暖夜」）。
 * 纯界面偏好：只写 localStorage，不经过核心；两个窗口入口各自在挂载前应用。
 */
export type ThemeName = "light" | "dark";

export const THEME_STORAGE_KEY = "infoworld.theme";
export const DEFAULT_THEME: ThemeName = "light";

export function getStoredTheme(): ThemeName {
  try {
    const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
    return stored === "dark" ? "dark" : DEFAULT_THEME;
  } catch {
    return DEFAULT_THEME;
  }
}

export function applyTheme(theme: ThemeName): void {
  document.documentElement.dataset.theme = theme;
}

/** 入口挂载前调用，避免主题闪烁。 */
export function applyInitialTheme(): void {
  applyTheme(getStoredTheme());
}

export function useTheme(): { theme: ThemeName; toggleTheme: () => void } {
  const [theme, setTheme] = useState<ThemeName>(() => getStoredTheme());
  const toggleTheme = useCallback(() => {
    setTheme((prev) => {
      const next: ThemeName = prev === "dark" ? "light" : "dark";
      applyTheme(next);
      try {
        window.localStorage.setItem(THEME_STORAGE_KEY, next);
      } catch {
        // 隐私模式等场景下静默降级为仅当前会话生效
      }
      return next;
    });
  }, []);
  return { theme, toggleTheme };
}
