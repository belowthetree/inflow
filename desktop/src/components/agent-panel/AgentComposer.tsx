import type { FormEvent, KeyboardEvent, RefObject } from "react";

export interface AgentComposerProps {
  draft: string;
  pending: boolean;
  isMock: boolean;
  inputRef: RefObject<HTMLTextAreaElement | null>;
  onDraftChange: (draft: string) => void;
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
  inputRef,
  onDraftChange,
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
