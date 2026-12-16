import { useCallback, useEffect, useRef, useState } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import { describeError } from "../../bridge/DesktopBridge";
import type { LibraryItem, NarrativeSummary } from "../../bridge/types";
import { formatLabel, ITEM_TYPE_LABELS } from "../../bridge/types";
import type { AsyncState } from "../../hooks/useAsyncResource";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../../hooks/useItemReanalyze";
import { displayCategory, t as translate, useI18n } from "../../i18n";
import { formatDateTime, formatShortDate } from "../../lib/format";
import { EmptyState } from "../EmptyState";
import { ErrorNotice } from "../ErrorNotice";
import { ReanalyzeButton, ReanalyzeFeedback } from "../ReanalyzeButton";
import {
  filterNarratives,
  narrativePurposeLabel,
  narrativeStatusLabel,
} from "./libraryLabels";

interface NarrativeBrowserProps {
  bridge: DesktopBridge;
  narratives: NarrativeSummary[];
  state: AsyncState;
  error: string | null;
  /** 当前视图关键词；本地过滤标题/用途/摘要。 */
  query: string;
  onRetry: () => void;
  onClearSearch: () => void;
  onOpenItem: (itemId: string) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

type MembersState = "idle" | "loading" | "ready" | "error";

interface MemberEntry {
  id: string;
  item: LibraryItem | null;
}

const USERS_ICON = (
  <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
    <circle cx="9" cy="8" r="3" stroke="currentColor" strokeWidth="1.5" />
    <path
      d="M3.5 19v-1.5A4.5 4.5 0 0 1 8 13h2a4.5 4.5 0 0 1 4.5 4.5V19M15 5.5a3 3 0 0 1 0 5.8M16.5 13a4.5 4.5 0 0 1 4 4.5V19"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
    />
  </svg>
);

const ARROW_ICON = (
  <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
    <path
      d="M5 12h14M14 7l5 5-5 5"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
    />
  </svg>
);

/**
 * 叙事视图：左栏叙事摘要、右栏成员详情。
 *
 * 叙事摘要来自核心的最近 200 条；关键词只做本地标题/用途/摘要过滤。
 * 成员按 `itemIds` 逐个 `getItem` 读取，用请求序号丢弃迟到响应；缺失成员
 * 如实显示为“条目已不可用”，不伪造内容。
 */
export function NarrativeBrowser({
  bridge,
  narratives,
  state,
  error,
  query,
  onRetry,
  onClearSearch,
  onOpenItem,
  onReanalyze,
  reanalyzeStates,
}: NarrativeBrowserProps) {
  const { t, tPlural, locale } = useI18n();
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  const visible = filterNarratives(narratives, query);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected =
    (selectedId
      ? visible.find((narrative) => narrative.id === selectedId)
      : undefined) ??
    visible[0] ??
    null;

  const [members, setMembers] = useState<MemberEntry[]>([]);
  const [membersState, setMembersState] = useState<MembersState>("idle");
  const [membersError, setMembersError] = useState<string | null>(null);
  const membersGuard = useRef(0);

  const loadMembers = useCallback(
    async (narrative: NarrativeSummary | null) => {
      const requestId = membersGuard.current + 1;
      membersGuard.current = requestId;

      if (!narrative) {
        setMembers([]);
        setMembersState("idle");
        setMembersError(null);
        return;
      }
      if (narrative.itemIds.length === 0) {
        setMembers([]);
        setMembersState("ready");
        setMembersError(null);
        return;
      }

      setMembersState("loading");
      setMembersError(null);
      try {
        const loaded = await Promise.all(
          narrative.itemIds.map(async (id) => ({
            id,
            item: await bridge.getItem(id),
          })),
        );
        if (membersGuard.current !== requestId) {
          return;
        }
        setMembers(loaded);
        setMembersState("ready");
      } catch (failure) {
        if (membersGuard.current !== requestId) {
          return;
        }
        setMembers([]);
        setMembersState("error");
        setMembersError(
          describeError(failure, translate("lib.narrative.membersErrorRetry")),
        );
      }
    },
    [bridge],
  );

  // 只按“叙事 id + 成员集合”重新读取，忽略列表刷新带来的数组身份变化。
  const memberKey = selected
    ? `${selected.id}|${selected.itemIds.join(",")}`
    : "";
  useEffect(() => {
    void loadMembers(selected);
  }, [loadMembers, memberKey]);

  // 卸载（切走叙事视图）后不再让迟到的成员响应写回状态。
  useEffect(
    () => () => {
      membersGuard.current += 1;
    },
    [],
  );

  if (state === "loading" && narratives.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section
          className="library-narrative-results"
          aria-label={t("lib.narrative.listAria")}
        >
          <p className="library-panel-state" role="status">
            {t("lib.narrative.loading")}
          </p>
        </section>
        <div className="library-detail-pane library-no-detail">
          {t("lib.narrative.loadingDetail")}
        </div>
      </div>
    );
  }

