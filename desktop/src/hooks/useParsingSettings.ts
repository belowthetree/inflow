import { useCallback } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import type { ParsingSettings, ParsingStatus } from "../bridge/types";
import { DEFAULT_PARSING_SETTINGS } from "../bridge/types";
import { t } from "../i18n";
import { useAsyncResource, useSaveAction } from "./useAsyncResource";

export type ParsingSettingsState = "idle" | "loading" | "ready" | "error";

export interface ParsingSettingsController {
  settings: ParsingSettings;
  status: ParsingStatus | null;
  state: ParsingSettingsState;
  error: string | null;
  saving: boolean;
  save: (settings: ParsingSettings) => Promise<void>;
  refresh: () => void;
}

/** 设置与引擎可用性一起读取、一起写回，避免两者出现半新半旧的组合。 */
interface ParsingSnapshot {
  settings: ParsingSettings;
  status: ParsingStatus | null;
}

const INITIAL_SNAPSHOT: ParsingSnapshot = {
  settings: DEFAULT_PARSING_SETTINGS,
  status: null,
};

/**
 * OCR/ASR 设置的读取、保存与引擎可用性检测。
 * 打开设置面板时才请求核心，关闭后保留上次结果。
 */
export function useParsingSettings(
  bridge: DesktopBridge,
  enabled: boolean,
): ParsingSettingsController {
  const resource = useAsyncResource<ParsingSnapshot>({
    loader: () =>
      Promise.all([bridge.getParsingSettings(), bridge.parsingStatus()]).then(
        ([settings, status]) => ({ settings, status }),
      ),
    initial: INITIAL_SNAPSHOT,
    errorMessage: t("hook.parsing.loadFailed"),
    enabled,
  });
  const { setData, setError, markReady, refresh } = resource;

  const { saving, run } = useSaveAction({ onError: setError });

  const save = useCallback(
    async (nextSettings: ParsingSettings) => {
      await run(async () => {
        // 完整九字段与 Tauri command 一致；界面草稿已在 SettingsDialog 合并。
        const saved = await bridge.updateParsingSettings(nextSettings);
        const nextStatus = await bridge.parsingStatus();
        setData({ settings: saved, status: nextStatus });
        markReady();
      }, t("hook.parsing.saveFailed"));
    },
    [bridge, markReady, run, setData],
  );

  return {
    settings: resource.data.settings,
    status: resource.data.status,
    state: resource.state,
    error: resource.error,
    saving,
    save,
    refresh,
  };
}
