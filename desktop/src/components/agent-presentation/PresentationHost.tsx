import type { BridgeRuntime } from "../../bridge/types";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../../hooks/useItemReanalyze";
import { displayCategory, displayTag, useI18n } from "../../i18n";
import {
  buildAssetPreviewUrl,
  buildSnapshotPreviewUrl,
} from "../../lib/assetUrl";
import type {
  AgentPresentation,
  LayoutHint,
  PresentationItemRef,
  PresentationRelation,
  PresentationSection,
  VerifiedFolderEntry,
  VerifiedItemSummary,
} from "../../lib/presentationTypes";
import { parseAgentPresentation } from "../../lib/presentationTypes";
import { ReanalyzeButton, ReanalyzeFeedback } from "../ReanalyzeButton";
import { LinkedWebpagesList } from "../presenters/LinkedWebpagesList";
import {
  getPresenterMeta,
  PresenterIcon,
  resolvePresenterKind,
} from "../presenters/formatRegistry";

type TranslateFn = ReturnType<typeof useI18n>["t"];
type TranslatePluralFn = ReturnType<typeof useI18n>["tPlural"];

export type PresentationSurface = "main" | "quick-search";
export type ResolvedSectionMode =
  | "summary"
  | "highlights"
  | "cards"
  | "text"
  | "compact"
  | "media"
  | "compare"
  | "timeline"
  | "relations";

export interface PresentationHostProps {
  raw: Record<string, unknown> | undefined;
  runtime: BridgeRuntime;
  surface?: PresentationSurface;
  onOpenItem: (itemId: string) => void;
  onOpenUrl?: (itemId: string) => void;
  onRunFollowup: (query: string) => void;
  onFillSearch?: (query: string) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

function itemHasVisualPreview(resolved: VerifiedItemSummary): boolean {
  if (resolved.hasSecret) {
    return false;
  }
  const kind = resolvePresenterKind({
    hasSecret: resolved.hasSecret,
    format: resolved.format,
    primaryType: resolved.primaryType,
    sourceKind: resolved.sourceKind,
    previewKind: resolved.assetPreview?.previewKind,
  });
  return Boolean(
    (kind === "image" && resolved.assetPreview?.assetId) ||
      resolved.snapshotPreview?.snapshotId,
  );
}

/**
 * 由应用端依据展示表面、条目介质和数量决定具体视觉呈现模式，
 * 使 Agent 只需提供语义与轻量提示，无需硬编码像素级排版。
 */
export function resolveSectionRenderMode(
  section: PresentationSection,
  surface: PresentationSurface = "main",
  layoutHint: LayoutHint = "auto",
): ResolvedSectionMode {
  switch (section.kind) {
    case "summary":
      return "summary";
    case "highlights":
      return "highlights";
    case "compare":
      return section.compareFields.length > 0 && section.items.length > 0
        ? "compare"
        : surface === "quick-search"
          ? "compact"
          : "cards";
    case "timeline":
      return section.events.length > 0 ? "timeline" : "summary";
    case "relations":
      return section.relations.length > 0 ? "relations" : "summary";
    default:
      break;
  }

  if (surface === "quick-search") {
    return section.displayHint === "text" || section.kind === "text_list"
      ? "text"
      : "compact";
  }

  const allHaveVisual =
    section.items.length > 0 &&
    section.items.every((entry) => itemHasVisualPreview(entry.resolved));
  const anyHasVisual = section.items.some((entry) =>
    itemHasVisualPreview(entry.resolved),
  );

  if (section.displayHint === "media" || section.kind === "media") {
    return anyHasVisual ? "media" : "cards";
  }
  if (section.displayHint === "text" || section.kind === "text_list") {
    return "text";
  }
  if (section.displayHint === "compact") {
    return "compact";
  }
  if (section.displayHint === "card") {
    return "cards";
  }

  if (layoutHint === "media" && anyHasVisual) {
    return "media";
  }
  if (layoutHint === "text") {
    return "text";
  }
  if (layoutHint === "cards") {
    return "cards";
  }

  if (allHaveVisual) {
    return "media";
  }
  if (section.items.length >= 4 && !anyHasVisual) {
    return "text";
  }
  return "cards";
}

function formatCompactBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

function safeHttpUrl(url?: string | null): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.toString();
    }
  } catch {
    return null;
  }
  return null;
}

