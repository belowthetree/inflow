import { describeError, DesktopBridgeError } from "../bridge/DesktopBridge";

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
      return "这条记录没有保存密码";
    }
    if (reason === "decrypt_failed") {
      return "密码解密失败，数据可能被改动";
    }
    if (reason === "key_unavailable") {
      return "本机保险箱密钥不可用";
    }
  }
  return describeError(error, "无法读取密码。");
}
