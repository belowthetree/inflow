import type {
  AssetPreviewMeta,
  Model3dSummary,
  SnapshotPreviewMeta,
} from "../bridge/types";

/** SQLite 校验并水合后的安全条目摘要（绝不含密码明文）。 */
export interface VerifiedItemSummary {
  itemId: string;
  title: string;
  primaryType: string;
  format?: string | null;
  category?: string | null;
  tags: string[];
  sourceKind?: string | null;
  sourceUrl?: string | null;
  hasSecret: boolean;
  cloudPolicy?: string | null;
  securityLevel?: string | null;
  updatedAt?: string | null;
  assetPreview?: AssetPreviewMeta | null;
  snapshotPreview?: SnapshotPreviewMeta | null;
  modelSummary?: Model3dSummary | null;
}

export interface CalloutBlock {
  type: "callout";
  tone: "info" | "insight" | "warning";
  title?: string;
  body: string;
  itemIds: string[];
}

export interface ItemCardEntry {
  itemId: string;
  reason?: string;
  highlight?: string;
  badge?: string;
  resolved: VerifiedItemSummary;
}

export interface ItemCardsBlock {
  type: "item_cards";
  heading?: string;
  display: "list" | "grid" | "gallery" | "compact";
  items: ItemCardEntry[];
}

export interface ComparisonTableRow {
  label: string;
  itemId?: string | null;
  cells: string[];
}

export interface ComparisonTableBlock {
  type: "comparison_table";
  heading?: string;
  columns: string[];
  rows: ComparisonTableRow[];
}

export interface TimelineEventItem {
  dateLabel: string;
  title: string;
  summary: string;
  itemIds: string[];
}

export interface TimelineBlock {
  type: "timeline";
  heading?: string;
  events: TimelineEventItem[];
}

export interface GalleryMediaEntry {
  itemId: string;
  caption?: string;
  resolved: VerifiedItemSummary;
}

export interface GalleryBlock {
  type: "gallery";
  heading?: string;
  media: GalleryMediaEntry[];
}

export interface NarrativeClusterItem {
  narrativeId?: string | null;
  title: string;
  purpose?: string | null;
  summary: string;
  itemIds: string[];
}

export interface NarrativeClusterBlock {
  type: "narrative_cluster";
  heading?: string;
  clusters: NarrativeClusterItem[];
}

export interface RelationGraphNode {
  id: string;
  label: string;
  itemId?: string | null;
  group?: string | null;
}

export interface RelationGraphEdge {
  from: string;
  to: string;
  label?: string | null;
}

export interface RelationMapBlock {
  type: "relation_map";
  heading?: string;
  nodes: RelationGraphNode[];
  edges: RelationGraphEdge[];
}

export interface MetricItem {
  label: string;
  value: string;
  hint?: string | null;
}

export interface MetricStripBlock {
  type: "metric_strip";
  metrics: MetricItem[];
}

export interface FollowupQueryItem {
  label: string;
  query: string;
  intent: "refine" | "compare" | "expand";
}

export interface FollowupQueriesBlock {
  type: "followup_queries";
  heading?: string;
  queries: FollowupQueryItem[];
}

/** Track B 沙箱即时视图载荷。 */
export interface SandboxedWidgetPayload {
  widgetId: string;
  title: string;
  summary: string;
  html: string;
  css: string;
  js: string;
  height: number;
  allowedItemIds: string[];
  allowedItems: VerifiedItemSummary[];
}

export interface WidgetSlotBlock {
  type: "widget_slot";
  widgetId: string;
  title: string;
  summary: string;
  runtime: string;
  payload?: SandboxedWidgetPayload | null;
}

export type PresentationBlock =
  | CalloutBlock
  | ItemCardsBlock
  | ComparisonTableBlock
  | TimelineBlock
  | GalleryBlock
  | NarrativeClusterBlock
  | RelationMapBlock
  | MetricStripBlock
  | FollowupQueriesBlock
  | WidgetSlotBlock;

export interface AgentPresentation {
  schemaVersion: number;
  title?: string;
  subtitle?: string;
  layout: "stack" | "grid" | "split";
  blocks: PresentationBlock[];
}

function asRecord(value: unknown): Record<string, unknown> | null {
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    return value as Record<string, unknown>;
  }
  return null;
}

