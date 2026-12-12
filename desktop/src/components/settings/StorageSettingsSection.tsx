import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { StorageSettings } from "../../bridge/types";
import type { ProviderStorageState } from "../../hooks/useProviderStorageSettings";
import { ErrorNotice } from "../ErrorNotice";
import { SettingsActions } from "./SettingsActions";

const SOURCE_LABELS = {
  explicit: "显式 CLI 参数",
  environment: "环境变量覆盖",
  settings: "已保存设置",
  default: "默认目录",
};

function storageDraftValue(storage: StorageSettings | null): string {
  if (!storage) {
    return "";
  }
  // 可更新时编辑 bootstrap 中的目标目录；锁定覆盖时只展示活动目录。
  return storage.canUpdate ? storage.configuredDataDir : storage.dataDir;
}

interface StorageSettingsSectionProps {
  /** 非活动分区只保留表单草稿，不渲染 DOM。 */
  active: boolean;
  /** 嵌入合并页签时省略独立 tabpanel 角色与取消按钮。 */
  embedded?: boolean;
  storage: StorageSettings | null;
  providerState: ProviderStorageState;
  providerError: string | null;
  saving: boolean;
  notice: string | null;
  onNotice: (notice: string | null) => void;
  mock?: boolean;
  onSave: (dataDir: string) => Promise<StorageSettings>;
  onRefresh: () => void;
  onClose: () => void;
}

export function StorageSettingsSection({
  active,
  embedded = false,
  storage,
  providerState,
  providerError,
  saving,
  notice,
  onNotice,
  mock = false,
  onSave,
  onRefresh,
  onClose,
}: StorageSettingsSectionProps) {
  const [baselineDir, setBaselineDir] = useState(() =>
    storageDraftValue(storage).trim(),
  );
  const [storageDraft, setStorageDraft] = useState(() =>
    storageDraftValue(storage),
  );
  const [storageValidation, setStorageValidation] = useState<string | null>(
    null,
  );

  useEffect(() => {
    const nextValue = storageDraftValue(storage);
    setBaselineDir(nextValue.trim());
    setStorageDraft(nextValue);
    setStorageValidation(null);
  }, [storage]);

  useEffect(() => {
    if (!active) {
      setStorageValidation(null);
    }
  }, [active]);

  if (!active) {
    return null;
  }

  const storageLocked = !storage?.canUpdate;
  const dirty = Boolean(
    storage && !storageLocked && storageDraft.trim() !== baselineDir,
  );

  const handleStorageSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (storageLocked || !storage || !dirty || saving) {
      return;
    }
    const nextDataDir = storageDraft.trim();
    if (!nextDataDir) {
      setStorageValidation("请输入数据目录。");
      return;
    }
    setStorageValidation(null);
    try {
      await onSave(nextDataDir);
      setBaselineDir(nextDataDir);
      onNotice(
        mock
          ? "仅更新了此 Mock 实例的内存目录值；不会写入 bootstrap 或改变真实核心。"
          : "数据目录已保存，重启 InfoWorld 后生效。旧数据不会自动迁移或删除。",
      );
    } catch {
      onNotice(null);
    }
  };

  return (
    <form
      id={embedded ? undefined : "settings-panel-storage"}
      role={embedded ? undefined : "tabpanel"}
      aria-labelledby={embedded ? undefined : "settings-tab-storage"}
      className={embedded ? "settings-embedded-section" : "settings-panel"}
      onSubmit={handleStorageSubmit}
    >
      <div className="settings-section-heading">
        <div>
          <h3>数据存储</h3>
          <p>修改定位配置，不迁移旧数据；运行中的核心在重启后才会使用新目录。</p>
        </div>
        {storage?.restartRequired ? (
          <span className="availability-badge is-restart">等待重启</span>
        ) : null}
      </div>

      {providerState === "loading" ? (
        <p className="settings-loading" role="status">
          正在读取数据目录…
        </p>
      ) : null}
      {providerError ? (
        <ErrorNotice compact message={providerError} onRetry={onRefresh} />
      ) : null}

      {storage ? (
        <>
          <dl className="storage-summary">
            <div>
              <dt>当前活动目录</dt>
              <dd>
                <code>{storage.dataDir}</code>
              </dd>
            </div>
            <div>
              <dt>默认目录</dt>
              <dd>
                <code>{storage.defaultDataDir}</code>
              </dd>
            </div>
            <div>
              <dt>配置目录</dt>
              <dd>
                <code>{storage.configuredDataDir}</code>
              </dd>
            </div>
            <div>
              <dt>配置来源</dt>
              <dd>{SOURCE_LABELS[storage.source]}</dd>
            </div>
          </dl>

          {storageLocked ? (
            <div className="storage-lock-note" role="note">
              <strong>当前目录由启动覆盖锁定</strong>
              <p>
                {storage.source === "explicit"
                  ? "显式 --data-dir 参数优先于界面设置。请移除该参数并重启后再修改。"
                  : "INFOWORLD_DATA_DIR 环境变量优先于界面设置。请移除环境变量并重启后再修改。"}
              </p>
            </div>
          ) : null}

          <label className="settings-field settings-field-wide storage-path-field">
            <span>新数据目录</span>
            <input
              aria-label="新数据目录"
              value={storageDraft}
              disabled={storageLocked || saving}
              onChange={(event) => {
                setStorageDraft(event.target.value);
                onNotice(null);
                setStorageValidation(null);
              }}
            />
          </label>
          <p className="settings-hint">
            保存只更新 bootstrap 定位并验证目标可创建，不覆盖目标数据库，也不删除旧目录。
          </p>
          {storageValidation ? (
            <p className="field-error" role="alert">
              {storageValidation}
            </p>
          ) : null}
        </>
      ) : (
        <p className="settings-hint">
          数据目录尚未读取，请重新读取后重试。
        </p>
      )}

      {notice ? (
        <p className="settings-saved" role="status">
          {notice}
        </p>
      ) : null}
      <SettingsActions
        saving={saving}
        refreshLabel="重新读取"
        submitLabel={embedded ? "保存目录" : "保存设置"}
        showCancel={!embedded}
        disabled={storageLocked || !storage || !dirty}
        onRefresh={onRefresh}
        onClose={onClose}
      />
    </form>
  );
}
