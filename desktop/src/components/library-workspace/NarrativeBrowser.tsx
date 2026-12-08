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
        setMembersError(describeError(failure, "无法读取叙事成员，请稍后重试。"));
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
        <section className="library-narrative-results" aria-label="叙事列表">
          <p className="library-panel-state" role="status">
            正在读取叙事…
          </p>
        </section>
        <div className="library-detail-pane library-no-detail">
          正在读取本地叙事…
        </div>
      </div>
    );
  }

  if (state === "error" && narratives.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section className="library-narrative-results" aria-label="叙事列表">
          <ErrorNotice
            message={error ?? "无法读取叙事，请稍后重试。"}
            onRetry={onRetry}
            retryLabel="重试叙事"
          />
        </section>
        <div className="library-detail-pane library-no-detail">
          叙事读取失败，重试后可继续浏览。
        </div>
      </div>
    );
  }

  if (narratives.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section className="library-narrative-results" aria-label="叙事列表">
          <EmptyState
            title="还没有叙事"
            description="叙事由流水线生成：先在设置里允许云端、配置可用的流水线模型，再重跑解析流水线。"
          />
        </section>
        <div className="library-detail-pane library-no-detail">
          生成第一条叙事后，这里会显示成员与上下文。
        </div>
      </div>
    );
  }

  if (visible.length === 0) {
    return (
      <div className="library-narrative-layout">
        <section className="library-narrative-results" aria-label="叙事列表">
          <EmptyState
            title="没有找到匹配的叙事"
            description={`没有找到包含“${query.trim()}”的叙事，换个关键词试试。`}
            action={{ label: "清除搜索", onClick: onClearSearch }}
          />
        </section>
        <div className="library-detail-pane library-no-detail">
          清除搜索后继续浏览本地叙事。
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
      <section className="library-narrative-results" aria-label="叙事列表">
        {state === "loading" ? (
          <p className="library-panel-state" role="status">
            正在刷新叙事…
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
              <p>{narrative.summary || "（无摘要）"}</p>
              <span className="library-narrative-card-footer">
                <span className="library-member-count">
                  {USERS_ICON}
                  {narrative.itemIds.length} 个关联条目
                </span>
                <time dateTime={narrative.updatedAt}>
                  {formatShortDate(narrative.updatedAt)}
                </time>
              </span>
            </button>
          );
        })}
      </section>

      <section className="library-detail-pane" aria-label="叙事详情">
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
                更新于 {formatDateTime(selected.updatedAt)}
              </time>
            </div>

            <h2>{selected.title}</h2>
            <p className="library-narrative-summary">
              {selected.summary || "（无摘要）"}
            </p>

            <div className="library-narrative-insights">
              <div className="library-insight">
                <strong>{selected.itemIds.length}</strong>
                <span>关联条目</span>
              </div>
              <div className="library-insight">
                <strong>{memberCountLabel}</strong>
                <span>可读成员</span>
              </div>
              <div className="library-insight">
                <strong>
                  {membersState === "ready" ? memberCategories.size : "—"}
                </strong>
                <span>跨越分类</span>
              </div>
              <div className="library-insight">
                <strong>{membersState === "ready" ? memberTags : "—"}</strong>
                <span>相关标签</span>
              </div>
            </div>

            <div className="library-members-heading">
              <h3>叙事成员</h3>
              <span>点击成员回到原始条目</span>
            </div>

            {membersState === "loading" ? (
              <p className="library-panel-state" role="status">
                正在读取叙事成员…
              </p>
            ) : null}

            {membersState === "error" ? (
              <ErrorNotice
                compact
                message={membersError ?? "无法读取叙事成员。"}
                onRetry={() => void loadMembers(selected)}
                retryLabel="重试成员"
              />
            ) : null}

            {membersState === "ready" && members.length === 0 ? (
              <p className="library-panel-state">
                这条叙事还没有成员：流水线重建后成员会出现在这里。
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
                              aria-label={`打开成员条目：${item.title}`}
                            >
                              <span className="library-member-index">
                                {String(index + 1).padStart(2, "0")}
                              </span>
                              <span className="library-member-copy">
                                <strong>{item.title}</strong>
                                <span>
                                  {[item.category, formatLabel(item.format)]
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
                          <strong>条目已不可用</strong>
                          <span>
                            成员可能已被删除；重跑流水线后会重新计算叙事成员。
                          </span>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            ) : null}

            <p className="library-narrative-note">
              叙事用于呈现条目之间的动态联系，不替代原始内容。成员与摘要只从本地核心读取。
            </p>
          </article>
        ) : (
          <div className="library-no-detail">
            选择一条叙事，查看系统发现的上下文与关联条目。
          </div>
        )}
      </section>
    </div>
  );
}