function asString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function asRawString(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function asStringArray(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.filter((item): item is string => typeof item === "string" && item.trim().length > 0);
}

function parseAssetPreview(raw: unknown): AssetPreviewMeta | null {
  const map = asRecord(raw);
  if (!map) return null;
  const assetId = asString(map.assetId);
  const mimeType = asString(map.mimeType);
  const originalName = asRawString(map.originalName);
  const previewKind = asString(map.previewKind);
  const sizeBytes = typeof map.sizeBytes === "number" ? map.sizeBytes : 0;
  if (!assetId || !mimeType || !previewKind) {
    return null;
  }
  return { assetId, mimeType, originalName, sizeBytes, previewKind };
}

function parseSnapshotPreview(raw: unknown): SnapshotPreviewMeta | null {
  const map = asRecord(raw);
  if (!map) return null;
  const snapshotId = asString(map.snapshotId);
  const role = asString(map.role);
  const kind = asString(map.kind);
  const mimeType = asString(map.mimeType);
  const width = typeof map.width === "number" ? map.width : 0;
  const height = typeof map.height === "number" ? map.height : 0;
  const sizeBytes = typeof map.sizeBytes === "number" ? map.sizeBytes : 0;
  if (!snapshotId || !role || !kind || !mimeType) {
    return null;
  }
  return { snapshotId, role, kind, mimeType, width, height, sizeBytes };
}

function parseModel3dSummary(raw: unknown): Model3dSummary | null {
  const map = asRecord(raw);
  if (!map) return null;
  const modelFormat = asString(map.modelFormat);
  if (!modelFormat) return null;
  const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : 0);
  const rawDims = Array.isArray(map.dimensions) && map.dimensions.length === 3
    ? (map.dimensions.every((d) => typeof d === "number" && Number.isFinite(d))
      ? [map.dimensions[0], map.dimensions[1], map.dimensions[2]] as [number, number, number]
      : undefined)
    : undefined;
  return {
    modelFormat,
    meshCount: num(map.meshCount),
    vertexCount: num(map.vertexCount),
    triangleCount: num(map.triangleCount),
    materialCount: num(map.materialCount),
    textureCount: num(map.textureCount),
    embeddedTextureCount: num(map.embeddedTextureCount),
    boneCount: num(map.boneCount),
    animationCount: num(map.animationCount),
    dimensions: rawDims,
    generator: asString(map.generator),
    renderer: asString(map.renderer),
  };
}

function parseVerifiedItem(raw: unknown, fallbackId?: string): VerifiedItemSummary | null {
  const map = asRecord(raw);
  if (!map) return null;
  const itemId = asString(map.itemId) ?? fallbackId;
  const title = asString(map.title);
  if (!itemId || !title) {
    return null;
  }
  return {
    itemId,
    title,
    primaryType: asString(map.primaryType) ?? "note",
    format: asString(map.format) ?? null,
    category: asString(map.category) ?? null,
    tags: asStringArray(map.tags),
    sourceKind: asString(map.sourceKind) ?? null,
    sourceUrl: asString(map.sourceUrl) ?? null,
    hasSecret: Boolean(map.hasSecret),
    cloudPolicy: asString(map.cloudPolicy) ?? null,
    securityLevel: asString(map.securityLevel) ?? null,
    updatedAt: asString(map.updatedAt) ?? null,
    assetPreview: parseAssetPreview(map.assetPreview),
    snapshotPreview: parseSnapshotPreview(map.snapshotPreview),
    modelSummary: parseModel3dSummary(map.modelSummary),
  };
}

function parseWidgetPayload(raw: unknown): SandboxedWidgetPayload | null {
  const map = asRecord(raw);
  if (!map) return null;
  const html = asRawString(map.html).trim();
  if (!html) return null;
  const heightRaw = typeof map.height === "number" ? map.height : 360;
  const height = Math.max(120, Math.min(900, Math.round(heightRaw)));
  const allowedItems: VerifiedItemSummary[] = [];
  if (Array.isArray(map.allowedItems)) {
    for (const candidate of map.allowedItems) {
      const parsed = parseVerifiedItem(candidate);
      if (parsed) {
        allowedItems.push(parsed);
      }
    }
  }
  return {
    widgetId: asString(map.widgetId) ?? "widget",
    title: asString(map.title) ?? "即时生成视图",
    summary: asRawString(map.summary).trim(),
    html,
    css: asRawString(map.css),
    js: asRawString(map.js),
    height,
    allowedItemIds: asStringArray(map.allowedItemIds),
    allowedItems,
  };
}

