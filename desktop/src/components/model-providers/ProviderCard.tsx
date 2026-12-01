import type { ProviderDraft } from "../../lib/providerRules";
import { credentialState, kindLabel } from "../../lib/providerRules";
import type { ProviderEditorProps } from "./ProviderEditor";
import { ProviderEditor } from "./ProviderEditor";

/** 一个提供商卡片：身份/密钥状态/当前标记、操作按钮、删除确认与编辑器。 */
export interface ProviderCardProps {
  draft: ProviderDraft;
  isActive: boolean;
  isEditing: boolean;
  isDeleting: boolean;
  onToggleEditing: () => void;
  onSetActive: () => void;
  onRequestDelete: () => void;
  onCancelDelete: () => void;
  onConfirmDelete: () => void;
  /** 编辑器的全部依赖；只有展开时才渲染使用。 */
  editor: ProviderEditorProps;
}

/**
 * 提供商卡片。密钥状态只由 `credentialState` 决定，卡片本身不持状态；
 * 删除必须二次确认，且确认只改草稿，保存后才生效。
 */
export function ProviderCard({
  draft,
  isActive,
  isEditing,
  isDeleting,
  onToggleEditing,
  onSetActive,
  onRequestDelete,
  onCancelDelete,
  onConfirmDelete,
  editor,
}: ProviderCardProps) {
  const credential = credentialState(draft);

  return (
    <li className="model-provider-card">
      <div className="model-provider-head">
        <div className="model-provider-identity">
          <span className="model-provider-name">{draft.label}</span>
          {draft.label !== kindLabel(draft.kind) ? (
            <span className="model-provider-tag">{kindLabel(draft.kind)}</span>
          ) : null}
          <span
            className={`provider-dot ${credential.className}`}
            aria-hidden="true"
          />
          <span className="model-provider-credential">{credential.text}</span>
          {isActive ? (
            <span className="model-provider-current">当前</span>
          ) : null}
        </div>
        <div className="model-provider-actions">
          <button
            type="button"
            className="text-button"
            onClick={onToggleEditing}
          >
            {isEditing ? "收起" : "编辑"}
          </button>
          <button
            type="button"
            className="text-button"
            disabled={isActive}
            onClick={onSetActive}
          >
            设为当前
          </button>
          <button
            type="button"
            className="text-button is-danger"
            onClick={onRequestDelete}
          >
            删除
          </button>
        </div>
      </div>

      <div className="model-provider-meta">
        <code>{draft.model || "未选择模型"}</code>
        <span>{draft.baseUrl || "未填写 Base URL"}</span>
        <span>
          {draft.apiKeyEnv ? `环境变量 ${draft.apiKeyEnv}` : "无环境变量"}
        </span>
      </div>

      {isDeleting ? (
        <div className="model-delete-confirm" role="alert">
          <span>删除「{draft.label}」及其独立密钥？保存后生效。</span>
          <div>
            <button type="button" className="text-button" onClick={onCancelDelete}>
              取消
            </button>
            <button
              type="button"
              className="text-button is-danger"
              onClick={onConfirmDelete}
            >
              确认删除
            </button>
          </div>
        </div>
      ) : null}

      {isEditing ? <ProviderEditor {...editor} /> : null}
    </li>
  );
}
