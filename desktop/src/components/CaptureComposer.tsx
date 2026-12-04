import { useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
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
}

type CaptureStatus = "idle" | "saving" | "saved" | "error";
/** 收入类型：普通文本或「描述 + 密码」。 */
type CaptureMode = "text" | "secret";

const CAPTURE_MODES: { id: CaptureMode; label: string }[] = [
  { id: "text", label: "普通" },
  { id: "secret", label: "密码" },
];

export function CaptureComposer({
  onCapture,
  onCaptureSecret,
  savedHint,
}: CaptureComposerProps) {
  const [mode, setMode] = useState<CaptureMode>("text");
  const [draft, setDraft] = useState("");
  const [title, setTitle] = useState("");
  // 密码只在密码模式的 state 里短暂停留：不写 localStorage，切回普通模式
  // 立即清空，提交成功后也立即清空。失败时保留，便于用户改正后重试。
  const [secret, setSecret] = useState("");
  // Cloud processing is opt-in: the core stores a capture as `local_only` unless
  // the caller says otherwise, so the box starts unchecked and is cleared again
  // after a successful capture (the next note must not inherit the choice).
  const [allowCloud, setAllowCloud] = useState(false);
  const [status, setStatus] = useState<CaptureStatus>("idle");
  const [error, setError] = useState<string | null>(null);
  const [lastTitle, setLastTitle] = useState("");

  const resetFeedback = () => {
    if (status === "saved" || status === "error") {
      setStatus("idle");
      setError(null);
    }
  };

  /**
   * 切换收入类型：清空上一次的错误与反馈。
   *
   * 密钥条目固定 `private + local_only`，普通模式的云端勾选不会带进密码模式；
   * 切回普通模式时立即丢弃密码明文，避免它继续留在组件 state 里。
   */
  const changeMode = (next: CaptureMode) => {
    if (next === mode || status === "saving") {
      return;
    }
    setMode(next);
    setStatus("idle");
    setError(null);
    setLastTitle("");
    if (next === "secret") {
      setAllowCloud(false);
    } else {
      setSecret("");
    }
  };

  const submitSecret = async () => {
    const description = draft.trim();
    if (!description) {
      setStatus("error");
      setError("请输入用于检索的描述。");
      return;
    }
    // 密码原样提交（首尾空白也可能是密码的一部分，核心不做 trim）。
    if (!secret.trim()) {
      setStatus("error");
      setError("请输入密码。");
      return;
    }

    setStatus("saving");
    setError(null);
    try {
      const result = await onCaptureSecret({
        description,
        secret,
        title: title.trim() || undefined,
      });
      setDraft("");
      setTitle("");
      setSecret("");
      setAllowCloud(false);
      setLastTitle(result.item.title);
      setStatus("saved");
    } catch (captureError) {
      setStatus("error");
      setError(describeError(captureError, "密码收入失败，请稍后重试。"));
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
      setError("请输入要保存的内容。");
      return;
    }

    setStatus("saving");
    setError(null);
    try {
      const result = await onCapture({
        text,
        title: title.trim() || undefined,
        // `undefined` leaves the core default (`local_only`) in place.
        cloudPolicy: allowCloud ? "cloud_allowed" : undefined,
      });
      setDraft("");
      setTitle("");
      setAllowCloud(false);
      setLastTitle(result.item.title);
      setStatus("saved");
    } catch (captureError) {
      setStatus("error");
      setError(describeError(captureError, "收入失败，请稍后重试。"));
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
    <form className="capture-card" onSubmit={handleSubmit} aria-label="快速收入">
      <div className="capture-heading">
        <span className="capture-heading-title">快速收入</span>
        <span className="capture-shortcut" aria-hidden="true">
          Ctrl + Enter
        </span>
      </div>

      <div className="capture-mode-group" role="group" aria-label="收入类型">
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
            {item.label}
          </button>
        ))}
      </div>

      <label className="sr-only" htmlFor="capture-text">
        {isSecret ? "描述" : "内容"}
      </label>
      <textarea
        id="capture-text"
        className="capture-textarea"
        placeholder={
          isSecret
            ? "输入这条密码用于检索的描述…"
            : "粘贴或输入要保存的内容…"
        }
        rows={4}
        value={draft}
        onChange={(event) => {
          setDraft(event.target.value);
          resetFeedback();
        }}
        onKeyDown={handleKeyDown}
      />

      <label className="sr-only" htmlFor="capture-title">
        标题（可选）
      </label>
      <input
        id="capture-title"
        className="capture-title-input"
        type="text"
        placeholder="标题（可选，默认取首行）"
        value={title}
        onChange={(event) => {
          setTitle(event.target.value);
          resetFeedback();
        }}
      />

      {isSecret ? (
        <>
          <label className="sr-only" htmlFor="capture-secret">
            密码
          </label>
          <input
            id="capture-secret"
            className="capture-secret-input"
            type="password"
            autoComplete="new-password"
            spellCheck={false}
            placeholder="输入要保存的密码（只在本机封存）"
            value={secret}
            onChange={(event) => {
              setSecret(event.target.value);
              resetFeedback();
            }}
          />
          <p className="capture-secret-note">
            密码只在本机加密保存，不会发送给云端模型；描述会像普通条目一样参与检索与流水线。
          </p>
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
          <span>允许云端模型处理这条内容</span>
        </label>
      )}

      <div className="capture-actions">
        <span className="capture-meta" role="status" aria-live="polite">
          {status === "saving" ? "正在收入…" : null}
          {status === "saved"
            ? `已收入「${lastTitle}」· ${savedHint}`
            : null}
        </span>
        <button
          type="submit"
          className="primary-button"
          disabled={status === "saving"}
        >
          {status === "saving" ? "收入中…" : "收入信息库"}
        </button>
      </div>

      {error ? (
        <p className="field-error" role="alert">
          {error}
        </p>
      ) : null}
    </form>
  );
}
