import { useCallback, useRef } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type {
  PipelineModelInput,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
} from "../bridge/types";
import { t } from "../i18n";
import {
  useAsyncResource,
  useRequestGuard,
  useSaveAction,
} from "./useAsyncResource";

export type PipelineSettingsState = "idle" | "loading" | "ready" | "error";
/** 流水线模型的读取状态；与工序设置相互独立，互不阻塞。 */
export type PipelineModelState = PipelineSettingsState;

export interface PipelineSettingsController {
  /** 核心返回的设置与工序定义；界面只按 definitions 渲染。 */
  view: PipelineSettingsView | null;
  state: PipelineSettingsState;
  error: string | null;
  saving: boolean;
  /** 重新读取设置、工序定义与流水线模型。 */
  refresh: () => void;
  /**
   * 用完整草稿替换设置；成功后以核心返回的视图为准（包含核心规范化结果）。
   * 失败时保留旧视图并抛出错误，界面继续使用用户草稿。
   */
  save: (settings: PipelineSettings) => Promise<void>;
  /** 流水线专用模型的可选项与已保存选择；读取失败时为 null。 */
  pipelineModel: PipelineModelSettings | null;
  modelState: PipelineModelState;
  modelError: string | null;
  modelSaving: boolean;
  /**
   * 保存或清除流水线专用模型；成功后以核心返回的视图为准，失败时保留旧
   * 视图、写入 modelError 并抛出。保存期间重复调用直接忽略。
   */
  saveModel: (input: PipelineModelInput) => Promise<void>;
}

/**
 * 任务流水线设置的读取、保存与错误状态。
 *
 * 打开设置面板时才读取核心；关闭后保留上次视图。保存成功后用核心返回值
 * 覆盖本地视图，保存失败不伪造成功、也不丢弃旧视图。工序定义中的默认值、
 * 上下界和控件类型全部由核心返回，这里不复制任何业务默认值。
 *
 * 流水线模型与工序设置并行、独立读取：模型读取失败只写模型区错误，不影响
 * 工序设置；两者各自丢弃关闭面板后才到达的响应。
 */
export function usePipelineSettings(
  bridge: DesktopBridge,
  enabled: boolean,
): PipelineSettingsController {
  const viewGuard = useRequestGuard();
  const modelGuard = useRequestGuard();
  /** 保存中禁止重复提交；界面同时禁用下拉。 */
  const modelSavingRef = useRef(false);
  /** 在途模型保存的请求序号，用于判断迟到的保存错误是否仍然相关。 */
  const modelSaveIdRef = useRef<number | null>(null);

  const view = useAsyncResource<PipelineSettingsView | null>({
    loader: () => bridge.getPipelineSettings(),
    initial: null,
    errorMessage: t("hook.pipeline.loadFailed"),
    enabled,
    guard: viewGuard,
    // 关闭面板或卸载后，迟到的读取结果不能再写入状态。
    invalidateOnDisable: true,
  });

  const model = useAsyncResource<PipelineModelSettings | null>({
    loader: () => bridge.getPipelineModel(),
    initial: null,
    // 只写模型区错误：工序设置继续按自己的读取结果渲染。
    errorMessage: t("hook.pipeline.modelLoadFailed"),
    enabled,
    guard: modelGuard,
    invalidateOnDisable: true,
  });

  const {
    setData: setView,
    setError: setViewError,
    markReady: markViewReady,
    refresh: refreshView,
  } = view;
  const {
    setData: setModel,
    setError: setModelError,
    markReady: markModelReady,
    refresh: refreshModel,
  } = model;

  const { saving, run: runSave } = useSaveAction({ onError: setViewError });

  const onModelSaveError = useCallback(
    (message: string | null) => {
      const requestId = modelSaveIdRef.current;
      // 已有更新的模型读取/保存时，旧保存的错误不再回写，避免覆盖新状态。
      if (
        message === null ||
        (requestId !== null && modelGuard.isCurrent(requestId))
      ) {
        setModelError(message);
      }
    },
    [modelGuard, setModelError],
  );

  const { saving: modelSaving, run: runModelSave } = useSaveAction({
    onError: onModelSaveError,
  });

  const refresh = useCallback(() => {
    refreshView();
    refreshModel();
  }, [refreshModel, refreshView]);

  const save = useCallback(
    async (settings: PipelineSettings) => {
      // 保存优先于仍在途的读取，避免旧读取结果覆盖刚保存的视图。
      viewGuard.invalidate();
      await runSave(async () => {
        const next = await bridge.updatePipelineSettings(settings);
        setView(next);
        markViewReady();
      }, t("hook.pipeline.saveFailed"));
    },
    [bridge, markViewReady, runSave, setView, viewGuard],
  );

  const saveModel = useCallback(
    async (input: PipelineModelInput) => {
      if (modelSavingRef.current) {
        return;
      }
      modelSavingRef.current = true;
      // 保存优先于仍在途的模型读取，避免旧读取覆盖刚保存的选择。
      const requestId = modelGuard.next();
      modelSaveIdRef.current = requestId;
      try {
        await runModelSave(async () => {
          const next = await bridge.updatePipelineModel(input);
          if (!modelGuard.isCurrent(requestId)) {
            return;
          }
          setModel(next);
          markModelReady();
        }, t("hook.pipeline.modelSaveFailed"));
      } finally {
        modelSaveIdRef.current = null;
        modelSavingRef.current = false;
      }
    },
    [bridge, markModelReady, modelGuard, runModelSave, setModel],
  );

  return {
    view: view.data,
    state: view.state,
    error: view.error,
    saving,
    refresh,
    save,
    pipelineModel: model.data,
    modelState: model.state,
    modelError: model.error,
    modelSaving,
    saveModel,
  };
}
