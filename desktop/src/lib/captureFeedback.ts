import type {
  CaptureSecretResult,
  CaptureTextResult,
  ExternalCaptureNoticeParams,
} from "../bridge/types";
import {
  formatBridgeError,
  getLocale,
  selectPluralCategory,
  t,
  translateForLocale,
  type Locale,
} from "../i18n";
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

export interface ExternalCaptureNoticeInput {
  tone?: string;
  title?: string;
  message?: string;
  itemId?: string | null;
  noticeKind?: string | null;
  params?: ExternalCaptureNoticeParams | null;
}

function normalizeNoticeTone(tone?: string): CaptureNoticeTone {
  if (tone === "success" || tone === "error" || tone === "info") {
    return tone;
  }
  return "info";
}

function resolveExternalErrorReason(
  params: ExternalCaptureNoticeParams | null | undefined,
  rawMessage: string,
  fallback: string,
  locale: Locale,
): string {
  if (params?.errorCode) {
    return formatBridgeError(
      {
        code: params.errorCode,
        message: rawMessage,
        details: params.errorReason ? { reason: params.errorReason } : undefined,
      },
      fallback,
      locale,
    );
  }
  return rawMessage.trim() || fallback;
}

function formatExternalBatchDetail(
  params: ExternalCaptureNoticeParams | null | undefined,
  locale: Locale,
): string {
  if (!params) {
    return "";
  }
  if (params.count === 1 && params.title) {
    return translateForLocale(locale, "capture.notice.extTextBody", {
      title: params.title,
    });
  }
  const parts: string[] = [];
  const files = params.filesCaptured ?? 0;
  if (files > 0) {
    parts.push(
      translateForLocale(
        locale,
        selectPluralCategory(locale, files) === "one"
          ? "capture.notice.extFiles.one"
          : "capture.notice.extFiles.other",
        { count: files },
      ),
    );
  }
  const folders = params.foldersCaptured ?? 0;
  const dedupFolders = Math.min(params.deduplicatedFolders ?? 0, folders);
  if (folders > 0) {
    const createdFolders = folders - dedupFolders;
    if (createdFolders > 0 && dedupFolders > 0) {
      const created = translateForLocale(
        locale,
        selectPluralCategory(locale, createdFolders) === "one"
          ? "capture.notice.extNewFolders.one"
          : "capture.notice.extNewFolders.other",
        { count: createdFolders },
      );
      const existing = translateForLocale(
        locale,
        selectPluralCategory(locale, dedupFolders) === "one"
          ? "capture.notice.extExistingFolders.one"
          : "capture.notice.extExistingFolders.other",
        { count: dedupFolders },
      );
      parts.push(
        translateForLocale(locale, "capture.notice.extFolderPair", {
          created,
          existing,
        }),
      );
    } else if (dedupFolders > 0) {
      parts.push(
        translateForLocale(
          locale,
          selectPluralCategory(locale, dedupFolders) === "one"
            ? "capture.notice.extExistingFolders.one"
            : "capture.notice.extExistingFolders.other",
          { count: dedupFolders },
        ),
      );
    } else {
      parts.push(
        translateForLocale(
          locale,
          selectPluralCategory(locale, folders) === "one"
            ? "capture.notice.extFolders.one"
            : "capture.notice.extFolders.other",
          { count: folders },
        ),
      );
    }
  }
  if (parts.length === 0) {
    return "";
  }
  const summary =
    parts.length === 2
      ? translateForLocale(locale, "capture.notice.extBatchJoin", {
          first: parts[0],
          second: parts[1],
        })
      : parts[0];
  return translateForLocale(locale, "capture.notice.extBatchSaved", {
    summary,
  });
}

/**
 * 将桌面壳推送的外部采集通知解析为当前界面语言的展示文案；
 * 未携带或无法识别 `noticeKind` 时保留后端原始 `title` / `message`。
 */
