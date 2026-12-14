import type { CaptureSecretResult, CaptureTextResult } from "../bridge/types";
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
    return `已添加网页「${result.item.title}」· ${
      savedHint === "已保存" ? "后台正在抓取正文与图片" : savedHint
    }`;
  }
  if (linkedCount > 0) {
    return `已收入「${result.item.title}」· 包含 ${linkedCount} 个链接子项，正在后台抓取`;
  }
  return `已收入「${result.item.title}」· ${savedHint}`;
}

/** 构造文本 / 网页捕获成功通知（仅含标题与安全摘要，不含敏感原文）。 */
export function buildTextCaptureNotice(
  result: CaptureTextResult,
  savedHint: string,
): CaptureNotice {
  return {
    tone: "success",
    title: result.item.primaryType === "webpage" ? "已添加网页" : "已添加信息",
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
    title: "已添加密码",
    message: `已收入「${result.item.title}」· ${savedHint}`,
    itemId: result.item.id,
  };
}

/** 构造统一添加失败通知。 */
export function buildCaptureErrorNotice(
  message: string,
  title = "添加失败",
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
      title: "添加成功",
      message: statusMessage,
      itemId: summary.items[0]?.id,
    };
  }
  if (summary.captured > 0 && summary.failed > 0 && statusMessage) {
    return {
      tone: "error",
      title: "部分添加失败",
      message: `${statusMessage}；另有 ${summary.failed} 项失败（${summary.firstError ?? "请稍后重试"}）`,
      itemId: summary.items[0]?.id,
    };
  }
  if (summary.captured === 0 && summary.failed > 0) {
    return {
      tone: "error",
      title: "添加失败",
      message:
        summary.firstError ?? `${summary.failed} 项收入失败，请稍后重试。`,
    };
  }
  if (summary.captured === 0 && summary.skipped > 0) {
    return {
      tone: "error",
      title: "添加失败",
      message: `一次最多收入 ${MAX_DROP_FILES} 个文件或文件夹。`,
    };
  }
  return null;
}