function parseBlock(raw: unknown): PresentationBlock | null {
  const map = asRecord(raw);
  if (!map) return null;
  const type = asString(map.type);
  switch (type) {
    case "callout": {
      const body = asString(map.body);
      if (!body) return null;
      const toneRaw = asString(map.tone);
      const tone =
        toneRaw === "insight" || toneRaw === "warning" ? toneRaw : "info";
      return {
        type: "callout",
        tone,
        title: asString(map.title),
        body,
        itemIds: asStringArray(map.itemIds),
      };
    }
    case "item_cards": {
      const rawItems = Array.isArray(map.items) ? map.items : [];
      const items: ItemCardEntry[] = [];
      for (const entry of rawItems) {
        const entryMap = asRecord(entry);
        if (!entryMap) continue;
        const itemId = asString(entryMap.itemId);
        const resolved =
          parseVerifiedItem(entryMap.resolved, itemId) ??
          parseVerifiedItem(entryMap, itemId);
        if (!resolved) continue;
        items.push({
          itemId: resolved.itemId,
          reason: asString(entryMap.reason),
          highlight: asString(entryMap.highlight),
          badge: asString(entryMap.badge),
          resolved,
        });
      }
      if (items.length === 0) return null;
      const displayRaw = asString(map.display);
      const display =
        displayRaw === "grid" ||
        displayRaw === "gallery" ||
        displayRaw === "compact"
          ? displayRaw
          : "list";
      return {
        type: "item_cards",
        heading: asString(map.heading) ?? asString(map.title),
        display,
        items,
      };
    }
    case "comparison_table": {
      const columns = asStringArray(map.columns);
      if (columns.length === 0) return null;
      const rawRows = Array.isArray(map.rows) ? map.rows : [];
      const rows: ComparisonTableRow[] = [];
      for (const row of rawRows) {
        const rowMap = asRecord(row);
        if (!rowMap) continue;
        const label = asString(rowMap.label);
        if (!label) continue;
        const cells = Array.isArray(rowMap.cells)
          ? rowMap.cells.map((cell) =>
              cell === null || cell === undefined ? "" : String(cell),
            )
          : [];
        rows.push({
          label,
          itemId: asString(rowMap.itemId) ?? null,
          cells,
        });
      }
      if (rows.length === 0) return null;
      return {
        type: "comparison_table",
        heading: asString(map.heading) ?? asString(map.title),
        columns,
        rows,
      };
    }
    case "timeline": {
      const rawEvents = Array.isArray(map.events) ? map.events : [];
      const events: TimelineEventItem[] = [];
      for (const event of rawEvents) {
        const eventMap = asRecord(event);
        if (!eventMap) continue;
        const title = asString(eventMap.title);
        if (!title) continue;
        events.push({
          dateLabel: asRawString(eventMap.dateLabel).trim(),
          title,
          summary: asRawString(eventMap.summary).trim(),
          itemIds: asStringArray(eventMap.itemIds),
        });
      }
      if (events.length === 0) return null;
      return {
        type: "timeline",
        heading: asString(map.heading),
        events,
      };
    }
    case "gallery": {
      const rawMedia = Array.isArray(map.media) ? map.media : [];
      const media: GalleryMediaEntry[] = [];
      for (const entry of rawMedia) {
        const entryMap = asRecord(entry);
        if (!entryMap) continue;
        const itemId = asString(entryMap.itemId);
        const resolved =
          parseVerifiedItem(entryMap.resolved, itemId) ??
          parseVerifiedItem(entryMap, itemId);
        if (!resolved) continue;
        media.push({
          itemId: resolved.itemId,
          caption: asString(entryMap.caption),
          resolved,
        });
      }
      if (media.length === 0) return null;
      return {
        type: "gallery",
        heading: asString(map.heading),
        media,
      };
    }
    case "narrative_cluster": {
      const rawClusters = Array.isArray(map.clusters) ? map.clusters : [];
      const clusters: NarrativeClusterItem[] = [];
      for (const cluster of rawClusters) {
        const cMap = asRecord(cluster);
        if (!cMap) continue;
        const title = asString(cMap.title);
        if (!title) continue;
        clusters.push({
          narrativeId: asString(cMap.narrativeId) ?? null,
          title,
          purpose: asString(cMap.purpose) ?? null,
          summary: asRawString(cMap.summary).trim(),
          itemIds: asStringArray(cMap.itemIds),
        });
      }
      if (clusters.length === 0) return null;
      return {
        type: "narrative_cluster",
        heading: asString(map.heading),
        clusters,
      };
    }
    case "relation_map": {
      const rawNodes = Array.isArray(map.nodes) ? map.nodes : [];
      const nodes: RelationGraphNode[] = [];
      const nodeIds = new Set<string>();
      for (const node of rawNodes) {
        const nMap = asRecord(node);
        if (!nMap) continue;
        const id = asString(nMap.id);
        const label = asString(nMap.label);
        if (!id || !label || nodeIds.has(id)) continue;
        nodeIds.add(id);
        nodes.push({
          id,
          label,
          itemId: asString(nMap.itemId) ?? null,
          group: asString(nMap.group) ?? null,
        });
      }
      if (nodes.length === 0) return null;
      const rawEdges = Array.isArray(map.edges) ? map.edges : [];
      const edges: RelationGraphEdge[] = [];
      for (const edge of rawEdges) {
        const eMap = asRecord(edge);
        if (!eMap) continue;
        const from = asString(eMap.from);
        const to = asString(eMap.to);
        if (!from || !to || !nodeIds.has(from) || !nodeIds.has(to)) continue;
        edges.push({
          from,
          to,
          label: asString(eMap.label) ?? null,
        });
      }
      return {
        type: "relation_map",
        heading: asString(map.heading),
        nodes,
        edges,
      };
    }
    case "metric_strip": {
      const rawMetrics = Array.isArray(map.metrics) ? map.metrics : [];
      const metrics: MetricItem[] = [];
      for (const metric of rawMetrics) {
        const mMap = asRecord(metric);
        if (!mMap) continue;
        const label = asString(mMap.label);
        const value = asString(mMap.value);
        if (!label || !value) continue;
        metrics.push({
          label,
          value,
          hint: asString(mMap.hint) ?? null,
        });
      }
      if (metrics.length === 0) return null;
      return { type: "metric_strip", metrics };
    }
    case "followup_queries": {
      const rawQueries = Array.isArray(map.queries) ? map.queries : [];
      const queries: FollowupQueryItem[] = [];
      for (const entry of rawQueries) {
        if (typeof entry === "string" && entry.trim()) {
          const text = entry.trim();
          queries.push({ label: text, query: text, intent: "expand" });
          continue;
        }
        const qMap = asRecord(entry);
        if (!qMap) continue;
        const query = asString(qMap.query);
        if (!query) continue;
        const intentRaw = asString(qMap.intent);
        const intent =
          intentRaw === "refine" || intentRaw === "compare"
            ? intentRaw
            : "expand";
        queries.push({
          label: asString(qMap.label) ?? query,
          query,
          intent,
        });
      }
      if (queries.length === 0) return null;
      return {
        type: "followup_queries",
        heading: asString(map.heading),
        queries,
      };
    }
    case "widget_slot": {
      const payload = parseWidgetPayload(map.payload);
      const title = asString(map.title) ?? payload?.title ?? "即时生成视图";
      const summary = asRawString(map.summary).trim() || payload?.summary || "";
      const widgetId = asString(map.widgetId) ?? payload?.widgetId ?? "widget";
      return {
        type: "widget_slot",
        widgetId,
        title,
        summary,
        runtime: asString(map.runtime) ?? "sandbox_html_v1",
        payload,
      };
    }
    default:
      return null;
  }
}

