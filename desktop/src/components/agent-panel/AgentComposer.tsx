import type { FormEvent, KeyboardEvent, RefObject } from "react";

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
        向 Agent 提问
      </label>
      <textarea
        ref={inputRef}
        id="agent-question"
        rows={3}
        value={draft}
        placeholder="询问你的信息库…"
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
          <span>允许本次写入</span>
        </label>
        <small>
          允许后 Agent 可在本次对话中新增 / 修改条目与记忆条目，高风险操作仍需逐次确认
        </small>
      </div>
      <div className="agent-composer-footer">
        <span>
          Enter 发送 · Shift + Enter 换行
          <small>
            {isMock ? "内存演示 · 刷新后对话清空" : "本轮对话不保存聊天历史"}
          </small>
        </span>
        <div className="agent-composer-actions">
          {pending ? (
            <button
              type="button"
              className="ghost-button agent-stop-button"
              onClick={onStop}
            >
              停止生成
            </button>
          ) : null}
          <button
            type="submit"
            className="primary-button agent-send-button"
            aria-label="发送问题"
            disabled={pending || !draft.trim()}
          >
            {pending ? "思考中…" : "发送"}
            {!pending ? <span aria-hidden="true">↑</span> : null}
          </button>
        </div>
      </div>
    </form>
  );
}
