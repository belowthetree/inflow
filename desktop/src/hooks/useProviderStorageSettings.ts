import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  ModelListInput,
  ModelListResult,
  ModelProbeInput,
  ModelProbeResult,
  ModelProviderInput,
  ModelProviderKeyPatch,
  ModelSettings,
  StorageSettings,
} from "../bridge/types";
import { DEFAULT_MODEL_SETTINGS } from "../bridge/types";

export type ProviderStorageState = "idle" | "loading" | "ready" | "error";

export interface ProviderStorageController {
  modelSettings: ModelSettings;
  storage: StorageSettings | null;
  state: ProviderStorageState;
  error: string | null;
  savingModel: boolean;
  savingStorage: boolean;
  saveProviders: (
    providers: ModelProviderInput[],
    activeProvider: string,
  ) => Promise<ModelSettings>;
  saveProviderKey: (
    providerId: string,
    patch: ModelProviderKeyPatch,
  ) => Promise<ModelSettings>;
  listModels: (input: ModelListInput) => Promise<ModelListResult>;
  testModel: (input: ModelProbeInput) => Promise<ModelProbeResult>;
  saveStorage: (dataDir: string) => Promise<StorageSettings>;
  refresh: () => void;
}

/** 打开设置时读取模型与目录；秘密只进入只写补丁，不进入 React 读取状态。 */
export function useProviderStorageSettings(
  bridge: DesktopBridge,
  enabled: boolean,
): ProviderStorageController {
  const [modelSettings, setModelSettings] =
    useState<ModelSettings>(DEFAULT_MODEL_SETTINGS);
  const [storage, setStorage] = useState<StorageSettings | null>(null);
  const [state, setState] = useState<ProviderStorageState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [savingModel, setSavingModel] = useState(false);
  const [savingStorage, setSavingStorage] = useState(false);
  const requestRef = useRef(0);

  const load = useCallback(async () => {
    const requestId = ++requestRef.current;
    setState("loading");
    setError(null);
    try {
      const [nextModel, nextStorage] = await Promise.all([
        bridge.getModelSettings(),
        bridge.getStorageSettings(),
      ]);
      if (requestId !== requestRef.current) {
        return;
      }
      setModelSettings(nextModel);
      setStorage(nextStorage);
      setState("ready");
    } catch (loadError) {
      if (requestId !== requestRef.current) {
        return;
      }
      setState("error");
      setError(describeError(loadError, "无法读取模型与数据目录设置。"));
    }
  }, [bridge]);

  useEffect(() => {
    if (enabled) {
      void load();
    }
  }, [enabled, load]);

  const saveProviders = useCallback(
    async (providers: ModelProviderInput[], activeProvider: string) => {
      setSavingModel(true);
      setError(null);
      try {
        const saved = await bridge.saveModelProviders(
          providers,
          activeProvider,
        );
        setModelSettings(saved);
        setState("ready");
        return saved;
      } catch (saveError) {
        setError(describeError(saveError, "保存模型提供商设置失败。"));
        throw saveError;
      } finally {
        setSavingModel(false);
      }
    },
    [bridge],
  );

  const saveProviderKey = useCallback(
    async (providerId: string, patch: ModelProviderKeyPatch) => {
      setError(null);
      try {
        const saved = await bridge.updateModelProviderKey(providerId, patch);
        setModelSettings(saved);
        setState("ready");
        return saved;
      } catch (saveError) {
        setError(describeError(saveError, "保存 API Key 失败。"));
        throw saveError;
      }
    },
    [bridge],
  );

  const listModels = useCallback(
    async (input: ModelListInput) => bridge.listModels(input),
    [bridge],
  );

  const testModel = useCallback(
    async (input: ModelProbeInput) => bridge.testModel(input),
    [bridge],
  );

  const saveStorage = useCallback(
    async (dataDir: string) => {
      setSavingStorage(true);
      setError(null);
      try {
        const saved = await bridge.updateStorageSettings(dataDir);
        setStorage(saved);
        setState("ready");
        return saved;
      } catch (saveError) {
        setError(describeError(saveError, "保存数据目录失败。"));
        throw saveError;
      } finally {
        setSavingStorage(false);
      }
    },
    [bridge],
  );

  const refresh = useCallback(() => {
    void load();
  }, [load]);

  return {
    modelSettings,
    storage,
    state,
    error,
    savingModel,
    savingStorage,
    saveProviders,
    saveProviderKey,
    listModels,
    testModel,
    saveStorage,
    refresh,
  };
}