function safeHost(url?: string | null): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.hostname;
    }
  } catch {
    return null;
  }
  return null;
}

function resolveThumbUrl(
  runtime: BridgeRuntime,
  resolved: VerifiedItemSummary,
): string | null {
  const kind = resolvePresenterKind({
    hasSecret: resolved.hasSecret,
    format: resolved.format,
    primaryType: resolved.primaryType,
    sourceKind: resolved.sourceKind,
    previewKind: resolved.assetPreview?.previewKind,
  });
  if (
    (kind === "image" ||
      (kind === "webpage" && resolved.assetPreview?.previewKind === "image")) &&
    resolved.assetPreview?.assetId
  ) {
    return buildAssetPreviewUrl(
      runtime,
      resolved.itemId,
      resolved.assetPreview.assetId,
      { thumb: true, label: resolved.title },
    );
  }
  if (resolved.snapshotPreview?.snapshotId) {
    return buildSnapshotPreviewUrl(
      runtime,
      resolved.itemId,
      resolved.snapshotPreview.snapshotId,
      { thumb: true, label: resolved.title },
    );
  }
  return null;
}

function RelationGraph({
  title,
  relations,
  itemsById,
  onOpenItem,
}: {
  title?: string;
  relations: PresentationRelation[];
  itemsById: Record<string, VerifiedItemSummary>;
  onOpenItem: (itemId: string) => void;
}) {
  const { t } = useI18n();
  const nodeIds: string[] = [];
  const seen = new Set<string>();
  for (const rel of relations) {
    if (!seen.has(rel.fromItemId)) {
      seen.add(rel.fromItemId);
      nodeIds.push(rel.fromItemId);
    }
    if (!seen.has(rel.toItemId)) {
      seen.add(rel.toItemId);
      nodeIds.push(rel.toItemId);
    }
  }
  const width = 620;
  const height = Math.max(220, Math.min(340, 150 + nodeIds.length * 16));
  const cx = width / 2;
  const cy = height / 2;
  const rx = Math.min(220, width * 0.36);
  const ry = Math.min(115, height * 0.36);

  const positions = new Map<string, { x: number; y: number }>();
  nodeIds.forEach((id, index) => {
    if (nodeIds.length === 1) {
      positions.set(id, { x: cx, y: cy });
      return;
    }
    const angle = (index / nodeIds.length) * Math.PI * 2 - Math.PI / 2;
    positions.set(id, {
      x: cx + rx * Math.cos(angle),
      y: cy + ry * Math.sin(angle),
    });
  });

  return (
    <div className="pres-relation-map">
      {title ? <h4 className="pres-block-heading">{title}</h4> : null}
      <svg
        className="pres-relation-svg"
        viewBox={`0 0 ${width} ${height}`}
        role="img"
        aria-label={title ?? t("agent.presentation.relationGraphAriaLabel")}
      >
        {relations.map((rel, idx) => {
          const from = positions.get(rel.fromItemId);
          const to = positions.get(rel.toItemId);
          if (!from || !to) return null;
          const midX = (from.x + to.x) / 2;
          const midY = (from.y + to.y) / 2;
          const label = rel.kind ?? rel.note;
          return (
            <g key={`${rel.fromItemId}-${rel.toItemId}-${idx}`}>
              <line
                x1={from.x}
                y1={from.y}
                x2={to.x}
                y2={to.y}
                className="pres-edge-line"
              />
              {label ? (
                <text
                  x={midX}
                  y={midY - 4}
                  textAnchor="middle"
                  className="pres-edge-label"
                >
                  {label}
                </text>
              ) : null}
            </g>
          );
        })}

        {nodeIds.map((id) => {
          const pos = positions.get(id);
          if (!pos) return null;
          const label = itemsById[id]?.title ?? id;
          return (
            <g
              key={id}
              className="pres-node is-clickable"
              onClick={() => onOpenItem(id)}
            >
              <rect
                x={pos.x - 66}
                y={pos.y - 18}
                width={132}
                height={36}
                rx={10}
                className="pres-node-box"
              />
              <text
                x={pos.x}
                y={pos.y + 4}
                textAnchor="middle"
                className="pres-node-label"
              >
                {label.length > 14 ? `${label.slice(0, 13)}…` : label}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
}

function FolderChildrenStrip({
  entryIds,
  parentItemId,
  folderEntriesById,
  onOpenItem,
}: {
  entryIds: string[];
  parentItemId: string;
  folderEntriesById: Record<string, VerifiedFolderEntry>;
  onOpenItem: (itemId: string) => void;
}) {
  const { t } = useI18n();
  const entries = entryIds
    .map((id) => folderEntriesById[id])
    .filter((entry): entry is VerifiedFolderEntry => Boolean(entry));
  if (entries.length === 0) {
    return null;
  }
  return (
    <div
      className="pres-folder-children"
      aria-label={t("agent.presentation.folderChildrenAriaLabel")}
    >
      {entries.map((entry) => (
        <button
          key={entry.entryId}
          type="button"
          className="pres-folder-chip"
          title={entry.excerpt ?? entry.path}
          onClick={() => onOpenItem(parentItemId)}
        >
          <span className="pres-folder-chip-kind">{entry.kind}</span>
          <span className="pres-folder-chip-path">{entry.path}</span>
        </button>
      ))}
    </div>
  );
}

function renderItemCard(
  entry: PresentationItemRef,
  presentation: AgentPresentation,
  compact: boolean,
  props: {
    runtime: BridgeRuntime;
    t: TranslateFn;
    tPlural: TranslatePluralFn;
    onOpenItem: (itemId: string) => void;
    onOpenUrl?: (itemId: string) => void;
    triggerReanalyze?: (itemId: string) => void;
    getReanalyzeEntry: (
      itemId: string,
    ) => ReturnType<ReturnType<typeof useResolvedReanalyze>["getEntry"]>;
  },
) {
  const resolved = entry.resolved;
  const kind = resolvePresenterKind({
    hasSecret: resolved.hasSecret,
    format: resolved.format,
    primaryType: resolved.primaryType,
    sourceKind: resolved.sourceKind,
    previewKind: resolved.assetPreview?.previewKind,
  });
  const meta = getPresenterMeta(kind, resolved.format);
  const thumbUrl = compact ? null : resolveThumbUrl(props.runtime, resolved);
  const cardReanalyzeEntry = props.getReanalyzeEntry(entry.itemId);
  const primaryHighlight = entry.highlights[0];
  const folder = resolved.folderSummary;
  const safeUrl = kind === "webpage" ? safeHttpUrl(resolved.sourceUrl) : null;
  const hostLabel = resolved.sourceLocation ?? safeHost(safeUrl);

  return (
    <article
      key={entry.itemId}
      className={`pres-item-card ${meta.accentClass}${compact ? " is-compact" : ""}`}
    >
      <button
        type="button"
        className="pres-item-card-open"
        onClick={() => props.onOpenItem(entry.itemId)}
      >
        {thumbUrl ? (
          <div className="pres-card-thumb">
            <img src={thumbUrl} alt={resolved.title} loading="lazy" />
          </div>
        ) : null}
        <div className="pres-card-body">
          <div className="pres-card-top">
            <span className={`hit-format-badge ${meta.accentClass}`}>
              <PresenterIcon meta={meta} />
              {meta.badge}
            </span>
            {hostLabel ? (
              <span className="pres-source-label" title={safeUrl ?? undefined}>
                {hostLabel}
              </span>
            ) : null}
          </div>
          <strong className="pres-card-title">{resolved.title}</strong>
          {entry.reason ? (
            <p className="pres-card-reason">{entry.reason}</p>
          ) : null}
          {resolved.hasSecret ? (
            <p className="pres-card-secret">
              {props.t("agent.presentation.secretHint")}
            </p>
          ) : primaryHighlight ? (
            <p className="pres-card-highlight">{primaryHighlight}</p>
          ) : folder ? (
            <p className="pres-folder-meta">
              {props.t("agent.presentation.folderMeta", {
                files: props.tPlural(
                  "agent.presentation.fileCount",
                  folder.totalFiles,
                ),
                dirs: props.tPlural(
                  "agent.presentation.dirCount",
                  folder.totalDirs,
                ),
              })}
              {folder.totalBytes > 0
                ? ` · ${formatCompactBytes(folder.totalBytes)}`
                : ""}
            </p>
          ) : null}
          {!compact && (resolved.category || resolved.tags.length > 0) ? (
            <div className="pres-card-tags">
              {resolved.category ? (
                <span className="pres-tag is-cat">
                  {displayCategory(resolved.category)}
                </span>
              ) : null}
              {resolved.tags.slice(0, 3).map((tag) => (
                <span key={tag} className="pres-tag">
                  #{displayTag(tag)}
                </span>
              ))}
            </div>
          ) : null}
        </div>
      </button>

      {!resolved.hasSecret &&
      resolved.linkedWebpages &&
      resolved.linkedWebpages.length > 0 ? (
        <LinkedWebpagesList
          links={resolved.linkedWebpages}
          runtime={props.runtime}
          variant="compact"
          onOpenItem={props.onOpenItem}
          onOpenUrl={
            props.onOpenUrl
              ? (itemId) => props.onOpenUrl?.(itemId)
              : undefined
          }
        />
      ) : null}

      {entry.folderEntryIds.length > 0 ? (
        <FolderChildrenStrip
          entryIds={entry.folderEntryIds}
          parentItemId={entry.itemId}
          folderEntriesById={presentation.folderEntriesById}
          onOpenItem={props.onOpenItem}
        />
      ) : null}

      {safeUrl || (!compact && props.triggerReanalyze) ? (
        <div className="pres-card-actions">
          {safeUrl ? (
            props.onOpenUrl ? (
              <button
                type="button"
                className="hit-jump-btn pres-jump-btn"
                aria-label={props.t("agent.presentation.openWebpageAriaLabel", {
                  title: resolved.title,
                })}
                onClick={() => props.onOpenUrl?.(entry.itemId)}
              >
                {props.t("agent.presentation.openWebpage")}
              </button>
            ) : (
              <a
                href={safeUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="hit-jump-btn pres-jump-btn"
                aria-label={props.t("agent.presentation.openWebpageAriaLabel", {
                  title: resolved.title,
                })}
              >
                {props.t("agent.presentation.openWebpage")}
              </a>
            )
          ) : null}
          {!compact && props.triggerReanalyze ? (
            <ReanalyzeButton
              itemTitle={resolved.title}
              entry={cardReanalyzeEntry}
              variant="pill"
              className="hit-reanalyze-btn"
              onClick={() => props.triggerReanalyze?.(entry.itemId)}
            />
          ) : null}
        </div>
      ) : null}
      <ReanalyzeFeedback entry={cardReanalyzeEntry} />
    </article>
  );
}

function renderSection(
  section: PresentationSection,
  presentation: AgentPresentation,
  surface: PresentationSurface,
  props: {
    runtime: BridgeRuntime;
    t: TranslateFn;
    tPlural: TranslatePluralFn;
    onOpenItem: (itemId: string) => void;
    onOpenUrl?: (itemId: string) => void;
    onRunFollowup: (query: string) => void;
    triggerReanalyze?: (itemId: string) => void;
    getReanalyzeEntry: (
      itemId: string,
    ) => ReturnType<ReturnType<typeof useResolvedReanalyze>["getEntry"]>;
  },
) {
  const mode = resolveSectionRenderMode(
    section,
    surface,
    presentation.layoutHint,
  );

  switch (mode) {
    case "summary":
      return (
        <section key={section.id} className="pres-block pres-callout is-insight">
          {section.title ? <h4>{section.title}</h4> : null}
          {section.body ? <p>{section.body}</p> : null}
          {section.bullets.length > 0 ? (
            <ul className="pres-bullet-list">
              {section.bullets.map((bullet, idx) => (
                <li key={idx}>{bullet}</li>
              ))}
            </ul>
          ) : null}
          {section.items.length > 0 ? (
            <div className="pres-chip-row">
              {section.items.map((item) => (
                <button
                  key={item.itemId}
                  type="button"
                  className="pres-item-pill"
                  onClick={() => props.onOpenItem(item.itemId)}
                >
                  {item.resolved.title}
                </button>
              ))}
            </div>
          ) : null}
        </section>
      );

    case "highlights":
      return (
        <section key={section.id} className="pres-block pres-metrics">
          {section.bullets.map((bullet, idx) => {
            const sepIndex = bullet.indexOf("：");
            if (sepIndex > 0 && sepIndex < bullet.length - 1) {
              return (
                <div key={idx} className="pres-metric-card">
                  <span className="pres-metric-label">
                    {bullet.slice(0, sepIndex)}
                  </span>
                  <strong className="pres-metric-value">
                    {bullet.slice(sepIndex + 1)}
                  </strong>
                </div>
              );
            }
            return (
              <div key={idx} className="pres-metric-card">
                <strong className="pres-metric-value">{bullet}</strong>
              </div>
            );
          })}
        </section>
      );

    case "text":
      return (
        <section key={section.id} className="pres-block pres-text-section">
          {section.title ? (
            <h4 className="pres-block-heading">{section.title}</h4>
          ) : null}
          <ul className="pres-text-list">
            {section.items.map((entry) => {
              const resolved = entry.resolved;
              const kind = resolvePresenterKind({
                hasSecret: resolved.hasSecret,
                format: resolved.format,
                primaryType: resolved.primaryType,
                sourceKind: resolved.sourceKind,
                previewKind: resolved.assetPreview?.previewKind,
              });
              const meta = getPresenterMeta(kind, resolved.format);
              return (
                <li key={entry.itemId} className="pres-text-row">
                  <button
                    type="button"
                    className="pres-text-row-open"
                    onClick={() => props.onOpenItem(entry.itemId)}
                  >
                    <span className={`hit-format-badge ${meta.accentClass}`}>
                      <PresenterIcon meta={meta} />
                      {meta.badge}
                    </span>
                    <strong className="pres-text-row-title">
                      {resolved.title}
                    </strong>
                    {entry.reason ? (
                      <span className="pres-text-row-reason">
                        {entry.reason}
                      </span>
                    ) : entry.highlights[0] ? (
                      <span className="pres-text-row-snippet">
                        {entry.highlights[0]}
                      </span>
                    ) : null}
                  </button>
                  {!resolved.hasSecret &&
      resolved.linkedWebpages &&
      resolved.linkedWebpages.length > 0 ? (
        <LinkedWebpagesList
          links={resolved.linkedWebpages}
          runtime={props.runtime}
          variant="compact"
          onOpenItem={props.onOpenItem}
          onOpenUrl={
            props.onOpenUrl
              ? (itemId) => props.onOpenUrl?.(itemId)
              : undefined
          }
        />
      ) : null}

      {entry.folderEntryIds.length > 0 ? (
                    <FolderChildrenStrip
                      entryIds={entry.folderEntryIds}
                      parentItemId={entry.itemId}
                      folderEntriesById={presentation.folderEntriesById}
                      onOpenItem={props.onOpenItem}
                    />
                  ) : null}
                </li>
              );
            })}
          </ul>
        </section>
      );

    case "media":
      return (
        <section key={section.id} className="pres-block pres-gallery">
          {section.title ? (
            <h4 className="pres-block-heading">{section.title}</h4>
          ) : null}
          <div className="pres-gallery-grid">
            {section.items.map((entry) => {
              const resolved = entry.resolved;
              const imgUrl = resolveThumbUrl(props.runtime, resolved);
              return (
                <button
                  key={entry.itemId}
                  type="button"
                  className="pres-gallery-tile"
                  onClick={() => props.onOpenItem(entry.itemId)}
                >
                  {imgUrl ? (
                    <img src={imgUrl} alt={resolved.title} loading="lazy" />
                  ) : (
                    <div className="pres-gallery-placeholder">
                      {resolved.title}
                    </div>
                  )}
                  <span className="pres-gallery-caption">
                    {entry.reason ?? resolved.title}
                  </span>
                </button>
              );
            })}
          </div>
        </section>
      );

    case "compare":
      return (
        <section key={section.id} className="pres-block pres-comparison">
          {section.title ? (
            <h4 className="pres-block-heading">{section.title}</h4>
          ) : null}
          <div className="md-table-wrap">
            <table className="md-table">
              <thead>
                <tr>
                  <th>{props.t("agent.presentation.compareSubject")}</th>
                  {section.compareFields.map((col, cIdx) => (
                    <th key={cIdx}>{col}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {section.items.map((row) => (
                  <tr key={row.itemId}>
                    <td>
                      <button
                        type="button"
                        className="pres-table-link"
                        onClick={() => props.onOpenItem(row.itemId)}
                      >
                        {row.resolved.title}
                      </button>
                    </td>
                    {section.compareFields.map((_, cIdx) => (
                      <td key={cIdx}>
                        {row.cells[cIdx] ??
                          row.highlights[cIdx] ??
                          (cIdx === 0 ? row.reason : undefined) ??
                          "—"}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      );

    case "timeline":
      return (
        <section key={section.id} className="pres-block pres-timeline">
          {section.title ? (
            <h4 className="pres-block-heading">{section.title}</h4>
          ) : null}
          <ol className="pres-timeline-list">
            {section.events.map((event, eIdx) => (
              <li key={eIdx} className="pres-timeline-item">
                <span className="pres-timeline-dot" aria-hidden="true" />
                <div className="pres-timeline-content">
                  <div className="pres-timeline-top">
                    {event.date ? (
                      <span className="pres-timeline-date">{event.date}</span>
                    ) : null}
                    <strong>{event.label}</strong>
                  </div>
                  {event.note ? <p>{event.note}</p> : null}
                  {event.itemId ? (
                    <div className="pres-chip-row">
                      <button
                        type="button"
                        className="pres-item-pill"
                        onClick={() => props.onOpenItem(event.itemId!)}
                      >
                        {presentation.itemsById[event.itemId]?.title ??
                          props.t("agent.presentation.viewItem")}
                      </button>
                    </div>
                  ) : null}
                </div>
              </li>
            ))}
          </ol>
        </section>
      );

    case "relations":
      return (
        <section key={section.id} className="pres-block">
          <RelationGraph
            title={section.title}
            relations={section.relations}
            itemsById={presentation.itemsById}
            onOpenItem={props.onOpenItem}
          />
        </section>
      );

    case "compact":
    case "cards":
    default:
      return (
        <section key={section.id} className="pres-block pres-item-cards">
          {section.title ? (
            <h4 className="pres-block-heading">{section.title}</h4>
          ) : null}
          <div
            className={`pres-cards-layout ${mode === "compact" ? "is-list" : "is-grid"}`}
          >
            {section.items.map((entry) =>
              renderItemCard(entry, presentation, mode === "compact", props),
            )}
          </div>
        </section>
      );
  }
}

/**
 * 语义化 Agent 推荐与证据呈现宿主：
 * Core 校验所有真实 `itemId` 与 `folderEntryIds`，本组件按展示表面（主界面 vs 速搜浮窗）
 * 与介质类型自动决策卡片、媒体画廊、列表或对比表等布局。
 */
export function PresentationHost({
  raw,
  runtime,
  surface = "main",
  onOpenItem,
  onOpenUrl,
  onRunFollowup,
  onReanalyze,
  reanalyzeStates,
}: PresentationHostProps) {
  const { t, tPlural } = useI18n();
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  const presentation: AgentPresentation | null = parseAgentPresentation(raw);
  if (!presentation) {
    return null;
  }

  return (
    <div
      className={`presentation-host pres-root is-${surface} is-hint-${presentation.layoutHint}`}
      data-testid="agent-presentation"
      data-surface={surface}
    >
      {presentation.title || presentation.summary ? (
        <header className="presentation-header">
          {presentation.title ? <h3>{presentation.title}</h3> : null}
          {presentation.summary ? <p>{presentation.summary}</p> : null}
        </header>
      ) : null}

      <div className="presentation-blocks">
        {presentation.sections.map((section) =>
          renderSection(section, presentation, surface, {
            runtime,
            t,
            tPlural,
            onOpenItem,
            onOpenUrl,
            onRunFollowup,
            triggerReanalyze: reanalyze.trigger,
            getReanalyzeEntry: reanalyze.getEntry,
          }),
        )}

        {presentation.followups.length > 0 ? (
          <section className="pres-block pres-followups">
            <h4 className="pres-block-heading">
              {t("agent.presentation.followupsHeading")}
            </h4>
            <div className="pres-followup-row">
              {presentation.followups.map((item, qIdx) => (
                <button
                  key={qIdx}
                  type="button"
                  className={`pres-followup-chip is-${item.intent}`}
                  onClick={() => onRunFollowup(item.query)}
                >
                  <span aria-hidden="true">↗</span>
                  <span>{item.label}</span>
                </button>
              ))}
            </div>
          </section>
        ) : null}
      </div>
    </div>
  );
}
