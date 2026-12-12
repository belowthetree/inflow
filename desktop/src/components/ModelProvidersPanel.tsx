import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type {
  ModelList,
  ModelListInput,
  ModelProbe,
  ModelProbeInput,
  ModelProviderInput,
  ModelProviderKeyInput,
  ModelProviderKind,
  ModelSettings,
} from "../bridge/types";
import { useConnectionProbe } from "../hooks/useConnectionProbe";
import { useModelDiscovery } from "../hooks/useModelDiscovery";
import { useProviderDrafts } from "../hooks/useProviderDrafts";
import type {
  AddMode,
  CustomProviderForm,
  ProviderDraft,
} from "../lib/providerRules";
import { DEFAULT_CUSTOM_PROVIDER_FORM } from "../lib/providerRules";
import { ErrorNotice } from "./ErrorNotice";
import { AddProviderForm } from "./model-providers/AddProviderForm";
import { ProviderCard } from "./model-providers/ProviderCard";
import type { ProviderEditorProps } from "./model-providers/ProviderEditor";

interface ModelProvidersPanelProps {
  settings: ModelSettings;
  loading: boolean;
  error: string | null;
  saving: boolean;
  onSave: (
    providers: ModelProviderInput[],
    activeProvider: string,
  ) => Promise<ModelSettings>;
  onSaveKey: (input: ModelProviderKeyInput) => Promise<ModelSettings>;
  onListModels: (input: ModelListInput) => Promise<ModelList>;
  onTestModel: (input: ModelProbeInput) => Promise<ModelProbe>;
  onRefresh: () => void;
  onClose: () => void;
}

/**
 * 模型提供商设置面板：只做组合与分区。
 *
 * 草稿、发现与连接测试分别由三个 hook 持有；本组件负责把它们的动作组合成
 * 卡片/编辑器/添加区需要的回调，并保留面板级动作（保存、撤销、重新读取、
 * 关闭）。跨 hook 的耦合只有两处，都写在这里而不是藏在 hook 里：
 *
 * 1. 切换编辑对象时丢弃上一个提供商的候选与测试结果（下面的 effect）；
 * 2. 改动 Base URL 或改用 Go 端点时，候选列表与测试结果同时作废。
 */
