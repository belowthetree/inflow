import { useCallback, useState } from "react";
import type { ModelList, ModelListInput } from "../bridge/types";
import { describeError } from "../bridge/DesktopBridge";
import { t } from "../i18n";
import type { ProviderDraft } from "../lib/providerRules";

/** 模型发现（获取模型列表 + 勾选候选）的控制器。 */
export interface ModelDiscoveryController {
  /** 最近一次获取到的模型；null 表示候选区未打开或已关闭。 */
  candidates: string[] | null;
  query: string;
  selected: string[];
  fetching: boolean;
  error: string | null;
  setQuery: (value: string) => void;
  /** 按编辑中的草稿获取模型列表；失败只写 error，不伪造候选。 */
  fetchModels: (draft: ProviderDraft) => Promise<void>;
  toggle: (model: string, checked: boolean) => void;
  select: (models: string[]) => void;
  clearSelection: () => void;
  /** 丢弃候选列表与勾选项；查询串与错误保留。 */
  resetCandidates: () => void;
  /** 切换编辑对象时清空全部候选状态。 */
  reset: () => void;
}

/**
 * 模型发现状态：候选列表、搜索串、勾选与错误。
 *
 * 未保存的提供商没有核心认识的 id，因此 `providerId` 只在 `persisted` 时发送；
 * 新密钥草稿随请求一起带出，但绝不写回任何读取结果。获取失败保留旧的候选
 * 列表（由调用方决定何时清空），避免一次网络失败就丢光用户已看到的结果。
 */
export function useModelDiscovery(
  onListModels: (input: ModelListInput) => Promise<ModelList>,
): ModelDiscoveryController {
  const [candidates, setCandidates] = useState<string[] | null>(null);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [fetching, setFetching] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const resetCandidates = useCallback(() => {
    setCandidates(null);
    setSelected([]);
  }, []);

  const clearSelection = useCallback(() => {
    setSelected([]);
  }, []);

  const reset = useCallback(() => {
    resetCandidates();
    setQuery("");
    setError(null);
  }, [resetCandidates]);

  const select = useCallback((models: string[]) => {
    setSelected(models);
  }, []);

  const toggle = useCallback((model: string, checked: boolean) => {
    setSelected((current) =>
      checked
        ? Array.from(new Set([...current, model]))
        : current.filter((item) => item !== model),
    );
  }, []);

  const fetchModels = async (draft: ProviderDraft) => {
    if (fetching) {
      return;
    }
    setFetching(true);
    setError(null);
    try {
      const result = await onListModels({
        providerId: draft.persisted ? draft.id : undefined,
        provider: draft.kind,
        baseUrl: draft.baseUrl.trim(),
        apiKeyEnv: draft.apiKeyEnv.trim(),
        ...(draft.apiKeyDraft ? { apiKey: draft.apiKeyDraft } : {}),
      });
      setCandidates(result.models);
      setSelected([]);
      setQuery("");
    } catch (fetchFailure) {
      setError(
        describeError(fetchFailure, t("hook.modelDiscovery.fetchFailed")),
      );
    } finally {
      setFetching(false);
    }
  };

  return {
    candidates,
    query,
    selected,
    fetching,
    error,
    setQuery,
    fetchModels,
    toggle,
    select,
    clearSelection,
    resetCandidates,
    reset,
  };
}
