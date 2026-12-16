import { useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import { useI18n } from "../i18n";
import type { NoParamMessageKey } from "../i18n";
import {
  buildCaptureErrorNotice,
  buildSecretCaptureNotice,
  buildTextCaptureNotice,
  type CaptureNotice,
} from "../lib/captureFeedback";
import { extractTextLinks, MAX_TEXT_EXTRACTED_LINKS } from "../lib/textLinks";
import type {
  CaptureSecretInput,
  CaptureSecretResult,
  CaptureTextInput,
  CaptureTextResult,
} from "../bridge/types";

interface CaptureComposerProps {
  onCapture: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  /**
   * 密码模式的收入入口。
   *
   * 明文只作为本次调用参数交给桥接（由核心封存），组件不写 `localStorage`、
   * 不写 console；成功后立即清空输入，失败保留草稿便于重试。
   */
  onCaptureSecret: (input: CaptureSecretInput) => Promise<CaptureSecretResult>;
  savedHint: string;
  /** 收入提交成功或请求失败时通知外层弹窗提示。 */
  onCaptureNotify?: (notice: CaptureNotice) => void;
  /** 外层已接管完成与请求失败提示时隐藏重复的表单内结果区（仅保留本地空字段校验错误）。 */
  suppressInlineResult?: boolean;
}

type CaptureStatus = "idle" | "saving" | "saved" | "error";
type CaptureErrorSource = "validation" | "submit" | null;
/** 收入类型：普通文本/链接，或「描述 + 密码」。 */
type CaptureMode = "text" | "secret";

const CAPTURE_MODES: ReadonlyArray<{
  id: CaptureMode;
  labelKey: NoParamMessageKey;
}> = [
  { id: "text", labelKey: "lib.capture.mode.text" },
  { id: "secret", labelKey: "lib.capture.mode.secret" },
];

export function CaptureComposer({
  onCapture,
  onCaptureSecret,
  savedHint,
  onCaptureNotify,
  suppressInlineResult = false,
}: CaptureComposerProps) {
  const { t, tPlural } = useI18n();
  const [mode, setMode] = useState<CaptureMode>("text");
  const [draft, setDraft] = useState("");
  const [title, setTitle] = useState("");
  // 密码只在密码模式的 state 里短暂停留：不写 localStorage，切回普通模式
  // 立即清空，提交成功后也立即清空。失败时保留，便于用户改正后重试。
  const [secret, setSecret] = useState("");
  // Normal text and password descriptions default to `cloud_allowed` (the
  // sealed password itself never leaves the machine). The box starts checked
  // and resets to checked after each successful capture so the next note does
  // not inherit a one-off local-only opt-out.
  const [allowCloud, setAllowCloud] = useState(true);
  const [status, setStatus] = useState<CaptureStatus>("idle");
  const [error, setError] = useState<string | null>(null);
  const [errorSource, setErrorSource] = useState<CaptureErrorSource>(null);
  const [lastTitle, setLastTitle] = useState("");
  const [lastOutcome, setLastOutcome] = useState<
    "note" | "webpage" | "linked_note"
  >("note");
  const [lastLinkCount, setLastLinkCount] = useState(0);

  const textLinks =
    mode === "text"
      ? extractTextLinks(draft)
      : { urls: [], onlySingleLink: false, totalUniqueCount: 0 };
  const detectedStandaloneUrl = textLinks.onlySingleLink;
  const detectedChildLinksCount =
    !textLinks.onlySingleLink ? textLinks.urls.length : 0;
  const detectedTotalLinksCount =
    !textLinks.onlySingleLink ? textLinks.totalUniqueCount : 0;

  const resetFeedback = () => {
    if (status === "saved" || status === "error") {
      setStatus("idle");
      setError(null);
      setErrorSource(null);
    }
  };

  /**
   * 切换收入类型：清空上一次的错误与反馈。
   *
   * 普通文本与密码描述均默认允许云端流水线理解与分类（可取消勾选仅本地处理；
   * 密码本体只在本机加密保存，绝不上传）；切回普通模式时立即丢弃密码明文。
   */
  const changeMode = (next: CaptureMode) => {
    if (next === mode || status === "saving") {
      return;
    }
    setMode(next);
    setStatus("idle");
    setError(null);
    setErrorSource(null);
    setLastTitle("");
    setLastOutcome("note");
    setLastLinkCount(0);
    setAllowCloud(true);
    if (next !== "secret") {
      setSecret("");
    }
  };

  const submitSecret = async () => {
    const description = draft.trim();
    if (!description) {
      setStatus("error");
      setErrorSource("validation");
      setError(t("lib.capture.validation.descRequired"));
      return;
    }
    // 密码原样提交（首尾空白也可能是密码的一部分，核心不做 trim）。
    if (!secret.trim()) {
      setStatus("error");
      setErrorSource("validation");
      setError(t("lib.capture.validation.secretRequired"));
      return;
    }

    setStatus("saving");
    setError(null);
    setErrorSource(null);
    try {
      const result = await onCaptureSecret({
        description,
        secret,
        title: title.trim() || undefined,
        cloudPolicy: allowCloud ? "cloud_allowed" : "local_only",
      });
      setDraft("");
      setTitle("");
      setSecret("");
      setAllowCloud(true);
      setLastTitle(result.item.title);
      setLastOutcome("note");
      setLastLinkCount(0);
      setErrorSource(null);
      setStatus("saved");
      onCaptureNotify?.(buildSecretCaptureNotice(result, savedHint));
    } catch (captureError) {
      const message = describeError(
        captureError,
        t("lib.capture.error.secretFailed"),
      );
      setStatus("error");
      setErrorSource("submit");
      setError(message);
      onCaptureNotify?.(buildCaptureErrorNotice(message));
    }
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (status === "saving") {
      return;
    }

    if (mode === "secret") {
      await submitSecret();
      return;
    }

    const text = draft.trim();
    if (!text) {
      setStatus("error");
      setErrorSource("validation");
      setError(t("lib.capture.validation.textRequired"));
      return;
    }

    setStatus("saving");
    setError(null);
    setErrorSource(null);
    try {
      const result = await onCapture({
        text,
        title: title.trim() || undefined,
        // `undefined` leaves the core default (`cloud_allowed` for normal text)
        // in place; unchecking explicitly opts out with `local_only`.
        cloudPolicy: allowCloud ? undefined : "local_only",
      });
      const linkedCount = result.item.linkedWebpages?.length ?? 0;
      setDraft("");
      setTitle("");
      setAllowCloud(true);
      setLastTitle(result.item.title);
      if (result.item.primaryType === "webpage") {
        setLastOutcome("webpage");
        setLastLinkCount(0);
      } else if (linkedCount > 0) {
        setLastOutcome("linked_note");
        setLastLinkCount(linkedCount);
      } else {
        setLastOutcome("note");
        setLastLinkCount(0);
      }
      setErrorSource(null);
      setStatus("saved");
      onCaptureNotify?.(buildTextCaptureNotice(result, savedHint));
    } catch (captureError) {
      const message = describeError(
        captureError,
        t("lib.capture.error.textFailed"),
      );
      setStatus("error");
      setErrorSource("submit");
      setError(message);
      onCaptureNotify?.(buildCaptureErrorNotice(message));
    }
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
      event.preventDefault();
      event.currentTarget.form?.requestSubmit();
    }
  };

  const isSecret = mode === "secret";

  return (
    <form
      className="capture-card"
      onSubmit={handleSubmit}
      aria-label={t("lib.capture.heading")}
    >
      <div className="capture-heading">
        <span className="capture-heading-title">
          {t("lib.capture.heading")}
        </span>
        <span className="capture-shortcut" aria-hidden="true">
          Ctrl + Enter
        </span>
      </div>

      <div
        className="capture-mode-group"
        role="group"
        aria-label={t("lib.capture.modeAria")}
      >
        {CAPTURE_MODES.map((item) => (
          <button
            key={item.id}
            type="button"
            className={`capture-mode-button${mode === item.id ? " is-active" : ""}`}
            data-testid={`capture-mode-${item.id}`}
            aria-pressed={mode === item.id}
            disabled={status === "saving"}
            onClick={() => changeMode(item.id)}
          >
            {t(item.labelKey)}
          </button>
        ))}
      </div>

      <label className="sr-only" htmlFor="capture-text">
        {t(isSecret ? "lib.capture.label.desc" : "lib.capture.label.content")}
      </label>
      <textarea
        id="capture-text"
        className="capture-textarea"
        placeholder={t(
          isSecret
            ? "lib.capture.placeholder.secretDesc"
            : "lib.capture.placeholder.text",
        )}
        rows={4}
        value={draft}
        onChange={(event) => {
          setDraft(event.target.value);
          resetFeedback();
        }}
        onKeyDown={handleKeyDown}
      />
      {detectedStandaloneUrl ? (
        <p className="capture-url-detect-hint">
          {t("lib.capture.urlDetected")}
        </p>
      ) : detectedTotalLinksCount > MAX_TEXT_EXTRACTED_LINKS ? (
        <p className="capture-url-detect-hint">
          {t("lib.capture.linksDetectedTruncated", {
            total: detectedTotalLinksCount,
            max: MAX_TEXT_EXTRACTED_LINKS,
          })}
        </p>
      ) : detectedChildLinksCount > 0 ? (
        <p className="capture-url-detect-hint">
          {tPlural("lib.capture.linksDetected", detectedChildLinksCount)}
        </p>
      ) : null}

      <label className="sr-only" htmlFor="capture-title">
        {t("lib.capture.label.title")}
      </label>
      <input
        id="capture-title"
        className="capture-title-input"
        type="text"
        placeholder={t(
          detectedStandaloneUrl
            ? "lib.capture.placeholder.titleUrl"
            : "lib.capture.placeholder.titleText",
        )}
        value={title}
        onChange={(event) => {
          setTitle(event.target.value);
          resetFeedback();
        }}
      />

      {isSecret ? (
        <>
          <label className="sr-only" htmlFor="capture-secret">
            {t("lib.capture.label.secret")}
          </label>
          <input
            id="capture-secret"
            className="capture-secret-input"
            type="password"
            autoComplete="new-password"
            spellCheck={false}
            placeholder={t("lib.capture.placeholder.secret")}
            value={secret}
            onChange={(event) => {
              setSecret(event.target.value);
              resetFeedback();
            }}
          />
          <label className="capture-cloud-toggle" htmlFor="capture-cloud">
            <input
              id="capture-cloud"
              type="checkbox"
              checked={allowCloud}
              onChange={(event) => {
                setAllowCloud(event.target.checked);
                resetFeedback();
              }}
            />
            <span>{t("lib.capture.allowCloud.secret")}</span>
          </label>
          <p className="capture-secret-note">{t("lib.capture.secretNote")}</p>
        </>
      ) : (
        <label className="capture-cloud-toggle" htmlFor="capture-cloud">
          <input
            id="capture-cloud"
            type="checkbox"
            checked={allowCloud}
            onChange={(event) => {
              setAllowCloud(event.target.checked);
              resetFeedback();
            }}
          />
          <span>
            {t(
              detectedStandaloneUrl
                ? "lib.capture.allowCloud.url"
                : "lib.capture.allowCloud.text",
            )}
          </span>
        </label>
      )}

      <div className="capture-actions">
        {status === "saving" || (!suppressInlineResult && status === "saved") ? (
          <span className="capture-meta" role="status" aria-live="polite">
            {status === "saving"
              ? t("lib.capture.status.saving")
              : lastOutcome === "webpage"
                ? t("capture.feedback.webpage", {
                    title: lastTitle,
                    hint:
                      savedHint === t("common.saved")
                        ? t("capture.feedback.webpageFetching")
                        : savedHint,
                  })
                : lastOutcome === "linked_note"
                  ? t("capture.feedback.textWithLinks", {
                      title: lastTitle,
                      count: lastLinkCount,
                    })
                  : t("capture.feedback.item", {
                      title: lastTitle,
                      hint: savedHint,
                    })}
          </span>
        ) : (
          <span className="capture-meta" aria-hidden="true" />
        )}
        <button
          type="submit"
          className="primary-button"
          disabled={status === "saving"}
        >
          {t(
            status === "saving"
              ? "lib.capture.submit.saving"
              : "lib.capture.submit.idle",
          )}
        </button>
      </div>

      {error && (!suppressInlineResult || errorSource === "validation") ? (
        <p className="field-error" role="alert">
          {error}
        </p>
      ) : null}
    </form>
  );
}
