import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import type { StorageSettings } from "../../bridge/types";
import type { ProviderStorageState } from "../../hooks/useProviderStorageSettings";
import { t as translate, useI18n } from "../../i18n";
import type { NoParamMessageKey } from "../../i18n";
import { ErrorNotice } from "../ErrorNotice";
import { SettingsActions } from "./SettingsActions";

const SOURCE_LABEL_KEYS: Record<StorageSettings["source"], NoParamMessageKey> = {
  explicit: "settings.storage.source.explicit",
  environment: "settings.storage.source.environment",
  settings: "settings.storage.source.settings",
  default: "settings.storage.source.default",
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
  const { t } = useI18n();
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
      setStorageValidation(translate("settings.storage.validationRequired"));
      return;
    }
    setStorageValidation(null);
    try {
      await onSave(nextDataDir);
      setBaselineDir(nextDataDir);
      onNotice(
        mock
          ? translate("settings.storage.savedMockNotice")
          : translate("settings.storage.savedNotice"),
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
          <h3>{t("settings.storage.title")}</h3>
          <p>{t("settings.storage.subtitle")}</p>
        </div>
        {storage?.restartRequired ? (
          <span className="availability-badge is-restart">
            {t("settings.storage.restartRequired")}
          </span>
        ) : null}
      </div>

      {providerState === "loading" ? (
        <p className="settings-loading" role="status">
          {t("settings.storage.loading")}
        </p>
      ) : null}
      {providerError ? (
        <ErrorNotice compact message={providerError} onRetry={onRefresh} />
      ) : null}

      {storage ? (
        <>
          <dl className="storage-summary">
            <div>
              <dt>{t("settings.storage.currentDir")}</dt>
              <dd>
                <code>{storage.dataDir}</code>
              </dd>
            </div>
            <div>
              <dt>{t("settings.storage.defaultDir")}</dt>
              <dd>
                <code>{storage.defaultDataDir}</code>
              </dd>
            </div>
            <div>
              <dt>{t("settings.storage.configuredDir")}</dt>
              <dd>
                <code>{storage.configuredDataDir}</code>
              </dd>
            </div>
            <div>
              <dt>{t("settings.storage.sourceLabel")}</dt>
              <dd>{t(SOURCE_LABEL_KEYS[storage.source])}</dd>
            </div>
          </dl>

          {storageLocked ? (
            <div className="storage-lock-note" role="note">
              <strong>{t("settings.storage.lockedTitle")}</strong>
              <p>
                {storage.source === "explicit"
                  ? t("settings.storage.lockedExplicit")
                  : t("settings.storage.lockedEnv")}
              </p>
            </div>
          ) : null}

          <label className="settings-field settings-field-wide storage-path-field">
            <span>{t("settings.storage.newDirLabel")}</span>
            <input
              aria-label={t("settings.storage.newDirLabel")}
              value={storageDraft}
              disabled={storageLocked || saving}
              onChange={(event) => {
                setStorageDraft(event.target.value);
                onNotice(null);
                setStorageValidation(null);
              }}
            />
          </label>
          <p className="settings-hint">{t("settings.storage.hint")}</p>
          {storageValidation ? (
            <p className="field-error" role="alert">
              {storageValidation}
            </p>
          ) : null}
        </>
      ) : (
        <p className="settings-hint">{t("settings.storage.notLoaded")}</p>
      )}

      {notice ? (
        <p className="settings-saved" role="status">
          {notice}
        </p>
      ) : null}
      <SettingsActions
        saving={saving}
        refreshLabel={t("settings.storage.reload")}
        submitLabel={
          embedded
            ? t("settings.storage.saveEmbedded")
            : t("settings.actions.save")
        }
        showCancel={!embedded}
        disabled={storageLocked || !storage || !dirty}
        onRefresh={onRefresh}
        onClose={onClose}
      />
    </form>
  );
}