export function ModelProvidersPanel({
  settings,
  loading,
  error,
  saving,
  onSave,
  onSaveKey,
  onListModels,
  onTestModel,
  onRefresh,
  onClose,
}: ModelProvidersPanelProps) {
  const [addOpen, setAddOpen] = useState(false);
  const [addMode, setAddMode] = useState<AddMode>("preset");
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const [customForm, setCustomForm] = useState<CustomProviderForm>(
    DEFAULT_CUSTOM_PROVIDER_FORM,
  );

  const {
    candidates,
    query: candidateQuery,
    selected: candidateSelected,
    fetching,
    error: fetchError,
    setQuery: setCandidateQuery,
    fetchModels,
    toggle: toggleCandidate,
    select: selectCandidates,
    clearSelection,
    resetCandidates,
    reset: resetDiscovery,
  } = useModelDiscovery(onListModels);
  const {
    probing,
    result: probe,
    test: testModel,
    reset: resetProbe,
  } = useConnectionProbe(onTestModel);
  const {
    drafts,
    activeId,
    editingId,
    notice,
    failure,
    busy,
    dirty,
    updateDraft,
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
    reset: resetDrafts,
    save,
  } = useProviderDrafts({
    settings,
    saving,
    onSave,
    onSaveKey,
    resetCandidates,
    resetProbe,
  });

  useEffect(() => {
    // 切换编辑对象时丢弃上一个提供商的候选与测试结果。
    resetDiscovery();
    resetProbe();
  }, [editingId, resetDiscovery, resetProbe]);

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    await save();
  };

  const handleBaseUrlChange = (id: string, value: string) => {
    updateDraft(id, { baseUrl: value });
    resetCandidates();
    resetProbe();
  };

  const handleApplyGoEndpoint = () => {
    applyGoEndpoint();
    resetCandidates();
    resetProbe();
  };

  const handleFetchModels = (draft: ProviderDraft) => {
    if (fetching) {
      return;
    }
    resetProbe();
    void fetchModels(draft);
  };

  const handleTestModel = (draft: ProviderDraft) => {
    if (probing) {
      return;
    }
    void testModel(draft);
  };

  const handleAddSelected = () => {
    if (addSelectedCandidates(candidateSelected)) {
      clearSelection();
    }
  };

  const handleAddPreset = (kind: ModelProviderKind) => {
    addPreset(kind);
    setAddOpen(false);
  };

  const handleAddCustom = () => {
    if (!addCustom(customForm)) {
      return;
    }
    setAddOpen(false);
    setCustomForm(DEFAULT_CUSTOM_PROVIDER_FORM);
  };

  const handleDeleteConfirm = (id: string) => {
    remove(id);
    setDeleteId(null);
  };

  const handleReset = () => {
    resetDrafts();
    setDeleteId(null);
    setAddOpen(false);
  };

  const editorPropsFor = (draft: ProviderDraft): ProviderEditorProps => ({
    draft,
    saving,
    busy,
    fetching,
    probing,
    probe,
    fetchError,
    candidates,
    candidateQuery,
    candidateSelected,
    onUpdate: (patch) => updateDraft(draft.id, patch),
    onBaseUrlChange: (value) => handleBaseUrlChange(draft.id, value),
    onApplyGoEndpoint: handleApplyGoEndpoint,
    onAddModelRow: addModelRow,
    onRenameModelRow: renameModelRow,
    onRemoveModelRow: removeModelRow,
    onChooseModel: chooseModel,
    onFetchModels: () => handleFetchModels(draft),
    onTestModel: () => handleTestModel(draft),
    onCandidateQueryChange: setCandidateQuery,
    onToggleCandidate: toggleCandidate,
    onSelectCandidates: selectCandidates,
    onClearSelectedCandidates: clearSelection,
    onAddSelectedCandidates: handleAddSelected,
    onCloseCandidates: resetCandidates,
  });

  return (
    <form className="model-providers" onSubmit={handleSubmit}>
      <div className="settings-section-heading">
        <div>
          <h3>模型提供商</h3>
          <p>
            可同时保存多个提供商；Agent 与回答使用“当前”提供商的当前模型。
          </p>
        </div>
        <span
          className={`availability-badge${settings.available ? " is-available" : ""}`}
        >
          {settings.providers.length === 0
            ? "离线模式"
            : settings.available
              ? "当前可用"
              : "尚未就绪"}
        </span>
      </div>

      {loading ? (
        <p className="settings-loading" role="status">
          正在读取模型设置…
        </p>
      ) : null}
      {error ? (
        <ErrorNotice compact message={error} onRetry={onRefresh} />
      ) : null}

      {drafts.length === 0 ? (
        <div className="model-empty">
          <strong>尚未添加提供商</strong>
          <p>添加 OpenCode Go、OpenAI 兼容或 Ollama 后即可在 Agent 中使用模型。</p>
        </div>
      ) : (
        <ul className="model-provider-list">
          {drafts.map((draft) => (
            <ProviderCard
              key={draft.id}
              draft={draft}
              isActive={activeId === draft.id}
              isEditing={editingId === draft.id}
              isDeleting={deleteId === draft.id}
              onToggleEditing={() => toggleEditing(draft.id)}
              onSetActive={() => setActive(draft.id)}
              onRequestDelete={() => setDeleteId(draft.id)}
              onCancelDelete={() => setDeleteId(null)}
              onConfirmDelete={() => handleDeleteConfirm(draft.id)}
              editor={editorPropsFor(draft)}
            />
          ))}
        </ul>
      )}

      <AddProviderForm
        drafts={drafts}
        open={addOpen}
        mode={addMode}
        form={customForm}
        onToggleOpen={() => setAddOpen(!addOpen)}
        onChangeMode={setAddMode}
        onChangeForm={setCustomForm}
        onAddPreset={handleAddPreset}
        onAddCustom={handleAddCustom}
      />

      {failure ? (
        <p className="field-error" role="alert">
          {failure}
        </p>
      ) : null}
      {notice ? (
        <p className="settings-saved" role="status">
          {notice}
        </p>
      ) : null}

      <footer className="settings-actions">
        <div className="model-footer-links">
          <button
            type="button"
            className="text-button"
            onClick={onRefresh}
            disabled={saving || busy}
          >
            {loading ? "读取中…" : "重新读取"}
          </button>
          <button
            type="button"
            className="text-button"
            onClick={handleReset}
            disabled={saving || busy}
          >
            撤销修改
          </button>
        </div>
        <div className="quick-buttons">
          <button type="button" className="text-button" onClick={onClose}>
            取消
          </button>
          <button
            type="submit"
            className="primary-button primary-button-small"
            disabled={saving || busy || loading || !dirty}
          >
            {saving || busy ? "保存中…" : "保存设置"}
          </button>
        </div>
      </footer>
    </form>
  );
}
