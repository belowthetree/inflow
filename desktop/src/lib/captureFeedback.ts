import type { CaptureSecretResult, CaptureTextResult } from "../bridge/types";
import { t } from "../i18n";
import {
  MAX_DROP_FILES,
  formatDroppedCaptureMessage,
  type DroppedCaptureSummary,
} from "./fileDrop";

export type CaptureNoticeTone = "info" | "success" | "error";

export interface CaptureNotice {
  tone: CaptureNoticeTone;
  title: string;
  message: string;
  itemId?: string;
}

/**
 * 根据文本或网页收入结果生成人类可读的中文反馈文案。
 */
export function formatCaptureTextFeedback(
  result: CaptureTextResult,
  savedHint: string,
): string {
  const linkedCount = result.item.linkedWebpages?.length ?? 0;
  if (result.item.primaryType === "webpage") {
    const hint =
      savedHint === t("common.saved")
        ? t("capture.feedback.webpageFetching")
        : savedHint;
    return t("capture.feedback.webpage", { title: result.item.title, hint });
  }
  if (linkedCount > 0) {
    return t("capture.feedback.textWithLinks", {
      title: result.item.title,
      count: linkedCount,
    });
  }
  return t("capture.feedback.item", {
    title: result.item.title,
    hint: savedHint,
  });
}

/** 构造文本 / 网页捕获成功通知（仅含标题与安全摘要，不含敏感原文）。 */
export function buildTextCaptureNotice(
  result: CaptureTextResult,
  savedHint: string,
): CaptureNotice {
  return {
    tone: "success",
    title:
      result.item.primaryType === "webpage"
        ? t("capture.notice.webpageTitle")
        : t("capture.notice.textTitle"),
    message: formatCaptureTextFeedback(result, savedHint),
    itemId: result.item.id,
  };
}

/** 构造密码捕获成功通知（硬安全约束：绝不拼接密码明文）。 */
export function buildSecretCaptureNotice(
  result: CaptureSecretResult,
  savedHint: string,
): CaptureNotice {
  return {
    tone: "success",
    title: t("capture.notice.secretTitle"),
    message: t("capture.feedback.item", {
      title: result.item.title,
      hint: savedHint,
    }),
    itemId: result.item.id,
  };
}

/** 构造统一添加失败通知。 */
export function buildCaptureErrorNotice(
  message: string,
  title = t("capture.notice.failTitle"),
): CaptureNotice {
  return {
    tone: "error",
    title,
    message,
  };
}

/** 根据本机文件 / 文件夹拖放与选择器批量收入结果构造通知。 */
export function buildFileDropNotice(
  summary: DroppedCaptureSummary,
): CaptureNotice | null {
  const statusMessage = formatDroppedCaptureMessage(summary);
  if (summary.captured > 0 && summary.failed === 0 && statusMessage) {
    return {
      tone: "success",
      title: t("capture.notice.successTitle"),
      message: statusMessage,
      itemId: summary.items[0]?.id,
    };
  }
  if (summary.captured > 0 && summary.failed > 0 && statusMessage) {
    return {
      tone: "error",
      title: t("capture.notice.partialFailTitle"),
      message: t("capture.notice.partialFailBody", {
        status: statusMessage,
        failed: summary.failed,
        reason: summary.firstError ?? t("common.retryLater"),
      }),
      itemId: summary.items[0]?.id,
    };
  }
  if (summary.captured === 0 && summary.failed > 0) {
    return {
      tone: "error",
      title: t("capture.notice.failTitle"),
      message:
        summary.firstError ??
        t("capture.notice.failFallback", { failed: summary.failed }),
    };
  }
  if (summary.captured === 0 && summary.skipped > 0) {
    return {
      tone: "error",
      title: t("capture.notice.failTitle"),
      message: t("capture.notice.maxFiles", { max: MAX_DROP_FILES }),
    };
  }
  return null;
}
