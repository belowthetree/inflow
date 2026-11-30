import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { PipelineSettings, PipelineSettingsView } from "../bridge/types";

export type PipelineSettingsState = "idle" | "loading" | "ready" | "error";

export interface PipelineSettingsController {
  /** 核心返回的设置与工序定义；界面只按 definitions 渲染。 */
  view: PipelineSettingsView | null;
  state: PipelineSettingsState;
  error: string | null;
  saving: boolean;
  /** 重新读取设置与工序定义。 */
  refresh: () => void;
  /**
   * 用完整草稿替换设置；成功后以核心返回的视图为准（包含核心规范化结果）。
   * 失败时保留旧视图并抛出错误，界面继续使用用户草稿。
   */
  save: (settings: PipelineSettings) => Promise<void>;
}

/**
 * 任务流水线设置的读取、保存与错误状态。
 *
 * 打开设置面板时才读取核心；关闭后保留上次视图。保存成功后用核心返回值
 * 覆盖本地视图，保存失败不伪造成功、也不丢弃旧视图。工序定义中的默认值、
 * 上下界和控件类型全部由核心返回，这里不复制任何业务默认值。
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

  useEffect(() => {
    if (!enabled) {
      return;
    }
    void load();
    return () => {
      // 关闭面板或卸载后，迟到的读取结果不能再写入状态。
      requestRef.current += 1;
    };
  }, [enabled, load]);

  const refresh = useCallback(() => {
    void load();
  }, [load]);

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

  return { view, state, error, saving, refresh, save };
}
