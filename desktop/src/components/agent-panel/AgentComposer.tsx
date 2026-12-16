import type { FormEvent, KeyboardEvent, RefObject } from "react";
import { useI18n } from "../../i18n";

export interface AgentComposerProps {
  draft: string;
  pending: boolean;
  isMock: boolean;
  /** 本次发送是否允许 Agent 写入；发送后由 hook 复位。 */
  allowWrites: boolean;
  inputRef: RefObject<HTMLTextAreaElement | null>;
  onDraftChange: (draft: string) => void;
  onAllowWritesChange: (allow: boolean) => void;
  /** Enter（未按 Shift、非输入法组合中）或发送按钮都走这里。 */
  onSubmit: () => void;
  onStop: () => void;
}

/**
 * 输入区：Enter 发送、Shift + Enter 换行，流式期间禁用发送并显示停止按钮。
 *
 * 草稿由面板持有，本组件只渲染并转交键盘/表单事件。
 */
export function AgentComposer({
  draft,
  pending,
  isMock,
  allowWrites,
  inputRef,
  onDraftChange,
  onAllowWritesChange,
  onSubmit,
  onStop,
}: AgentComposerProps) {
  const { t } = useI18n();
  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      onSubmit();
    }
  };

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    onSubmit();
  };

  return (
    <form className="agent-composer" onSubmit={handleSubmit}>
      <label className="sr-only" htmlFor="agent-question">
        {t("agent.composer.label")}
      </label>
      <textarea
        ref={inputRef}
        id="agent-question"
        rows={3}
        value={draft}
        placeholder={t("agent.composer.placeholder")}
        onChange={(event) => onDraftChange(event.target.value)}
        onKeyDown={handleKeyDown}
      />
      <div className="agent-write-grant">
        <label className="agent-write-grant-label" htmlFor="agent-allow-writes">
          <input
            id="agent-allow-writes"
            data-testid="agent-allow-writes"
            type="checkbox"
            checked={allowWrites}
            disabled={pending}
            onChange={(event) => onAllowWritesChange(event.target.checked)}
          />
          <span>{t("agent.composer.allowWrites")}</span>
        </label>
        <small>{t("agent.composer.allowWritesHint")}</small>
      </div>
      <div className="agent-composer-footer">
        <span>
          {t("agent.composer.shortcutHint")}
          <small>
            {isMock
              ? t("agent.composer.mockNotice")
              : t("agent.composer.ephemeralNotice")}
          </small>
        </span>
        <div className="agent-composer-actions">
          {pending ? (
            <button
              type="button"
              className="ghost-button agent-stop-button"
              onClick={onStop}
            >
              {t("agent.composer.stop")}
            </button>
          ) : null}
          <button
            type="submit"
            className="primary-button agent-send-button"
            aria-label={t("agent.composer.sendAriaLabel")}
            disabled={pending || !draft.trim()}
          >
            {pending ? t("agent.composer.thinking") : t("agent.composer.send")}
            {!pending ? <span aria-hidden="true">↑</span> : null}
          </button>
        </div>
      </div>
    </form>
  );
}
