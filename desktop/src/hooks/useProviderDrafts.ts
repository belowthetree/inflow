import { useEffect, useRef, useState } from "react";
import { describeError } from "../bridge/DesktopBridge";
import type {
  ModelProviderInput,
  ModelProviderKeyInput,
  ModelProviderKind,
  ModelSettings,
} from "../bridge/types";
import { t } from "../i18n";
import type { CustomProviderForm, ProviderDraft } from "../lib/providerRules";
import {
  addModelRow as addModelRowRule,
  addSelectedModels,
  chooseModel as chooseModelRule,
  customDraft,
  effectiveActiveProvider,
  isProviderDraftsDirty,
  presetBaseUrl,
  presetDraft,
  removeModelRow as removeModelRowRule,
  renameModelRow as renameModelRowRule,
  toDraft,
  toProviderInputs,
  validateCustomForm,
  validateDrafts,
} from "../lib/providerRules";

/** `useProviderDrafts` 的外部依赖；两个 reset 回调必须保持稳定引用。 */
export interface ProviderDraftsOptions {
  /** 服务端设置；变化时重建草稿（保存期间除外）。 */
  settings: ModelSettings;
  saving: boolean;
  onSave: (
    providers: ModelProviderInput[],
    activeProvider: string,
  ) => Promise<ModelSettings>;
  onSaveKey: (input: ModelProviderKeyInput) => Promise<ModelSettings>;
  /** 丢弃候选列表与勾选（设置被采纳、保存成功、撤销时调用）。 */
  resetCandidates: () => void;
  /** 丢弃连接测试结果。 */
  resetProbe: () => void;
}

/** 草稿列表控制器：列表、活动项、编辑项与整表保存。 */
export interface ProviderDraftsController {
  drafts: ProviderDraft[];
  /** 当前正在编辑的草稿；编辑对象被删除或收起时为 undefined。 */
  editing: ProviderDraft | undefined;
  activeId: string;
  editingId: string | null;
  notice: string | null;
  failure: string | null;
  busy: boolean;
  dirty: boolean;
  updateDraft: (id: string, patch: Partial<ProviderDraft>) => void;
  updateEditing: (patch: Partial<ProviderDraft>) => void;
  /** 展开/收起某个提供商的编辑器。 */
  toggleEditing: (id: string) => void;
  /** 设为当前提供商（同时清掉上一次的保存提示）。 */
  setActive: (id: string) => void;
  remove: (id: string) => void;
  addPreset: (kind: ModelProviderKind) => void;
  /** 添加自定义提供商；校验失败返回 false 并写入 failure。 */
  addCustom: (form: CustomProviderForm) => boolean;
  addModelRow: () => void;
  renameModelRow: (index: number, value: string) => void;
  removeModelRow: (index: number) => void;
  chooseModel: (model: string) => void;
  /** 把候选加入编辑中的草稿；无编辑对象或候选为空时返回 false。 */
  addSelectedCandidates: (models: string[]) => boolean;
  applyGoEndpoint: () => void;
  /** 丢弃全部本地修改，回到服务端设置。 */
  reset: () => void;
  /** 校验并整表保存；提供商先存，密钥草稿随后逐个写入。 */
  save: () => Promise<void>;
}

/**
 * 提供商草稿列表：与服务端设置同步、增删改、密钥意图与整表保存。
 *
 * 服务端设置是唯一来源：`settings` 变化时重建草稿，但保存进行中（`busyRef`）
 * 直接忽略——否则刚发出保存就到达的旧响应会把用户草稿冲掉。保存先提交提供
 * 商列表，再按草稿里的“清除/新密钥”意图逐个调用 `onSaveKey`，最后以核心返回
 * 的设置重建草稿；失败只写 failure，不伪造成功。
 */
