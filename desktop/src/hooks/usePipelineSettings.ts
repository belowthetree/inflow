import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type {
  PipelineModelInput,
  PipelineModelSettings,
  PipelineSettings,
  PipelineSettingsView,
} from "../bridge/types";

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
  const [view, setView] = useState<PipelineSettingsView | null>(null);
  const [state, setState] = useState<PipelineSettingsState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const requestRef = useRef(0);

  const [pipelineModel, setPipelineModel] =
    useState<PipelineModelSettings | null>(null);
  const [modelState, setModelState] = useState<PipelineModelState>("idle");
  const [modelError, setModelError] = useState<string | null>(null);
  const [modelSaving, setModelSaving] = useState(false);
  const modelRequestRef = useRef(0);
  const modelSavingRef = useRef(false);

  const load = useCallback(async () => {
    const requestId = ++requestRef.current;
    setState("loading");
    setError(null);
    try {
      const next = await bridge.getPipelineSettings();
      if (requestId !== requestRef.current) {
        return;
      }
      setView(next);
      setState("ready");
    } catch (loadError) {
      if (requestId !== requestRef.current) {
        return;
      }
      setState("error");
      setError(describeError(loadError, "无法读取任务流水线设置。"));
    }
  }, [bridge]);

  const loadModel = useCallback(async () => {
    const requestId = ++modelRequestRef.current;
    setModelState("loading");
    setModelError(null);
    try {
      const next = await bridge.getPipelineModel();
      if (requestId !== modelRequestRef.current) {
        return;
      }
      setPipelineModel(next);
      setModelState("ready");
    } catch (loadError) {
      if (requestId !== modelRequestRef.current) {
        return;
      }
      // 只写模型区错误：工序设置继续按自己的读取结果渲染。
      setModelState("error");
      setModelError(describeError(loadError, "无法读取流水线模型设置。"));
    }
  }, [bridge]);

  useEffect(() => {
    if (!enabled) {
      return;
    }
    void load();
    void loadModel();
    return () => {
      // 关闭面板或卸载后，迟到的读取结果不能再写入状态。
      requestRef.current += 1;
      modelRequestRef.current += 1;
    };
  }, [enabled, load, loadModel]);

  const refresh = useCallback(() => {
    void load();
    void loadModel();
  }, [load, loadModel]);

  const save = useCallback(
    async (settings: PipelineSettings) => {
      // 保存优先于仍在途的读取，避免旧读取结果覆盖刚保存的视图。
      requestRef.current += 1;
      setSaving(true);
      setError(null);
      try {
        const next = await bridge.updatePipelineSettings(settings);
        setView(next);
        setState("ready");
      } catch (saveError) {
        setError(describeError(saveError, "保存任务流水线设置失败。"));
        throw saveError;
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  const saveModel = useCallback(
    async (input: PipelineModelInput) => {
      if (modelSavingRef.current) {
        // 保存中禁止重复提交；界面同时禁用下拉。
        return;
      }
      modelSavingRef.current = true;
      // 保存优先于仍在途的模型读取，避免旧读取覆盖刚保存的选择。
      const requestId = ++modelRequestRef.current;
      setModelSaving(true);
      setModelError(null);
      try {
        const next = await bridge.updatePipelineModel(input);
        if (requestId !== modelRequestRef.current) {
          return;
        }
        setPipelineModel(next);
        setModelState("ready");
      } catch (saveError) {
        if (requestId === modelRequestRef.current) {
          setModelError(describeError(saveError, "保存流水线模型失败。"));
        }
        throw saveError;
      } finally {
        modelSavingRef.current = false;
        setModelSaving(false);
      }
    },
    [bridge],
  );

  return {
    view,
    state,
    error,
    saving,
    refresh,
    save,
    pipelineModel,
    modelState,
    modelError,
    modelSaving,
    saveModel,
  };
}
