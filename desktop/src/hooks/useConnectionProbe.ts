import { useCallback, useState } from "react";
import type { ModelProbe, ModelProbeInput } from "../bridge/types";
import { describeError } from "../bridge/DesktopBridge";
import { t } from "../i18n";
import type { ProviderDraft } from "../lib/providerRules";
import { DEFAULT_REASONING_EFFORT } from "../lib/providerRules";

/** 一次连接测试的结果；失败时 message 是核心返回的真实错误。 */
export interface ConnectionProbeResult {
  ok: boolean;
  message: string;
}

/** 连接测试的控制器。 */
export interface ConnectionProbeController {
  probing: boolean;
  result: ConnectionProbeResult | null;
  /** 用编辑中的草稿测试连接；错误转成可展示文案，不抛给调用方。 */
  test: (draft: ProviderDraft) => Promise<void>;
  /** 丢弃上一次测试结果。 */
  reset: () => void;
}

/**
 * 连接测试状态：进行中标记与最后一次结果。
 *
 * 与模型发现一样，`providerId` 只在草稿已保存时发送；密钥草稿随请求带出，
 * 不写入任何读取响应。测试期间重复调用直接忽略，避免并发探测同一端点。
 */
export function useConnectionProbe(
  onTestModel: (input: ModelProbeInput) => Promise<ModelProbe>,
): ConnectionProbeController {
  const [probing, setProbing] = useState(false);
  const [result, setResult] = useState<ConnectionProbeResult | null>(null);

  const reset = useCallback(() => {
    setResult(null);
  }, []);

  const test = async (draft: ProviderDraft) => {
    if (probing) {
      return;
    }
    setProbing(true);
    setResult(null);
    try {
      const probe = await onTestModel({
        providerId: draft.persisted ? draft.id : undefined,
        provider: draft.kind,
        model: draft.model.trim(),
        baseUrl: draft.baseUrl.trim(),
        apiKeyEnv: draft.apiKeyEnv.trim(),
        reasoningEffort: draft.reasoningEffort ?? DEFAULT_REASONING_EFFORT,
        ...(draft.apiKeyDraft ? { apiKey: draft.apiKeyDraft } : {}),
      });
      setResult({
        ok: true,
        message: probe.reply.trim()
          ? t("hook.probe.successWithReply", { reply: probe.reply.trim() })
          : t("hook.probe.success"),
      });
    } catch (probeFailure) {
      setResult({
        ok: false,
        message: describeError(probeFailure, t("hook.probe.failed")),
      });
    } finally {
      setProbing(false);
    }
  };

  return { probing, result, test, reset };
}
