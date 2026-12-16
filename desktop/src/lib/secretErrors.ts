import { describeError } from "../bridge/DesktopBridge";
import { t } from "../i18n";

/**
 * `secret_store_error` 的稳定原因 → 可读文案；其余错误交由统一 `describeError`。
 *
 * 只读取 `details.reason`（`no_secret` / `decrypt_failed` / `key_unavailable`），
 * 不把它写进日志或持久化，也不回显任何密钥内容。
 */
export function secretErrorText(error: unknown): string {
  return describeError(error, t("error.secret.fallback"));
}
