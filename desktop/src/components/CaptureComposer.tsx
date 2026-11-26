import { useState } from "react";
import type { FormEvent, KeyboardEvent } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type { CaptureTextInput, CaptureTextResult } from "../bridge/types";

interface CaptureComposerProps {
  onCapture: (input: CaptureTextInput) => Promise<CaptureTextResult>;
  savedHint: string;
}

type CaptureStatus = "idle" | "saving" | "saved" | "error";

export function CaptureComposer({ onCapture, savedHint }: CaptureComposerProps) {
  const [draft, setDraft] = useState("");
  const [title, setTitle] = useState("");
  const [status, setStatus] = useState<CaptureStatus>("idle");
  const [error, setError] = useState<string | null>(null);
  const [lastTitle, setLastTitle] = useState("");

  const resetFeedback = () => {
    if (status === "saved" || status === "error") {
      setStatus("idle");
      setError(null);
    }
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (status === "saving") {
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
      });
      setDraft("");
      setTitle("");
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

  return (
    <form className="capture-card" onSubmit={handleSubmit} aria-label="快速收入">
      <div className="capture-heading">
        <span className="capture-heading-title">快速收入</span>
        <span className="capture-shortcut" aria-hidden="true">
          Ctrl + Enter
        </span>
      </div>

      <label className="sr-only" htmlFor="capture-text">
        内容
      </label>
      <textarea
        id="capture-text"
        className="capture-textarea"
        placeholder="粘贴或输入要保存的内容…"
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
