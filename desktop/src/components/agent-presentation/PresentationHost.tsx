import type { BridgeRuntime } from "../../bridge/types";
import type {
  ItemReanalyzeMap,
  ReanalyzeItemAction,
} from "../../hooks/useItemReanalyze";
import { useResolvedReanalyze } from "../../hooks/useItemReanalyze";
import {
  buildAssetPreviewUrl,
  buildSnapshotPreviewUrl,
} from "../../lib/assetUrl";
import type {
  AgentPresentation,
  PresentationBlock,
  RelationMapBlock,
} from "../../lib/presentationTypes";
import { parseAgentPresentation } from "../../lib/presentationTypes";
import { ReanalyzeButton, ReanalyzeFeedback } from "../ReanalyzeButton";
import { getPresenterMeta, PresenterIcon, resolvePresenterKind } from "../presenters/formatRegistry";
import { WidgetSandboxFrame } from "./WidgetSandboxFrame";

export interface PresentationHostProps {
  raw: Record<string, unknown> | undefined;
  runtime: BridgeRuntime;
  allowWidgets: boolean;
  onEnableWidgets?: () => void;
  onOpenItem: (itemId: string) => void;
  onRunFollowup: (query: string) => void;
  onFillSearch: (query: string) => void;
  onReanalyze?: ReanalyzeItemAction;
  reanalyzeStates?: ItemReanalyzeMap;
}