  if (state === "error" && narratives.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section
          className="library-narrative-results"
          aria-label={t("lib.narrative.listAria")}
        >
          <ErrorNotice
            message={error ?? t("lib.narrative.loadError")}
            onRetry={onRetry}
            retryLabel={t("lib.narrative.retry")}
          />
        </section>
        <div className="library-detail-pane library-no-detail">
          {t("lib.narrative.errorDetail")}
        </div>
      </div>
    );
  }

  if (narratives.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section
          className="library-narrative-results"
          aria-label={t("lib.narrative.listAria")}
        >
          <EmptyState
            title={t("lib.narrative.emptyTitle")}
            description={t("lib.narrative.emptyDesc")}
          />
        </section>
        <div className="library-detail-pane library-no-detail">
          {t("lib.narrative.emptyDetail")}
        </div>
      </div>
    );
  }

  if (visible.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section
          className="library-narrative-results"
          aria-label={t("lib.narrative.listAria")}
        >
          <EmptyState
            title={t("lib.narrative.noMatchTitle")}
            description={t("lib.narrative.noMatchDesc", {
              query: query.trim(),
            })}
            action={{ label: t("lib.search.clear"), onClick: onClearSearch }}
          />
        </section>
        <div className="library-detail-pane library-no-detail">
          {t("lib.narrative.noMatchDetail")}
        </div>
      </div>
    );
  }

  const resolvedMembers = members.filter(
    (member): member is MemberEntry & { item: LibraryItem } =>
      member.item !== null,
  );
  const memberCategories = new Set(
    resolvedMembers
      .map((member) => member.item.category)
      .filter((category): category is string => Boolean(category)),
  );
  const memberTags = resolvedMembers.reduce(
    (total, member) => total + member.item.tags.length,
    0,
  );
  const memberCountLabel =
    membersState === "ready" ? `${resolvedMembers.length}` : "—";

  return (
    <div className="library-narrative-layout">
      <section
        className="library-narrative-results"
        aria-label={t("lib.narrative.listAria")}
      >
        {state === "loading" ? (
          <p className="library-panel-state" role="status">
            {t("lib.narrative.refreshing")}
          </p>
        ) : null}

        {visible.map((narrative) => {
          const isSelected = narrative.id === selected?.id;
          return (
            <button
              key={narrative.id}
              type="button"
              className={`library-narrative-card${isSelected ? " is-selected" : ""}`}
              aria-pressed={isSelected}
              onClick={() => setSelectedId(narrative.id)}
            >
              <span className="library-narrative-card-head">
                <span className="library-purpose-label">
                  {narrativePurposeLabel(narrative.purpose)}
                </span>
                <span
                  className="library-narrative-status"
                  data-status={narrative.status}
                >
                  {narrativeStatusLabel(narrative.status)}
                </span>
              </span>
              <h3>{narrative.title}</h3>
              <p>{narrative.summary || t("lib.narrative.noSummary")}</p>
              <span className="library-narrative-card-footer">
                <span className="library-member-count">
                  {USERS_ICON}
                  {tPlural(
                    "lib.narrative.linkedCount",
                    narrative.itemIds.length,
                  )}
                </span>
                <time dateTime={narrative.updatedAt}>
                  {formatShortDate(narrative.updatedAt)}
                </time>
              </span>
            </button>
          );
        })}
      </section>

      <section
        className="library-detail-pane"
        aria-label={t("lib.narrative.detailAria")}
      >
        {selected ? (
          <article className="library-narrative-detail">
            <div className="library-narrative-topline">
              <span className="library-purpose-label">
                {narrativePurposeLabel(selected.purpose)}
              </span>
              <span
                className="library-narrative-status"
                data-status={selected.status}
              >
                {narrativeStatusLabel(selected.status)}
              </span>
              <time className="library-detail-date" dateTime={selected.updatedAt}>
                {t("lib.updatedAt", {
                  time: formatDateTime(selected.updatedAt),
                })}
              </time>
            </div>

            <h2>{selected.title}</h2>
            <p className="library-narrative-summary">
              {selected.summary || t("lib.narrative.noSummary")}
            </p>

            <div className="library-narrative-insights">
              <div className="library-insight">
                <strong>{selected.itemIds.length}</strong>
                <span>{t("lib.narrative.stat.linked")}</span>
              </div>
              <div className="library-insight">
                <strong>{memberCountLabel}</strong>
                <span>{t("lib.narrative.stat.readable")}</span>
              </div>
              <div className="library-insight">
                <strong>
                  {membersState === "ready" ? memberCategories.size : "—"}
                </strong>
                <span>{t("lib.narrative.stat.categories")}</span>
              </div>
              <div className="library-insight">
                <strong>{membersState === "ready" ? memberTags : "—"}</strong>
                <span>{t("lib.narrative.stat.tags")}</span>
              </div>
            </div>

            <div className="library-members-heading">
              <h3>{t("lib.narrative.membersTitle")}</h3>
              <span>{t("lib.narrative.membersHint")}</span>
            </div>

            {membersState === "loading" ? (
              <p className="library-panel-state" role="status">
                {t("lib.narrative.membersLoading")}
              </p>
            ) : null}

            {membersState === "error" ? (
              <ErrorNotice
                compact
                message={membersError ?? t("lib.narrative.membersError")}
                onRetry={() => void loadMembers(selected)}
                retryLabel={t("lib.narrative.membersRetry")}
              />
            ) : null}

            {membersState === "ready" && members.length === 0 ? (
              <p className="library-panel-state">
                {t("lib.narrative.membersEmpty")}
              </p>
            ) : null}

            {membersState === "ready" && members.length > 0 ? (
              <ul className="library-member-list">
                {members.map((member, index) => {
                  const item = member.item;
                  const memberEntry = item
                    ? reanalyze.getEntry(item.id)
                    : undefined;
                  return (
                    <li key={member.id} className="library-member-item">
                      {item ? (
                        <>
                          <div className="library-member-row">
                            <button
                              type="button"
                              className="library-member-card"
                              onClick={() => onOpenItem(item.id)}
                              aria-label={t("lib.narrative.openMemberAria", {
                                title: item.title,
                              })}
                            >
                              <span className="library-member-index">
                                {String(index + 1).padStart(2, "0")}
                              </span>
                              <span className="library-member-copy">
                                <strong>{item.title}</strong>
                                <span>
                                  {[
                                    item.category
                                      ? displayCategory(item.category, locale)
                                      : null,
                                    formatLabel(item.format),
                                  ]
                                    .filter(Boolean)
                                    .join(" · ") ||
                                    ITEM_TYPE_LABELS[item.primaryType]}
                                </span>
                              </span>
                              {ARROW_ICON}
                            </button>
                            {reanalyze.trigger ? (
                              <ReanalyzeButton
                                itemTitle={item.title}
                                entry={memberEntry}
                                variant="icon"
                                className="library-member-reanalyze-btn"
                                onClick={() => reanalyze.trigger?.(item.id)}
                              />
                            ) : null}
                          </div>
                          <ReanalyzeFeedback entry={memberEntry} showSuccess />
                        </>
                      ) : (
                        <div className="library-member-missing">
                          <strong>
                            {t("lib.narrative.memberMissingTitle")}
                          </strong>
                          <span>{t("lib.narrative.memberMissingDesc")}</span>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            ) : null}

            <p className="library-narrative-note">{t("lib.narrative.note")}</p>
          </article>
        ) : (
          <div className="library-no-detail">
            {t("lib.narrative.selectPrompt")}
          </div>
        )}
      </section>
    </div>
  );
}
