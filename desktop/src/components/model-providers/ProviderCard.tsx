import { displayProviderDefaultLabel, useI18n } from "../../i18n";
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
  const { t, locale } = useI18n();
  const credential = credentialState(draft);
  const providerName = displayProviderDefaultLabel(
    draft.label,
    draft.kind,
    locale,
  );
  const providerKind = kindLabel(draft.kind);

  return (
    <li className="model-provider-card">
      <div className="model-provider-head">
        <div className="model-provider-identity">
          <span className="model-provider-name">{providerName}</span>
          {providerName !== providerKind ? (
            <span className="model-provider-tag">{providerKind}</span>
          ) : null}
          <span
            className={`provider-dot ${credential.className}`}
            aria-hidden="true"
          />
          <span className="model-provider-credential">{credential.text}</span>
          {isActive ? (
            <span className="model-provider-current">
              {t("settings.models.card.current")}
            </span>
          ) : null}
        </div>
        <div className="model-provider-actions">
          <button
            type="button"
            className="text-button"
            onClick={onToggleEditing}
          >
            {isEditing
              ? t("settings.models.action.collapse")
              : t("settings.models.card.edit")}
          </button>
          <button
            type="button"
            className="text-button"
            disabled={isActive}
            onClick={onSetActive}
          >
            {t("settings.models.card.setCurrent")}
          </button>
          <button
            type="button"
            className="text-button is-danger"
            onClick={onRequestDelete}
          >
            {t("settings.models.action.delete")}
          </button>
        </div>
      </div>

      <div className="model-provider-meta">
        <code>{draft.model || t("settings.models.card.noModel")}</code>
        <span>{draft.baseUrl || t("settings.models.card.noBaseUrl")}</span>
        <span>
          {draft.apiKeyEnv
            ? t("provider.source.envNamed", { name: draft.apiKeyEnv })
            : t("settings.models.card.noEnv")}
        </span>
      </div>

      {isDeleting ? (
        <div className="model-delete-confirm" role="alert">
          <span>
            {t("settings.models.card.deleteConfirm", { label: providerName })}
          </span>
          <div>
            <button type="button" className="text-button" onClick={onCancelDelete}>
              {t("settings.models.action.cancel")}
            </button>
            <button
              type="button"
              className="text-button is-danger"
              onClick={onConfirmDelete}
            >
              {t("settings.models.card.confirmDelete")}
            </button>
          </div>
        </div>
      ) : null}

      {isEditing ? <ProviderEditor {...editor} /> : null}
    </li>
  );
}
