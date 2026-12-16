import { useEffect, useState } from "react";
import { useI18n } from "../../i18n";
import type { SecretCandidate } from "../../lib/omniIntent";

export interface SecretDetectConfirmProps {
  candidate: SecretCandidate;
  onConfirm: () => void;
  onReject: () => void;
}

/**
 * 自动识别命中类密码串时的确认框：
 * - 展示抽出后的检索描述与掩码凭据预览；
 * - 支持临时切换明文核对（明文仅留局部 state，卸载或候选变化即清零）；
 * - 确认则切入 `#capture-secret` 加密录入，拒绝则销毁候选并沿其余规则继续分流。
 */
export function SecretDetectConfirm({
  candidate,
  onConfirm,
  onReject,
}: SecretDetectConfirmProps) {
  const { t, tPlural } = useI18n();
  const [previewVisible, setPreviewVisible] = useState(false);

  // 候选凭据变化或组件卸载时立即重置明文预览态。
  useEffect(() => {
    setPreviewVisible(false);
    return () => {
      setPreviewVisible(false);
    };
  }, [candidate.candidateSecret]);

  const secretLength = candidate.candidateSecret.length;
  const masked = "•".repeat(Math.min(Math.max(secretLength, 4), 16));

  return (
    <div
      className="omni-secret-confirm"
      role="region"
      aria-label={t("search.secretConfirm.aria")}
    >
      <div className="omni-secret-confirm-head">
        <span className="omni-secret-badge">{t("search.secret.badge")}</span>
        <strong className="omni-secret-confirm-title">
          {t("search.secretConfirm.title")}
        </strong>
      </div>

      <div className="omni-secret-confirm-preview">
        <div className="omni-secret-preview-item">
          <span className="omni-secret-preview-label">
            {t("search.secretConfirm.descLabel")}
          </span>
          <span className="omni-secret-preview-value">
            {candidate.candidateDescription ||
              t("search.secretConfirm.descEmpty")}
          </span>
        </div>

        <div className="omni-secret-preview-item">
          <span className="omni-secret-preview-label">
            {t("search.secretConfirm.credentialLabel")}
          </span>
          <span className="omni-secret-preview-secret">
            {previewVisible
              ? candidate.candidateSecret
              : tPlural("search.secretConfirm.maskedLength", secretLength, {
                  masked,
                })}
          </span>
          <button
            type="button"
            className="text-button omni-secret-peek-btn"
            aria-label={t(
              previewVisible
                ? "search.secretConfirm.hideAria"
                : "search.secretConfirm.peekAria",
            )}
            onClick={() => setPreviewVisible((prev) => !prev)}
          >
            {t(
              previewVisible
                ? "search.secretConfirm.hide"
                : "search.secretConfirm.peek",
            )}
          </button>
        </div>
      </div>

      <div className="omni-secret-confirm-actions">
        <button
          type="button"
          className="ghost-button compact-btn"
          onClick={onReject}
        >
          {t("search.secretConfirm.reject")}
        </button>
        <button
          type="button"
          className="primary-button compact-btn"
          onClick={onConfirm}
        >
          {t("search.secretConfirm.confirm")}
        </button>
      </div>
    </div>
  );
}
