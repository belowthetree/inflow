import { useEffect, useState } from "react";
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
      aria-label="密码识别确认"
    >
      <div className="omni-secret-confirm-head">
        <span className="omni-secret-badge">本地加密</span>
        <strong className="omni-secret-confirm-title">
          检测到疑似密码内容，是否按加密密码收入？
        </strong>
      </div>

      <div className="omni-secret-confirm-preview">
        <div className="omni-secret-preview-item">
          <span className="omni-secret-preview-label">检索描述</span>
          <span className="omni-secret-preview-value">
            {candidate.candidateDescription || "暂未包含描述（确认后可补充）"}
          </span>
        </div>

        <div className="omni-secret-preview-item">
          <span className="omni-secret-preview-label">抽出凭据</span>
          <span className="omni-secret-preview-secret">
            {previewVisible
              ? candidate.candidateSecret
              : `${masked}（${secretLength} 位）`}
          </span>
          <button
            type="button"
            className="text-button omni-secret-peek-btn"
            aria-label={previewVisible ? "隐藏候选密码" : "临时查看候选密码"}
            onClick={() => setPreviewVisible((prev) => !prev)}
          >
            {previewVisible ? "隐藏" : "临时查看"}
          </button>
        </div>
      </div>

      <div className="omni-secret-confirm-actions">
        <button
          type="button"
          className="ghost-button compact-btn"
          onClick={onReject}
        >
          不是密码，继续其他判断
        </button>
        <button
          type="button"
          className="primary-button compact-btn"
          onClick={onConfirm}
        >
          确认为密码
        </button>
      </div>
    </div>
  );
}