export function resolveExternalCaptureNotice(
  payload: ExternalCaptureNoticeInput,
  locale: Locale = getLocale(),
): CaptureNotice {
  const tone = normalizeNoticeTone(payload.tone);
  const rawTitle = payload.title ?? "";
  const rawMessage = payload.message ?? "";
  const itemId = payload.itemId ?? undefined;
  const params = payload.params;
  const itemTitle = params?.title ?? "";

  switch (payload.noticeKind) {
    case "webpage_captured":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.webpageTitle"),
        message: translateForLocale(locale, "capture.notice.extWebpageBody", {
          title: itemTitle,
        }),
        itemId,
      };
    case "text_captured":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.textTitle"),
        message: translateForLocale(locale, "capture.notice.extTextBody", {
          title: itemTitle,
        }),
        itemId,
      };
    case "image_captured":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.imageTitle"),
        message: translateForLocale(locale, "capture.notice.extImageBody", {
          title: itemTitle,
        }),
        itemId,
      };
    case "image_deduplicated":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.imageDedupTitle"),
        message: translateForLocale(
          locale,
          "capture.notice.extImageDedupBody",
          { title: itemTitle },
        ),
        itemId,
      };
    case "capture_failed":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.failTitle"),
        message: resolveExternalErrorReason(
          params,
          rawMessage,
          translateForLocale(locale, "common.retryLater"),
          locale,
        ),
        itemId,
      };
    case "webpage_failed":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.webpageFailTitle"),
        message: resolveExternalErrorReason(
          params,
          rawMessage,
          translateForLocale(locale, "common.retryLater"),
          locale,
        ),
        itemId,
      };
    case "image_failed":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.imageFailTitle"),
        message: resolveExternalErrorReason(
          params,
          rawMessage,
          translateForLocale(locale, "common.retryLater"),
          locale,
        ),
        itemId,
      };
    case "batch_success": {
      const detail = formatExternalBatchDetail(params, locale);
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.successTitle"),
        message: detail || rawMessage,
        itemId,
      };
    }
    case "batch_partial": {
      const detail = formatExternalBatchDetail(params, locale);
      const suffixes: string[] = [];
      const failed = params?.failed ?? 0;
      if (failed > 0) {
        const reason = resolveExternalErrorReason(
          params,
          "",
          translateForLocale(locale, "common.retryLater"),
          locale,
        );
        suffixes.push(
          translateForLocale(locale, "capture.notice.extBatchFailedPart", {
            failed,
            reason,
          }),
        );
      }
      const skipped = params?.skipped ?? 0;
      if (skipped > 0) {
        suffixes.push(
          translateForLocale(locale, "capture.notice.extBatchSkippedPart", {
            max: params?.maxBatch ?? MAX_DROP_FILES,
            skipped,
          }),
        );
      }
      const suffix =
        suffixes.length === 2
          ? translateForLocale(locale, "capture.notice.extBatchSuffixJoin", {
              first: suffixes[0],
              second: suffixes[1],
            })
          : (suffixes[0] ?? "");
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.partialFailTitle"),
        message:
          detail && suffix
            ? translateForLocale(locale, "capture.notice.extBatchPartial", {
                detail,
                suffix,
              })
            : detail || suffix || rawMessage,
        itemId,
      };
    }
    case "batch_failed": {
      const failed = params?.failed ?? 1;
      const fallback = translateForLocale(
        locale,
        "capture.notice.failFallback",
        { failed },
      );
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.failTitle"),
        message: resolveExternalErrorReason(
          params,
          rawMessage,
          fallback,
          locale,
        ),
        itemId,
      };
    }
    case "batch_limit":
      return {
        tone,
        title: translateForLocale(locale, "capture.notice.failTitle"),
        message: translateForLocale(locale, "capture.notice.extBatchLimit", {
          max: params?.maxBatch ?? MAX_DROP_FILES,
        }),
        itemId,
      };
    default:
      return {
        tone,
        title: rawTitle,
        message: rawMessage,
        itemId,
      };
  }
}
