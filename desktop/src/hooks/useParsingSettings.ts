import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../bridge/DesktopBridge";
import { describeError } from "../bridge/DesktopBridge";
import type { ParsingSettings, ParsingStatus } from "../bridge/types";
import { DEFAULT_PARSING_SETTINGS } from "../bridge/types";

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

/**
 * OCR/ASR 设置的读取、保存与引擎可用性检测。
 * 打开设置面板时才请求核心，关闭后保留上次结果。
 */
export function useParsingSettings(
  bridge: DesktopBridge,
  enabled: boolean,
): ParsingSettingsController {
  const [settings, setSettings] = useState<ParsingSettings>(
    DEFAULT_PARSING_SETTINGS,
  );
  const [status, setStatus] = useState<ParsingStatus | null>(null);
  const [state, setState] = useState<ParsingSettingsState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const requestRef = useRef(0);

  const load = useCallback(async () => {
    const requestId = ++requestRef.current;
    setState("loading");
    setError(null);
    try {
      const [nextSettings, nextStatus] = await Promise.all([
        bridge.getParsingSettings(),
        bridge.parsingStatus(),
      ]);
      if (requestId !== requestRef.current) {
        return;
      }
      setSettings(nextSettings);
      setStatus(nextStatus);
      setState("ready");
    } catch (loadError) {
      if (requestId !== requestRef.current) {
        return;
      }
      setState("error");
      setError(describeError(loadError, "无法读取 OCR/ASR 设置。"));
    }
  }, [bridge]);

  useEffect(() => {
    if (!enabled) {
      return;
    }
    void load();
  }, [enabled, load]);

  const refresh = useCallback(() => {
    void load();
  }, [load]);

  const save = useCallback(
    async (nextSettings: ParsingSettings) => {
      setSaving(true);
      setError(null);
      try {
        // 完整九字段与 Tauri command 一致；界面草稿已在 SettingsDialog 合并。
        const saved = await bridge.updateParsingSettings(nextSettings);
        const nextStatus = await bridge.parsingStatus();
        setSettings(saved);
        setStatus(nextStatus);
        setState("ready");
      } catch (saveError) {
        setError(describeError(saveError, "保存 OCR/ASR 设置失败。"));
        throw saveError;
      } finally {
        setSaving(false);
      }
    },
    [bridge],
  );

  return { settings, status, state, error, saving, save, refresh };
}