/**
 * 安全解析来自核心流式事件或历史记录的 `presentation` JSON。
 * 任何未知字段或非法块都会被静默过滤，避免模型异常输出导致界面崩溃。
 */
export function parseAgentPresentation(
  raw: unknown,
): AgentPresentation | null {
  const map = asRecord(raw);
  if (!map || !Array.isArray(map.blocks)) {
    return null;
  }
  const blocks: PresentationBlock[] = [];
  for (const candidate of map.blocks) {
    const parsed = parseBlock(candidate);
    if (parsed) {
      blocks.push(parsed);
    }
  }
  if (blocks.length === 0) {
    return null;
  }
  const layoutRaw = asString(map.layout);
  const layout =
    layoutRaw === "grid" || layoutRaw === "split" ? layoutRaw : "stack";
  const schemaVersion =
    typeof map.schemaVersion === "number" ? map.schemaVersion : 1;
  return {
    schemaVersion,
    title: asString(map.title),
    subtitle: asString(map.subtitle),
    layout,
    blocks,
  };
}

/** 合并两份 presentation（用于单次运行中先后调用 ui_present 与 ui_render_widget 时保留全部视图块）。 */
export function mergePresentationRecords(
  existing: Record<string, unknown> | undefined,
  incoming: Record<string, unknown>,
): Record<string, unknown> {
  if (!existing) {
    return incoming;
  }
  const existingBlocks = Array.isArray(existing.blocks) ? existing.blocks : [];
  const incomingBlocks = Array.isArray(incoming.blocks) ? incoming.blocks : [];
  if (existingBlocks.length === 0) {
    return incoming;
  }
  if (incomingBlocks.length === 0) {
    return existing;
  }
  return {
    ...existing,
    ...incoming,
    title: incoming.title ?? existing.title,
    subtitle: incoming.subtitle ?? existing.subtitle,
    blocks: [...existingBlocks, ...incomingBlocks],
  };
}
