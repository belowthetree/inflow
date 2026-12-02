import { useCallback } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderInput,
  ModelProviderKeyInput,
  ModelSettings,
  StorageSettings,
} from "../bridge/types";
import { DEFAULT_MODEL_SETTINGS } from "../bridge/types";
import { useAsyncResource, useSaveAction } from "./useAsyncResource";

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
  saveProviderKey: (input: ModelProviderKeyInput) => Promise<ModelSettings>;
  listModels: (input: ModelListInput) => Promise<ModelList>;
  testModel: (input: ModelProbeInput) => Promise<ModelProbe>;
  saveStorage: (dataDir: string) => Promise<StorageSettings>;
  refresh: () => void;
}

/** 模型与数据目录一起读取、一起写回；秘密只走只写补丁，不进入读取状态。 */
interface ProviderStorageSnapshot {
  modelSettings: ModelSettings;
  storage: StorageSettings | null;
}

const INITIAL_SNAPSHOT: ProviderStorageSnapshot = {
  modelSettings: DEFAULT_MODEL_SETTINGS,
  storage: null,
};

/** 打开设置时读取模型与目录；秘密只进入只写补丁，不进入 React 读取状态。 */
export function useProviderStorageSettings(
  bridge: DesktopBridge,
  enabled: boolean,
): ProviderStorageController {
  const resource = useAsyncResource<ProviderStorageSnapshot>({
    loader: () =>
      Promise.all([bridge.getModelSettings(), bridge.getStorageSettings()]).then(
        ([modelSettings, storage]) => ({ modelSettings, storage }),
      ),
    initial: INITIAL_SNAPSHOT,
    errorMessage: "无法读取模型与数据目录设置。",
    enabled,
  });
  const { setData, setError, markReady, refresh } = resource;

  const { saving: savingModel, run: runModelSave } = useSaveAction({
    onError: setError,
  });
  const { saving: savingStorage, run: runStorageSave } = useSaveAction({
    onError: setError,
  });
  // API Key 保存原本不占用按钮的 saving 标志，这里只用它的错误处理。
  const { run: runKeySave } = useSaveAction({ onError: setError });

  const saveProviders = useCallback(
    async (providers: ModelProviderInput[], activeProvider: string) => {
      return await runModelSave(async () => {
        // 与 Tauri command 一致：一次提交完整提供商补丁。
        const saved = await bridge.saveModelProviders({
          providers,
          activeProvider,
        });
        setData((current) => ({ ...current, modelSettings: saved }));
        markReady();
        return saved;
      }, "保存模型提供商设置失败。");
    },
    [bridge, markReady, runModelSave, setData],
  );

  const saveProviderKey = useCallback(
    async (input: ModelProviderKeyInput) => {
      return await runKeySave(async () => {
        const saved = await bridge.updateModelProviderKey(input);
        setData((current) => ({ ...current, modelSettings: saved }));
        markReady();
        return saved;
      }, "保存 API Key 失败。");
    },
    [bridge, markReady, runKeySave, setData],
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
      return await runStorageSave(async () => {
        const saved = await bridge.updateStorageSettings(dataDir);
        setData((current) => ({ ...current, storage: saved }));
        markReady();
        return saved;
      }, "保存数据目录失败。");
    },
    [bridge, markReady, runStorageSave, setData],
  );

  return {
    modelSettings: resource.data.modelSettings,
    storage: resource.data.storage,
    state: resource.state,
    error: resource.error,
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
