import { useEffect, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { describeError, DesktopBridgeError } from "../bridge/DesktopBridge";
import type {
  BridgeRuntime,
  CloudPolicy,
  ItemRelationSummary,
  LibraryItem,
  NarrativeSummary,
  RevealSecretResult,
  SetItemWatchModeInput,
  UpdateItemInput,
} from "../bridge/types";
import {
  formatLabel,
  ITEM_TYPE_LABELS,
  SAVE_MODE_LABELS,
  SECURITY_LEVEL_LABELS,
  WATCH_MODE_LABELS,
  WATCH_STATUS_LABELS,
} from "../bridge/types";
import { useRequestGuard } from "../hooks/useAsyncResource";
import type {
  ItemReanalyzeEntry,
  ReanalyzeItemAction,
} from "../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../hooks/useItemReanalyze";
import type { DetailState } from "../hooks/useLibrary";
import {
  displayCategory,
  displaySourceLabel,
  displayTag,
  normalizeCategoryInput,
  normalizeTagsInput,
  useI18n,
} from "../i18n";
import type { NoParamMessageKey } from "../i18n";
import { formatDateTime } from "../lib/format";
import { secretErrorText } from "../lib/secretErrors";
import { safeHttpUrl } from "../lib/textLinks";
import { ErrorNotice } from "./ErrorNotice";
import { BrandMark } from "./BrandMark";
import { LinkedWebpagesList } from "./presenters/LinkedWebpagesList";
import { ReanalyzeButton, ReanalyzeFeedback } from "./ReanalyzeButton";

export interface ItemDetailProps {
  item: LibraryItem | null;
  state: DetailState;
  error: string | null;
  onRetry: () => void;
  relations?: ItemRelationSummary[];
  relationsState?: "idle" | "loading" | "ready" | "error";
  relationsError?: string | null;
  onRetryRelations?: () => void;
  onOpenItem?: (itemId: string) => void;
  runtime?: BridgeRuntime;
  onOpenUrl?: (itemId: string, url: string) => void;
  narratives?: NarrativeSummary[];
  narrativesState?: "idle" | "loading" | "ready" | "error";
  narrativesError?: string | null;
  onRetryNarratives?: () => void;
  editable?: boolean;
  onUpdateItem?: (input: UpdateItemInput) => Promise<LibraryItem>;
  onItemUpdated?: (item: LibraryItem) => void;
  /**
   * 本地解密一个条目的密码；缺省不渲染「显示密码」入口。
   *
   * 这是界面里唯一能拿到明文的回调：明文只保存在 `SecretSection` 的组件
   * state，不写 URL / `localStorage` / console，30 秒或切换条目后丢弃。
   */
  onRevealSecret?: (itemId: string) => Promise<RevealSecretResult>;
  /** 单独调整当前外部文件/文件夹条目的变更监控模式。 */
  onSetItemWatchMode?: (input: SetItemWatchModeInput) => Promise<LibraryItem>;
  /** 手动触发当前条目的重新分析。 */
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeEntry?: ItemReanalyzeEntry;
  /** 上层已挂载 `FormatContentViewer` 富文本正文时为 true，避免重复渲染原始正文/网页摘要。 */
  hideRichBody?: boolean;
}

const SOURCE_KIND_KEYS = {
  text: "lib.detail.source.text",
  url: "lib.detail.source.url",
  file: "lib.detail.source.file",
  folder: "lib.detail.source.folder",
} as const satisfies Record<string, NoParamMessageKey>;

/** 明文在详情里最多停留 30 秒；到点、切换条目或关闭详情都立即隐藏。 */
const SECRET_VISIBLE_MS = 30_000;

const CLOUD_POLICY_KEYS: Record<CloudPolicy, NoParamMessageKey> = {
  local_only: "lib.detail.cloud.policy.localOnly",
  cloud_allowed: "lib.detail.cloud.policy.cloudAllowed",
};

/** 标签草稿按空白拆分、去空、区分大小写去重并保留首个拼写。 */
function splitTagDraft(draft: string): string[] {
  const tags: string[] = [];
  const seen = new Set<string>();
  for (const token of draft.split(/\s+/)) {
    if (!token || seen.has(token)) {
      continue;
    }
    seen.add(token);
    tags.push(token);
  }
  return tags;
}

/** 一条关联的展示内容：对端标题、分数、共享分类/标签与语义相似度。 */
function RelationRowContent({ relation }: { relation: ItemRelationSummary }) {
  const { t, locale } = useI18n();
  const extra = [
    relation.sharedCategory
      ? t("lib.detail.relations.sharedCategory", {
          category: displayCategory(relation.sharedCategory, locale),
        })
      : null,
    relation.sharedTags.length > 0
      ? t("lib.detail.relations.sharedTags", {
          tags: relation.sharedTags
            .map((tag) => displayTag(tag, locale))
            .join(t("lib.detail.listSeparator")),
        })
      : null,
    relation.semanticSimilarity !== null
      ? t("lib.detail.relations.semantic", {
          score: relation.semanticSimilarity.toFixed(2),
        })
      : null,
  ].filter((part): part is string => part !== null);

  return (
    <>
      <strong>
        {relation.otherTitle ?? t("lib.detail.relations.deletedItem")}
      </strong>
      <span>
        <b>{relation.score.toFixed(2)}</b>
        {extra.map((part) => ` · ${part}`).join("")}
      </span>
    </>
  );
}

interface RelationsSectionProps {
  relations: ItemRelationSummary[];
  state: "idle" | "loading" | "ready" | "error";
  error: string | null;
  onRetry?: () => void;
  onOpenItem?: (itemId: string) => void;
  runtime?: BridgeRuntime;
  onOpenUrl?: (itemId: string, url: string) => void;
}

/** 关联信息区：只展示核心已算好的关联摘要，不触发重新计算。 */
function RelationsSection({
  relations,
  state,
  error,
  onRetry,
  onOpenItem,
}: RelationsSectionProps) {
  const { t } = useI18n();
  let body: ReactNode = null;
  if (state === "error") {
    body = (
      <ErrorNotice
        compact
        message={error ?? t("lib.detail.relations.error")}
        onRetry={onRetry}
      />
    );
  } else if (state === "loading") {
    body = <p role="status">{t("lib.detail.relations.loading")}</p>;
  } else if (state === "ready") {
    body =
      relations.length === 0 ? (
        <p>{t("lib.detail.relations.empty")}</p>
      ) : (
        <ul>
          {relations.map((relation) => (
            <li key={relation.relationId} className="detail-relation-item">
              {onOpenItem ? (
                <button
                  type="button"
                  onClick={() => onOpenItem(relation.otherItemId)}
                >
                  <RelationRowContent relation={relation} />
                </button>
              ) : (
                <RelationRowContent relation={relation} />
              )}
            </li>
          ))}
        </ul>
      );
  }

  return (
    <section
      className="detail-section detail-relations"
      aria-labelledby="detail-relations-title"
    >
      <h3 id="detail-relations-title">{t("lib.detail.relations.title")}</h3>
      {body}
    </section>
  );
}

interface NarrativesSectionProps {
  narratives: NarrativeSummary[];
  state: "idle" | "loading" | "ready" | "error";
  error: string | null;
  onRetry?: () => void;
}

/** 所属叙事与用途区：只读摘要，不提供成员跳转。 */
function NarrativesSection({
  narratives,
  state,
  error,
  onRetry,
}: NarrativesSectionProps) {
  const { t } = useI18n();
  let body: ReactNode = null;
  if (state === "error") {
    body = (
      <ErrorNotice
        compact
        message={error ?? t("lib.detail.narratives.error")}
        onRetry={onRetry}
      />
    );
  } else if (state === "loading") {
    body = <p role="status">{t("lib.detail.narratives.loading")}</p>;
  } else if (state === "ready") {
    body =
      narratives.length === 0 ? (
        <p>{t("lib.detail.narratives.empty")}</p>
      ) : (
        <ul>
          {narratives.map((narrative) => (
            <li key={narrative.id} className="detail-narrative-item">
              <strong>{narrative.title}</strong>
              {narrative.purpose ? <span>{narrative.purpose}</span> : null}
              <p>{narrative.summary}</p>
            </li>
          ))}
        </ul>
      );
  }

  return (
    <section
      className="detail-section detail-narratives"
      aria-labelledby="detail-narratives-title"
    >
      <h3 id="detail-narratives-title">{t("lib.detail.narratives.title")}</h3>
      {body}
    </section>
  );
}

interface CategoryTagEditorProps {
  item: LibraryItem;
  onUpdateItem: (input: UpdateItemInput) => Promise<LibraryItem>;
  onItemUpdated?: (item: LibraryItem) => void;
  onRevisionConflict: () => void;
}

/**
 * 分类与标签的内联纠错。
 *
 * 只提交 `category` / `tags` 两个字段；成功以 `onUpdateItem` 返回的条目为准
 * （由调用方把写后条目传回），不写本地乐观状态。`revision_conflict` 提示后
 * 交给上层重读详情；其他失败保留草稿并显示真实错误。
 */
function CategoryTagEditor({
  item,
  onUpdateItem,
  onItemUpdated,
  onRevisionConflict,
}: CategoryTagEditorProps) {
  const { t, locale } = useI18n();
  const [editing, setEditing] = useState(false);
  const [categoryDraft, setCategoryDraft] = useState("");
  const [tagsDraft, setTagsDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  // 切换条目时退出编辑态并丢弃草稿，避免把上一条的草稿带到下一条。
  useEffect(() => {
    setEditing(false);
    setCategoryDraft("");
    setTagsDraft("");
    setSaveError(null);
    setSaving(false);
    setSaved(false);
  }, [item.id]);

  const startEditing = () => {
    setCategoryDraft(item.category ? displayCategory(item.category, locale) : "");
    setTagsDraft(item.tags.map((tag) => displayTag(tag, locale)).join(" "));
    setSaveError(null);
    setSaved(false);
    setEditing(true);
  };

  const cancelEditing = () => {
    setEditing(false);
    setSaveError(null);
  };

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (saving) {
      return;
    }
    setSaving(true);
    setSaveError(null);
    setSaved(false);
    try {
      const updated = await onUpdateItem({
        itemId: item.id,
        expectedRevision: item.revision,
        // 空分类交给核心 normalize_category 归一为无分类；内置英文展示名还原为规范存储键。
        category: normalizeCategoryInput(categoryDraft),
        tags: normalizeTagsInput(splitTagDraft(tagsDraft)),
      });
      onItemUpdated?.(updated);
      setEditing(false);
      setSaved(true);
    } catch (failure) {
      if (
        failure instanceof DesktopBridgeError &&
        failure.code === "revision_conflict"
      ) {
        setSaveError(t("lib.detail.revisionConflict"));
        onRevisionConflict();
      } else {
        setSaveError(describeError(failure, t("lib.detail.edit.saveError")));
      }
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="detail-edit">
      {editing ? (
        <form onSubmit={(event) => void submit(event)}>
          <div className="detail-edit-fields">
            <label>
              <span>{t("lib.detail.edit.categoryLabel")}</span>
              <input
                aria-label={t("lib.detail.edit.categoryLabel")}
                value={categoryDraft}
                onChange={(event) => setCategoryDraft(event.target.value)}
                placeholder={t("lib.detail.edit.categoryPlaceholder")}
                disabled={saving}
              />
            </label>
            <label>
              <span>{t("lib.detail.edit.tagsLabel")}</span>
              <input
                aria-label={t("lib.detail.edit.tagsLabel")}
                value={tagsDraft}
                onChange={(event) => setTagsDraft(event.target.value)}
                placeholder={t("lib.detail.edit.tagsPlaceholder")}
                disabled={saving}
              />
            </label>
          </div>
          <div className="detail-edit-actions">
            <button
              type="submit"
              className="primary-button primary-button-small"
              disabled={saving}
              aria-busy={saving}
            >
              {t(saving ? "lib.detail.edit.saving" : "lib.detail.edit.save")}
            </button>
            <button
              type="button"
              className="ghost-button"
              onClick={cancelEditing}
              disabled={saving}
            >
              {t("lib.cancel")}
            </button>
          </div>
        </form>
      ) : (
        <button type="button" className="text-button" onClick={startEditing}>
          {t("lib.detail.edit.button")}
        </button>
      )}

      {saveError ? (
        <p className="detail-edit-error" role="alert">
          {saveError}
        </p>
      ) : null}

      {saved ? (
        <p className="detail-edit-success" role="status">
          {t("lib.detail.edit.saved")}
        </p>
      ) : null}
    </div>
  );
}

interface SecretSectionProps {
  itemId: string;
  onRevealSecret: (itemId: string) => Promise<RevealSecretResult>;
}

/**
 * 密码保险箱区：按需本地解密、显示 / 复制、30 秒自动隐藏。
 *
 * 安全边界：
 * - 明文只存在于本组件 state，不写 URL / `localStorage` / console / DOM 属性，
 *   只出现在「显示密码」之后的那一个文本节点；
 * - 切换条目、关闭详情（卸载）立即丢弃明文并清掉自动隐藏定时器，同时作废
 *   在途解密请求，避免上一条的明文写进新条目的界面；
 * - 复制不可用（浏览器未授权或 WebView 无剪贴板）时给出可见提示，不抛异常。
 */
function SecretSection({ itemId, onRevealSecret }: SecretSectionProps) {
  const { t } = useI18n();
  const [secret, setSecret] = useState<string | null>(null);
  const [revealing, setRevealing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copyStatus, setCopyStatus] = useState<"idle" | "copied" | "unavailable">(
    "idle",
  );
  const guard = useRequestGuard();

  // 切换条目：丢弃明文与错误；卸载时作废在途解密，迟到响应不再写入。
  useEffect(() => {
    setSecret(null);
    setRevealing(false);
    setError(null);
    setCopyStatus("idle");
    return () => {
      guard.invalidate();
    };
  }, [itemId, guard]);

  // 30 秒自动隐藏。明文被替换 / 清空或组件卸载时清掉旧定时器。
  useEffect(() => {
    if (secret === null) {
      return;
    }
    const timer = window.setTimeout(() => {
      setSecret(null);
      setCopyStatus("idle");
    }, SECRET_VISIBLE_MS);
    return () => window.clearTimeout(timer);
  }, [secret]);

  const reveal = async () => {
    if (revealing) {
      return;
    }
    const requestId = guard.next();
    setRevealing(true);
    setError(null);
    setCopyStatus("idle");
    try {
      const result = await onRevealSecret(itemId);
      if (!guard.isCurrent(requestId)) {
        return;
      }
      setSecret(result.secret);
    } catch (failure) {
      if (!guard.isCurrent(requestId)) {
        return;
      }
      setSecret(null);
      setError(secretErrorText(failure));
    } finally {
      if (guard.isCurrent(requestId)) {
        setRevealing(false);
      }
    }
  };

  const hide = () => {
    setSecret(null);
    setCopyStatus("idle");
  };

  const copy = async () => {
    if (secret === null) {
      return;
    }
    const clipboard = navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setCopyStatus("unavailable");
      return;
    }
    try {
      await clipboard.writeText(secret);
      setCopyStatus("copied");
    } catch {
      // 只报「无法复制」，不把明文拼进错误文案。
      setCopyStatus("unavailable");
    }
  };

  return (
    <section
      className="detail-section detail-secret"
      aria-labelledby="detail-secret-title"
    >
      <h3 id="detail-secret-title">{t("lib.detail.secret.title")}</h3>
      {secret === null ? (
        <div className="detail-secret-actions">
          <button
            type="button"
            className="ghost-button"
            data-testid="secret-reveal"
            disabled={revealing}
            aria-busy={revealing}
            onClick={() => void reveal()}
          >
            {t(
              revealing
                ? "lib.detail.secret.revealing"
                : "lib.detail.secret.reveal",
            )}
          </button>
          <span className="detail-secret-hint">
            {t("lib.detail.secret.hint")}
          </span>
        </div>
      ) : (
        <div className="detail-secret-revealed">
          <code className="detail-secret-value" data-testid="secret-plaintext">
            {secret}
          </code>
          <div className="detail-secret-actions">
            <button
              type="button"
              className="ghost-button"
              data-testid="secret-copy"
              onClick={() => void copy()}
            >
              {t("lib.copy")}
            </button>
            <button
              type="button"
              className="text-button"
              data-testid="secret-hide"
              onClick={hide}
            >
              {t("lib.detail.secret.hide")}
            </button>
            <span className="detail-secret-hint">
              {t("lib.detail.secret.autoHide")}
            </span>
          </div>
        </div>
      )}
      {copyStatus === "copied" ? (
        <p className="detail-secret-copy-status" role="status">
          {t("lib.detail.secret.copied")}
        </p>
      ) : null}
      {copyStatus === "unavailable" ? (
        <p className="detail-secret-copy-status field-error" role="alert">
          {t("lib.detail.secret.copyUnavailable")}
        </p>
      ) : null}
      {error ? (
        <p className="detail-secret-error" role="alert">
          {error}
        </p>
      ) : null}
    </section>
  );
}

interface CloudPolicySectionProps {
  item: LibraryItem;
  onUpdateItem?: (input: UpdateItemInput) => Promise<LibraryItem>;
  onItemUpdated?: (item: LibraryItem) => void;
  onRevisionConflict: () => void;
}

/**
 * 云策略展示与切换：本地处理 / 允许云端模型处理。
 *
 * 只提交 `cloudPolicy` 与 `expectedRevision`，成功以核心写后读回的条目为准，
 * 由调用方通过 `onItemUpdated` 回填。`securityLevel === "private"` 时控件禁用
 * 并说明原因（核心也会拒绝 `private + cloud_allowed`）。`revision_conflict`
 * 保留当前选择并提示重试，其余失败回退到原策略并显示真实错误。
 */
function CloudPolicySection({
  item,
  onUpdateItem,
  onItemUpdated,
  onRevisionConflict,
}: CloudPolicySectionProps) {
  const { t } = useI18n();
  const [draft, setDraft] = useState<CloudPolicy>(item.cloudPolicy);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  // 只跟随条目 id：同一条目被重新读取（冲突后重试）时保留用户选择，因此
  // 刻意不依赖 item.cloudPolicy，避免重读覆盖草稿。
  useEffect(() => {
    setDraft(item.cloudPolicy);
    setSaving(false);
    setError(null);
    setSaved(false);
  }, [item.id]);

  const locked = item.securityLevel === "private";

  const changePolicy = async (next: CloudPolicy) => {
    if (saving || locked || !onUpdateItem) {
      return;
    }
    setDraft(next);
    setSaving(true);
    setError(null);
    setSaved(false);
    try {
      const updated = await onUpdateItem({
        itemId: item.id,
        expectedRevision: item.revision,
        cloudPolicy: next,
      });
      setDraft(updated.cloudPolicy);
      onItemUpdated?.(updated);
      setSaved(true);
    } catch (failure) {
      if (
        failure instanceof DesktopBridgeError &&
        failure.code === "revision_conflict"
      ) {
        // 保留用户选择（草稿），由上层重读详情后直接重试。
        setError(t("lib.detail.revisionConflict"));
        onRevisionConflict();
      } else {
        setDraft(item.cloudPolicy);
        setError(describeError(failure, t("lib.detail.cloud.saveError")));
      }
    } finally {
      setSaving(false);
    }
  };

  return (
    <section
      className="detail-section detail-cloud"
      aria-labelledby="detail-cloud-title"
    >
      <h3 id="detail-cloud-title">{t("lib.detail.cloud.title")}</h3>
      <p className="detail-cloud-current">
        {t("lib.detail.cloud.currentPrefix")}
        <strong data-testid="cloud-policy-current">
          {t(CLOUD_POLICY_KEYS[item.cloudPolicy])}
        </strong>
      </p>
      {onUpdateItem ? (
        <label className="detail-cloud-toggle">
          <input
            type="checkbox"
            data-testid="cloud-policy-toggle"
            checked={draft === "cloud_allowed"}
            disabled={locked || saving}
            onChange={(event) =>
              void changePolicy(
                event.target.checked ? "cloud_allowed" : "local_only",
              )
            }
          />
          <span>
            {t(
              item.hasSecret
                ? "lib.detail.cloud.allowDesc"
                : "lib.detail.cloud.allowContent",
            )}
          </span>
        </label>
      ) : null}
      {locked ? (
        <p className="detail-cloud-note">{t("lib.detail.cloud.privateNote")}</p>
      ) : item.hasSecret ? (
        <p className="detail-cloud-note">{t("lib.detail.cloud.secretNote")}</p>
      ) : null}
      {saving ? (
        <p className="detail-cloud-status" role="status">
          {t("lib.detail.cloud.saving")}
        </p>
      ) : null}
      {saved ? (
        <p className="detail-cloud-status" role="status">
          {t("lib.detail.cloud.saved")}
        </p>
      ) : null}
      {error ? (
        <p className="detail-edit-error" role="alert">
          {error}
        </p>
      ) : null}
    </section>
  );
}

const DEFERRED_REASON_KEYS: Record<string, NoParamMessageKey> = {
  power_saver: "lib.detail.watch.deferred.powerSaver",
  battery_heavy: "lib.detail.watch.deferred.batteryHeavy",
};

interface WatchStatusSectionProps {
  item: LibraryItem;
  onSetItemWatchMode?: (input: SetItemWatchModeInput) => Promise<LibraryItem>;
  onItemUpdated?: (item: LibraryItem) => void;
}

/** 外部文件/文件夹监控状态与单条目监控模式覆盖。 */
function WatchStatusSection({
  item,
  onSetItemWatchMode,
  onItemUpdated,
}: WatchStatusSectionProps) {
  const { t } = useI18n();
  const ws = item.watchStatus;
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  useEffect(() => {
    setError(null);
    setSaved(false);
  }, [item.id, ws?.watchMode]);

  if (!ws) {
    return null;
  }

  const statusText = ws.effectiveEnabled
    ? (WATCH_STATUS_LABELS[ws.status] ?? ws.status)
    : t("lib.detail.watch.disabled");
  const deferredReasonKey =
    ws.deferredReason &&
    Object.prototype.hasOwnProperty.call(
      DEFERRED_REASON_KEYS,
      ws.deferredReason,
    )
      ? DEFERRED_REASON_KEYS[ws.deferredReason]
      : undefined;

  const handleModeChange = async (watchMode: string) => {
    if (!onSetItemWatchMode || saving || watchMode === ws.watchMode) {
      return;
    }
    setSaving(true);
    setError(null);
    setSaved(false);
    try {
      const updated = await onSetItemWatchMode({
        itemId: item.id,
        watchMode,
      });
      onItemUpdated?.(updated);
      setSaved(true);
    } catch (failure) {
      setError(describeError(failure, t("lib.detail.watch.saveError")));
    } finally {
      setSaving(false);
    }
  };

  return (
    <section
      className="detail-section detail-watch"
      aria-labelledby="detail-watch-title"
      data-testid="detail-watch-section"
    >
      <div className="detail-watch-header">
        <h3 id="detail-watch-title">{t("lib.detail.watch.title")}</h3>
        <span
          className={`detail-watch-pill${
            ws.effectiveEnabled && (ws.status === "active" || ws.status === "idle")
              ? " is-active"
              : ws.status === "missing" || ws.status === "error"
                ? " is-danger"
                : ""
          }`}
          data-testid="detail-watch-status"
        >
          {statusText}
        </span>
      </div>
      <div className="detail-watch-row">
        <label className="detail-watch-select">
          <span>{t("lib.detail.watch.modeLabel")}</span>
          <select
            data-testid="detail-watch-mode-select"
            value={ws.watchMode}
            disabled={!onSetItemWatchMode || saving}
            onChange={(event) => void handleModeChange(event.target.value)}
          >
            <option value="inherit">{WATCH_MODE_LABELS.inherit}</option>
            <option value="enabled">{WATCH_MODE_LABELS.enabled}</option>
            <option value="disabled">{WATCH_MODE_LABELS.disabled}</option>
          </select>
        </label>
        {ws.lastSyncedAt ? (
          <span className="detail-watch-meta">
            {t("lib.detail.watch.lastSynced", {
              time: formatDateTime(ws.lastSyncedAt),
            })}
          </span>
        ) : null}
      </div>
      {ws.deferredReason ? (
        <p className="detail-cloud-note">
          {deferredReasonKey ? t(deferredReasonKey) : ws.deferredReason}
        </p>
      ) : null}
      {ws.status === "missing" ? (
        <p className="detail-cloud-note">{t("lib.detail.watch.missingNote")}</p>
      ) : null}
      {ws.status === "cloud_placeholder" ? (
        <p className="detail-cloud-note">
          {t("lib.detail.watch.placeholderNote")}
        </p>
      ) : null}
      {saved ? (
        <p className="detail-cloud-status" role="status">
          {t("lib.detail.watch.saved")}
        </p>
      ) : null}
      {error ? (
        <p className="detail-edit-error" role="alert">
          {error}
        </p>
      ) : null}
    </section>
  );
}

export function ItemDetail({
  item,
  state,
  error,
  onRetry,
  relations,
  relationsState = "idle",
  relationsError = null,
  onRetryRelations,
  onOpenItem,
  runtime = "mock",
  onOpenUrl,
  narratives,
  narrativesState = "idle",
  narrativesError = null,
  onRetryNarratives,
  editable = false,
  onUpdateItem,
  onItemUpdated,
  onRevealSecret,
  onSetItemWatchMode,
  onReanalyze,
  reanalyzeEntry,
  hideRichBody = false,
}: ItemDetailProps) {
  const { t, locale } = useI18n();
  const resolvedReanalyze = useResolvedReanalyze(
    onReanalyze,
    item && reanalyzeEntry !== undefined ? { [item.id]: reanalyzeEntry } : undefined,
  );
  const effectiveReanalyzeEntry = item
    ? (reanalyzeEntry ?? resolvedReanalyze.getEntry(item.id))
    : undefined;
  if (state === "idle") {
    return (
      <div className="detail-placeholder">
        <div className="detail-placeholder-mark" aria-hidden="true">
          <BrandMark size={58} />
        </div>
        <h2>{t("lib.detail.idleTitle")}</h2>
        <p>{t("lib.detail.idleDesc")}</p>
      </div>
    );
  }

  if (state === "loading") {
    return (
      <div className="detail-loading" role="status" aria-live="polite">
        <span className="sr-only">{t("lib.detail.loading")}</span>
        <span className="skeleton-line skeleton-line-short" aria-hidden="true" />
        <span
          className="skeleton-line skeleton-line-title"
          aria-hidden="true"
        />
        <span className="skeleton-line" aria-hidden="true" />
        <span className="skeleton-line" aria-hidden="true" />
        <span
          className="skeleton-line skeleton-line-medium"
          aria-hidden="true"
        />
      </div>
    );
  }

  if (state === "error" || !item) {
    return (
      <div className="detail-state">
        <ErrorNotice
          message={error ?? t("lib.detail.loadError")}
          onRetry={onRetry}
        />
      </div>
    );
  }

  const detailFormat = formatLabel(item.format);
  const isFolder =
    item.primaryType === "folder" ||
    item.format === "folder" ||
    item.source.kind === "folder";
  const isWebpageItem =
    !item.hasSecret &&
    (item.primaryType === "webpage" ||
      (item.primaryType !== "image" && item.source.kind === "url"));

  return (
    <article
      className="item-detail"
      aria-labelledby="detail-title"
      data-testid="item-detail"
    >
      <div className="detail-topline">
        <span className={`type-badge type-${item.primaryType}`}>
          {ITEM_TYPE_LABELS[item.primaryType]}
        </span>
        <span className="detail-revision">
          {t("lib.detail.revision", { revision: item.revision })}
        </span>
        {resolvedReanalyze.trigger ? (
          <ReanalyzeButton
            itemTitle={item.title}
            entry={effectiveReanalyzeEntry}
            variant="pill"
            className="detail-reanalyze-btn"
            onClick={() => resolvedReanalyze.trigger?.(item.id)}
          />
        ) : null}
      </div>
      <ReanalyzeFeedback entry={effectiveReanalyzeEntry} />

      <h2 id="detail-title">{item.title}</h2>

      <div className="detail-meta">
        <span>
          {t("lib.updatedAt", { time: formatDateTime(item.updatedAt) })}
        </span>
        {item.category ? (
          <span>{displayCategory(item.category, locale)}</span>
        ) : null}
        {detailFormat ? (
          <span className="detail-format">{detailFormat}</span>
        ) : null}
        <span>{SAVE_MODE_LABELS[item.saveMode]}</span>
        {item.securityLevel !== "normal" ? (
          <span className="detail-security">
            {SECURITY_LEVEL_LABELS[item.securityLevel]}
          </span>
        ) : null}
        {item.watchStatus ? (
          <span className="detail-watch-meta-badge">
            {item.watchStatus.effectiveEnabled
              ? (WATCH_STATUS_LABELS[item.watchStatus.status] ??
                item.watchStatus.status)
              : t("lib.detail.watch.badgeDisabled")}
          </span>
        ) : null}
      </div>

      {item.tags.length > 0 ? (
        <ul className="tag-list" aria-label={t("lib.detail.tagsAria")}>
          {item.tags.map((tag) => (
            <li key={tag}>#{displayTag(tag, locale)}</li>
          ))}
        </ul>
      ) : null}

      {editable && onUpdateItem ? (
        <CategoryTagEditor
          item={item}
          onUpdateItem={onUpdateItem}
          onItemUpdated={onItemUpdated}
          onRevisionConflict={onRetry}
        />
      ) : null}

      <CloudPolicySection
        item={item}
        onUpdateItem={editable ? onUpdateItem : undefined}
        onItemUpdated={onItemUpdated}
        onRevisionConflict={onRetry}
      />

      {item.watchStatus ? (
        <WatchStatusSection
          item={item}
          onSetItemWatchMode={editable ? onSetItemWatchMode : undefined}
          onItemUpdated={onItemUpdated}
        />
      ) : null}

      {!isFolder && !(hideRichBody && isWebpageItem) && item.summary?.trim() ? (
        <section
          className="detail-summary-card"
          aria-label={t("lib.detail.summaryAria")}
        >
          <span className="detail-summary-label">
            {t("lib.detail.summaryLabel")}
          </span>
          <p>{item.summary.trim()}</p>
        </section>
      ) : null}

      {isFolder ? (
        <details className="folder-raw-index">
          <summary>{t("lib.detail.folderIndexToggle")}</summary>
          <div className="detail-content">
            {item.content || t("lib.detail.folderIndexEmpty")}
          </div>
        </details>
      ) : hideRichBody ? null : (
        <div className="detail-content">
          {item.content || t("lib.detail.contentEmpty")}
        </div>
      )}

      {item.hasSecret && onRevealSecret ? (
        <SecretSection itemId={item.id} onRevealSecret={onRevealSecret} />
      ) : null}

      {!item.hasSecret &&
      item.linkedWebpages &&
      item.linkedWebpages.length > 0 ? (
        <section
          className="detail-section detail-linked-webpages"
          aria-labelledby="detail-linked-webpages"
        >
          <h3 id="detail-linked-webpages">
            {t("lib.detail.linkedWebpagesTitle")}
          </h3>
          <LinkedWebpagesList
            links={item.linkedWebpages}
            runtime={runtime}
            variant="detail"
            onOpenItem={onOpenItem}
            onOpenUrl={onOpenUrl}
          />
        </section>
      ) : null}

      <section className="detail-section" aria-labelledby="detail-source">
        <h3 id="detail-source">{t("lib.detail.source.title")}</h3>
        <dl className="source-grid">
          <div>
            <dt>{t("lib.detail.source.method")}</dt>
            <dd>{t(SOURCE_KIND_KEYS[item.source.kind])}</dd>
          </div>
          <div>
            <dt>{t("lib.detail.source.label")}</dt>
            <dd>{displaySourceLabel(item.source, locale)}</dd>
          </div>
          {item.source.kind === "url" && item.source.location ? (
            <div className="source-location">
              <dt>{t("lib.detail.source.address")}</dt>
              <dd className="detail-source-url-row">
                <code title={item.source.location}>{item.source.location}</code>
                {(() => {
                  const safeSourceUrl = !item.hasSecret
                    ? safeHttpUrl(item.source.location)
                    : null;
                  if (!safeSourceUrl) {
                    return null;
                  }
                  return onOpenUrl ? (
                    <button
                      type="button"
                      className="detail-source-jump"
                      aria-label={t("lib.detail.openInBrowserAria", {
                        title: item.title,
                      })}
                      onClick={() => onOpenUrl(item.id, safeSourceUrl)}
                    >
                      {t("lib.detail.openInBrowser")}
                    </button>
                  ) : (
                    <a
                      href={safeSourceUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="detail-source-jump"
                      aria-label={t("lib.detail.openInBrowserAria", {
                        title: item.title,
                      })}
                    >
                      {t("lib.detail.openInBrowser")}
                    </a>
                  );
                })()}
              </dd>
            </div>
          ) : null}
          {(item.source.kind === "file" || item.source.kind === "folder") &&
          item.source.location ? (
            <div className="source-location source-path">
              <dt>{t("lib.detail.source.localPath")}</dt>
              <dd>
                <details open={item.source.kind === "folder"}>
                  <summary>{t("lib.detail.source.showLocalPath")}</summary>
                  <code title={item.source.location}>
                    {item.source.location}
                  </code>
                </details>
              </dd>
            </div>
          ) : null}
        </dl>
      </section>

      {relations !== undefined ? (
        <RelationsSection
          relations={relations}
          state={relationsState}
          error={relationsError}
          onRetry={onRetryRelations}
          onOpenItem={onOpenItem}
        />
      ) : null}

      {narratives !== undefined ? (
        <NarrativesSection
          narratives={narratives}
          state={narrativesState}
          error={narrativesError}
          onRetry={onRetryNarratives}
        />
      ) : null}

      <footer className="detail-footer">
        <span>
          {t("lib.detail.itemIdPrefix")}
          <code>{item.id}</code>
        </span>
        <span>
          {t("lib.detail.createdAt", {
            time: formatDateTime(item.createdAt),
          })}
        </span>
      </footer>
    </article>
  );
}
