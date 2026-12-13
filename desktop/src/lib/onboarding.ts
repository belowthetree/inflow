/**
 * 初次打开使用说明的已读状态（纯界面偏好，只写 localStorage，不经过核心）。
 *
 * 读取时绝不写入 localStorage（保持 E2E localStorage 基线不变）；
 * 仅在用户关闭、跳过或完成指引时记录已读状态。
 */

export const ONBOARDING_STORAGE_KEY = "inflow.onboarding.v1";
const ONBOARDING_SEEN_VALUE = "seen";

export function hasSeenOnboarding(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  try {
    return (
      window.localStorage.getItem(ONBOARDING_STORAGE_KEY) ===
      ONBOARDING_SEEN_VALUE
    );
  } catch {
    return false;
  }
}

export function markOnboardingSeen(): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(ONBOARDING_STORAGE_KEY, ONBOARDING_SEEN_VALUE);
  } catch {
    // 隐私模式等场景下静默降级为仅当前会话已关闭。
  }
}

export function resetOnboardingSeen(): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.removeItem(ONBOARDING_STORAGE_KEY);
  } catch {
    // 静默忽略。
  }
}