function RelationMapSvg({
  block,
  onOpenItem,
}: {
  block: RelationMapBlock;
  onOpenItem: (itemId: string) => void;
}) {
  const width = 620;
  const height = Math.max(220, Math.min(340, 150 + block.nodes.length * 16));
  const cx = width / 2;
  const cy = height / 2;
  const rx = Math.min(220, width * 0.36);
  const ry = Math.min(115, height * 0.36);

  const positions = new Map<string, { x: number; y: number }>();
  block.nodes.forEach((node, index) => {
    if (block.nodes.length === 1) {
      positions.set(node.id, { x: cx, y: cy });
      return;
    }
    const angle = (index / block.nodes.length) * Math.PI * 2 - Math.PI / 2;
    positions.set(node.id, {
      x: cx + rx * Math.cos(angle),
      y: cy + ry * Math.sin(angle),
    });
  });

  return (
    <div className="pres-relation-map">
      {block.heading ? <h4 className="pres-block-heading">{block.heading}</h4> : null}
      <svg
        className="pres-relation-svg"
        viewBox={`0 0 ${width} ${height}`}
        role="img"
        aria-label={block.heading ?? "条目关联图谱"}
      >
        {block.edges.map((edge, idx) => {
          const from = positions.get(edge.from);
          const to = positions.get(edge.to);
          if (!from || !to) return null;
          const midX = (from.x + to.x) / 2;
          const midY = (from.y + to.y) / 2;
          return (
            <g key={`${edge.from}-${edge.to}-${idx}`}>
              <line
                x1={from.x}
                y1={from.y}
                x2={to.x}
                y2={to.y}
                className="pres-edge-line"
              />
              {edge.label ? (
                <text
                  x={midX}
                  y={midY - 4}
                  textAnchor="middle"
                  className="pres-edge-label"
                >
                  {edge.label}
                </text>
              ) : null}
            </g>
          );
        })}

        {block.nodes.map((node) => {
          const pos = positions.get(node.id);
          if (!pos) return null;
          const clickable = Boolean(node.itemId);
          return (
            <g
              key={node.id}
              className={`pres-node${clickable ? " is-clickable" : ""}`}
              onClick={() => {
                if (node.itemId) {
                  onOpenItem(node.itemId);
                }
              }}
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
                {node.label.length > 14 ? `${node.label.slice(0, 13)}…` : node.label}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
}

function renderBlock(
  block: PresentationBlock,
  index: number,
  props: Omit<PresentationHostProps, "raw" | "onReanalyze" | "reanalyzeStates"> & {
    triggerReanalyze?: (itemId: string) => void;
    getReanalyzeEntry: (itemId: string) => ReturnType<ReturnType<typeof useResolvedReanalyze>["getEntry"]>;
  },
) {
  switch (block.type) {
    case "callout":
      return (
        <section
          key={`callout-${index}`}
          className={`pres-block pres-callout is-${block.tone}`}
        >
          {block.title ? <h4>{block.title}</h4> : null}
          <p>{block.body}</p>
          {block.itemIds.length > 0 ? (
            <div className="pres-chip-row">
              {block.itemIds.map((id, idx) => (
                <button
                  key={id}
                  type="button"
                  className="pres-item-pill"
                  onClick={() => props.onOpenItem(id)}
                >
                  依据 #{idx + 1}
                </button>
              ))}
            </div>
          ) : null}
        </section>
      );

    case "metric_strip":
      return (
        <section key={`metrics-${index}`} className="pres-block pres-metrics">
          {block.metrics.map((metric, idx) => (
            <div key={idx} className="pres-metric-card">
              <span className="pres-metric-label">{metric.label}</span>
              <strong className="pres-metric-value">{metric.value}</strong>
              {metric.hint ? (
                <span className="pres-metric-hint">{metric.hint}</span>
              ) : null}
            </div>
          ))}
        </section>
      );

    case "item_cards":
      return (
        <section key={`cards-${index}`} className="pres-block pres-item-cards">
          {block.heading ? (
            <h4 className="pres-block-heading">{block.heading}</h4>
          ) : null}
          <div className={`pres-cards-layout is-${block.display}`}>
            {block.items.map((entry) => {
              const resolved = entry.resolved;
              const kind = resolvePresenterKind({
                hasSecret: resolved.hasSecret,
                format: resolved.format,
                primaryType: resolved.primaryType,
                sourceKind: resolved.sourceKind,
                previewKind: resolved.assetPreview?.previewKind,
              });
              const meta = getPresenterMeta(kind, resolved.format);
              const thumbUrl =
                kind === "image" && resolved.assetPreview?.assetId
                  ? buildAssetPreviewUrl(
                      props.runtime,
                      resolved.itemId,
                      resolved.assetPreview.assetId,
                      { thumb: true, label: resolved.title },
                    )
                  : resolved.snapshotPreview?.snapshotId
                    ? buildSnapshotPreviewUrl(
                        props.runtime,
                        resolved.itemId,
                        resolved.snapshotPreview.snapshotId,
                        { thumb: true, label: resolved.title },
                      )
                    : null;
              const cardReanalyzeEntry = props.getReanalyzeEntry(entry.itemId);
              return (
                <article
                  key={entry.itemId}
                  className={`pres-item-card ${meta.accentClass}`}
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
                        {entry.badge ? (
                          <span className="pres-rec-badge">{entry.badge}</span>
                        ) : null}
                      </div>
                      <strong className="pres-card-title">{resolved.title}</strong>
                      {entry.reason ? (
                        <p className="pres-card-reason">{entry.reason}</p>
                      ) : null}
                      {resolved.hasSecret ? (
                        <p className="pres-card-secret">
                          加密密码条目 · 点击打开详情按需本地解密
                        </p>
                      ) : entry.highlight ? (
                        <p className="pres-card-highlight">{entry.highlight}</p>
                      ) : null}
                      {(resolved.category || resolved.tags.length > 0) ? (
                        <div className="pres-card-tags">
                          {resolved.category ? (
                            <span className="pres-tag is-cat">
                              {resolved.category}
                            </span>
                          ) : null}
                          {resolved.tags.slice(0, 3).map((tag) => (
                            <span key={tag} className="pres-tag">
                              #{tag}
                            </span>
                          ))}
                        </div>
                      ) : null}
                    </div>
                  </button>
                  {props.triggerReanalyze ? (
                    <div className="pres-card-actions">
                      <ReanalyzeButton
                        itemTitle={resolved.title}
                        entry={cardReanalyzeEntry}
                        variant="pill"
                        className="hit-reanalyze-btn"
                        onClick={() => props.triggerReanalyze?.(entry.itemId)}
                      />
                    </div>
                  ) : null}
                  <ReanalyzeFeedback entry={cardReanalyzeEntry} />
                </article>
              );
            })}
          </div>
        </section>
      );

    case "comparison_table":
      return (
        <section key={`table-${index}`} className="pres-block pres-comparison">
          {block.heading ? (
            <h4 className="pres-block-heading">{block.heading}</h4>
          ) : null}
          <div className="md-table-wrap">
            <table className="md-table">
              <thead>
                <tr>
                  <th>对比对象</th>
                  {block.columns.map((col, cIdx) => (
                    <th key={cIdx}>{col}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {block.rows.map((row, rIdx) => (
                  <tr key={rIdx}>
                    <td>
                      {row.itemId ? (
                        <button
                          type="button"
                          className="pres-table-link"
                          onClick={() => props.onOpenItem(row.itemId!)}
                        >
                          {row.label}
                        </button>
                      ) : (
                        <strong>{row.label}</strong>
                      )}
                    </td>
                    {block.columns.map((_, cIdx) => (
                      <td key={cIdx}>{row.cells[cIdx] ?? "—"}</td>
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
        <section key={`timeline-${index}`} className="pres-block pres-timeline">
          {block.heading ? (
            <h4 className="pres-block-heading">{block.heading}</h4>
          ) : null}
          <ol className="pres-timeline-list">
            {block.events.map((event, eIdx) => (
              <li key={eIdx} className="pres-timeline-item">
                <span className="pres-timeline-dot" aria-hidden="true" />
                <div className="pres-timeline-content">
                  <div className="pres-timeline-top">
                    {event.dateLabel ? (
                      <span className="pres-timeline-date">
                        {event.dateLabel}
                      </span>
                    ) : null}
                    <strong>{event.title}</strong>
                  </div>
                  {event.summary ? <p>{event.summary}</p> : null}
                  {event.itemIds.length > 0 ? (
                    <div className="pres-chip-row">
                      {event.itemIds.map((id, idx) => (
                        <button
                          key={id}
                          type="button"
                          className="pres-item-pill"
                          onClick={() => props.onOpenItem(id)}
                        >
                          查看条目 {idx + 1}
                        </button>
                      ))}
                    </div>
                  ) : null}
                </div>
              </li>
            ))}
          </ol>
        </section>
      );

    case "gallery":
      return (
        <section key={`gallery-${index}`} className="pres-block pres-gallery">
          {block.heading ? (
            <h4 className="pres-block-heading">{block.heading}</h4>
          ) : null}
          <div className="pres-gallery-grid">
            {block.media.map((entry) => {
              const asset = entry.resolved.assetPreview;
              const snapshot = entry.resolved.snapshotPreview;
              const imgUrl = snapshot?.snapshotId
                ? buildSnapshotPreviewUrl(
                    props.runtime,
                    entry.itemId,
                    snapshot.snapshotId,
                    { thumb: true, label: entry.resolved.title },
                  )
                : asset?.assetId
                  ? buildAssetPreviewUrl(
                      props.runtime,
                      entry.itemId,
                      asset.assetId,
                      { thumb: true, label: entry.resolved.title },
                    )
                  : null;
              return (
                <button
                  key={entry.itemId}
                  type="button"
                  className="pres-gallery-tile"
                  onClick={() => props.onOpenItem(entry.itemId)}
                >
                  {imgUrl ? (
                    <img src={imgUrl} alt={entry.resolved.title} loading="lazy" />
                  ) : (
                    <div className="pres-gallery-placeholder">
                      {entry.resolved.title}
                    </div>
                  )}
                  <span className="pres-gallery-caption">
                    {entry.caption ?? entry.resolved.title}
                  </span>
                </button>
              );
            })}
          </div>
        </section>
      );

    case "narrative_cluster":
      return (
        <section key={`cluster-${index}`} className="pres-block pres-clusters">
          {block.heading ? (
            <h4 className="pres-block-heading">{block.heading}</h4>
          ) : null}
          <div className="pres-cluster-grid">
            {block.clusters.map((cluster, cIdx) => (
              <div key={cIdx} className="pres-cluster-card">
                <div className="pres-cluster-top">
                  <strong>{cluster.title}</strong>
                  {cluster.purpose ? (
                    <span className="pres-cluster-purpose">
                      {cluster.purpose}
                    </span>
                  ) : null}
                </div>
                {cluster.summary ? <p>{cluster.summary}</p> : null}
                {cluster.itemIds.length > 0 ? (
                  <div className="pres-chip-row">
                    {cluster.itemIds.map((id, idx) => (
                      <button
                        key={id}
                        type="button"
                        className="pres-item-pill"
                        onClick={() => props.onOpenItem(id)}
                      >
                        成员条目 {idx + 1}
                      </button>
                    ))}
                  </div>
                ) : null}
              </div>
            ))}
          </div>
        </section>
      );

    case "relation_map":
      return (
        <section key={`relmap-${index}`} className="pres-block">
          <RelationMapSvg block={block} onOpenItem={props.onOpenItem} />
        </section>
      );

    case "followup_queries":
      return (
        <section key={`followup-${index}`} className="pres-block pres-followups">
          {block.heading ? (
            <h4 className="pres-block-heading">{block.heading}</h4>
          ) : null}
          <div className="pres-followup-row">
            {block.queries.map((item, qIdx) => (
              <button
                key={qIdx}
                type="button"
                className={`pres-followup-chip is-${item.intent}`}
                onClick={() => props.onRunFollowup(item.query)}
              >
                <span aria-hidden="true">↗</span>
                <span>{item.label}</span>
              </button>
            ))}
          </div>
        </section>
      );

    case "widget_slot":
      return (
        <div key={`widget-${block.widgetId}-${index}`} className="pres-block">
          <WidgetSandboxFrame
            title={block.title}
            summary={block.summary}
            payload={block.payload}
            enabled={props.allowWidgets}
            runtime={props.runtime}
            onEnableWidgets={props.onEnableWidgets}
            onOpenItem={props.onOpenItem}
            onRunSearch={props.onFillSearch}
          />
        </div>
      );
  }
}

/**
 * 双轨富呈现宿主：
 * 渲染 Track A 声明式结构化块与 Track B 沙箱即时视图（`widget_slot`）。
 */
export function PresentationHost({
  raw,
  runtime,
  allowWidgets,
  onEnableWidgets,
  onOpenItem,
  onRunFollowup,
  onFillSearch,
  onReanalyze,
  reanalyzeStates,
}: PresentationHostProps) {
  const reanalyze = useResolvedReanalyze(onReanalyze, reanalyzeStates);
  const presentation: AgentPresentation | null = parseAgentPresentation(raw);
  if (!presentation) {
    return null;
  }

  return (
    <div
      className={`presentation-host is-${presentation.layout}`}
      data-testid="agent-presentation"
    >
      {presentation.title || presentation.subtitle ? (
        <header className="presentation-header">
          {presentation.title ? <h3>{presentation.title}</h3> : null}
          {presentation.subtitle ? <p>{presentation.subtitle}</p> : null}
        </header>
      ) : null}

      <div className={`presentation-blocks is-${presentation.layout}`}>
        {presentation.blocks.map((block, index) =>
          renderBlock(block, index, {
            runtime,
            allowWidgets,
            onEnableWidgets,
            onOpenItem,
            onRunFollowup,
            onFillSearch,
            triggerReanalyze: reanalyze.trigger,
            getReanalyzeEntry: reanalyze.getEntry,
          }),
        )}
      </div>
    </div>
  );
}
