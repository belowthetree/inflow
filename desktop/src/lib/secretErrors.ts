import { describeError, DesktopBridgeError } from "../bridge/DesktopBridge";
import { t } from "../i18n";

/**
 * `secret_store_error` 的稳定原因 → 可读文案；其他错误按桥接错误原文展示。
 *
 * 只读取 `details.reason`（`no_secret` / `decrypt_failed` / `key_unavailable`），
 * 不把它写进日志或持久化，也不回显任何密钥内容。
 */
export function secretErrorText(error: unknown): string {
  if (error instanceof DesktopBridgeError && error.code === "secret_store_error") {
    const details = error.details;
    const reason =
      typeof details === "object" && details !== null && "reason" in details
        ? (details as { reason?: unknown }).reason
        : undefined;
    if (reason === "no_secret") {
      return t("error.secret.no_secret");
    }
    if (reason === "decrypt_failed") {
      return t("error.secret.decrypt_failed");
    }
    if (reason === "key_unavailable") {
      return t("error.secret.key_unavailable");
    }
  }
  return describeError(error, t("error.secret.fallback"));
}