export function useProviderDrafts({
  settings,
  saving,
  onSave,
  onSaveKey,
  resetCandidates,
  resetProbe,
}: ProviderDraftsOptions): ProviderDraftsController {
  const [baseline, setBaseline] = useState<ModelSettings>(settings);
  const [drafts, setDrafts] = useState<ProviderDraft[]>(() =>
    settings.providers.map(toDraft),
  );
  const [activeId, setActiveId] = useState(settings.activeProvider);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);

  useEffect(() => {
    if (busyRef.current) {
      return;
    }
    setBaseline(settings);
    setDrafts(settings.providers.map(toDraft));
    setActiveId(settings.activeProvider);
    setEditingId((current) =>
      current && settings.providers.some((provider) => provider.id === current)
        ? current
        : null,
    );
    resetCandidates();
    resetProbe();
    setFailure(null);
  }, [settings, resetCandidates, resetProbe]);

  const editing =
    editingId === null
      ? undefined
      : drafts.find((draft) => draft.id === editingId);

  const updateDraft = (id: string, patch: Partial<ProviderDraft>) => {
    setDrafts((current) =>
      current.map((draft) => (draft.id === id ? { ...draft, ...patch } : draft)),
    );
  };

  const updateEditing = (patch: Partial<ProviderDraft>) => {
    if (editing) {
      updateDraft(editing.id, patch);
    }
  };

  const toggleEditing = (id: string) => {
    setEditingId((current) => (current === id ? null : id));
  };

  const setActive = (id: string) => {
    setActiveId(id);
    setNotice(null);
  };

  const remove = (id: string) => {
    const remaining = drafts.filter((draft) => draft.id !== id);
    setDrafts(remaining);
    if (editingId === id) {
      setEditingId(null);
    }
    if (activeId === id) {
      setActiveId(remaining[0]?.id ?? "");
    }
    setNotice(null);
  };

  const addPreset = (kind: ModelProviderKind) => {
    const draft = presetDraft(kind, drafts);
    if (!draft) {
      return;
    }
    setDrafts((current) => [...current, draft]);
    if (!activeId) {
      setActiveId(draft.id);
    }
    setEditingId(draft.id);
    setNotice(null);
    setFailure(null);
  };

  const addCustom = (form: CustomProviderForm): boolean => {
    const invalid = validateCustomForm(form);
    if (invalid) {
      setFailure(invalid);
      return false;
    }
    const draft = customDraft(form, drafts);
    setDrafts((current) => [...current, draft]);
    if (!activeId) {
      setActiveId(draft.id);
    }
    setEditingId(draft.id);
    setFailure(null);
    setNotice(null);
    return true;
  };

  const addModelRow = () => {
    if (!editing) {
      return;
    }
    updateEditing(addModelRowRule(editing));
  };

  const renameModelRow = (index: number, value: string) => {
    if (!editing) {
      return;
    }
    updateEditing(renameModelRowRule(editing, index, value));
  };

  const removeModelRow = (index: number) => {
    if (!editing) {
      return;
    }
    updateEditing(removeModelRowRule(editing, index));
  };

  const chooseModel = (model: string) => {
    updateEditing(chooseModelRule(model));
  };

  const addSelectedCandidates = (models: string[]): boolean => {
    if (!editing) {
      return false;
    }
    const patch = addSelectedModels(editing, models);
    if (!patch) {
      return false;
    }
    updateEditing(patch);
    return true;
  };

  const applyGoEndpoint = () => {
    const baseUrl = presetBaseUrl("opencode_go");
    if (baseUrl) {
      updateEditing({ baseUrl });
    }
  };

  const reset = () => {
    setDrafts(baseline.providers.map(toDraft));
    setActiveId(baseline.activeProvider);
    setEditingId(null);
    setFailure(null);
    setNotice(null);
    resetCandidates();
    resetProbe();
  };

  const dirty = isProviderDraftsDirty(drafts, activeId, baseline);

  const save = async (): Promise<void> => {
    if (saving || busy || !dirty) {
      return;
    }
    const validation = validateDrafts(drafts);
    if (validation) {
      setFailure(validation);
      setNotice(null);
      return;
    }
    const providers = toProviderInputs(drafts);
    const effectiveActive = effectiveActiveProvider(providers, activeId);
    setBusy(true);
    busyRef.current = true;
    setFailure(null);
    setNotice(null);
    try {
      let saved = await onSave(providers, effectiveActive);
      for (const draft of drafts) {
        if (draft.clearKey || draft.apiKeyDraft.trim()) {
          saved = await onSaveKey(
            draft.clearKey
              ? { providerId: draft.id, clearApiKey: true }
              : { providerId: draft.id, apiKey: draft.apiKeyDraft.trim() },
          );
        }
      }
      setBaseline(saved);
      setDrafts(saved.providers.map(toDraft));
      setActiveId(saved.activeProvider);
      setEditingId(null);
      resetCandidates();
      resetProbe();
      setNotice(t("hook.provider.savedNotice"));
    } catch (saveFailure) {
      setFailure(describeError(saveFailure, t("hook.provider.saveDraftsFailed")));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  return {
    drafts,
    editing,
    activeId,
    editingId,
    notice,
    failure,
    busy,
    dirty,
    updateDraft,
    updateEditing,
    toggleEditing,
    setActive,
    remove,
    addPreset,
    addCustom,
    addModelRow,
    renameModelRow,
    removeModelRow,
    chooseModel,
    addSelectedCandidates,
    applyGoEndpoint,
    reset,
    save,
  };
}
