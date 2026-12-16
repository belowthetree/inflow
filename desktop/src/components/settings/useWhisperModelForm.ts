import { useState } from "react";
import { describeError } from "../../bridge/DesktopBridge";
import type { WhisperModelController } from "../../hooks/useWhisperModel";
import { t as translate } from "../../i18n";

/** whisper 模型获取区的草稿与文件选择状态。 */
export interface WhisperModelForm {
  activeProfileId: string;
  onSelectProfile: (profileId: string) => void;
  modelPathDraft: string;
  onModelPathChange: (value: string) => void;
  modelPickerError: string | null;
  onPickModel: () => void;
}

/**
 * whisper 模型区的本地表单状态。
 *
 * 状态提升到设置对话框（本 hook 在 SettingsDialog 内调用）而不是分区组件：
 * 原实现中这些草稿在关闭设置后仍保留，分区随 `open` 卸载会改变该行为。
 */
export function useWhisperModelForm(
  whisper: WhisperModelController,
  onPickFiles: () => Promise<string[]>,
): WhisperModelForm {
  const [selectedProfile, setSelectedProfile] = useState("");
  const [modelPathDraft, setModelPathDraft] = useState("");
  const [modelPickerError, setModelPickerError] = useState<string | null>(null);

  const handlePickModel = async () => {
    setModelPickerError(null);
    try {
      const paths = await onPickFiles();
      const selected = paths[0];
      if (!selected) {
        return;
      }
      setModelPathDraft(selected);
      await whisper.importModel(selected);
    } catch (pickError) {
      setModelPickerError(
        describeError(pickError, translate("settings.whisper.pickOrImportError")),
      );
    }
  };

  const activeProfileId =
    selectedProfile || whisper.status?.profiles[0]?.id || "";

  return {
    activeProfileId,
    onSelectProfile: setSelectedProfile,
    modelPathDraft,
    onModelPathChange: (value) => {
      setModelPathDraft(value);
      setModelPickerError(null);
    },
    modelPickerError,
    onPickModel: () => void handlePickModel(),
  };
}
