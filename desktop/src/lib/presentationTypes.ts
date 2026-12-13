import type {
  AssetPreviewMeta,
  LinkedWebpageSummary,
  Model3dSummary,
  SnapshotPreviewMeta,
} from "../bridge/types";

export type LayoutHint =
  | "auto"
  | "cards"
  | "text"
  | "media"
  | "compare"
  | "timeline";

export type ItemDisplayHint = "auto" | "card" | "text" | "media" | "compact";

export type SectionKind =
  | "summary"
  | "highlights"
  | "cards"
  | "text_list"
  | "media"
  | "compare"
  | "timeline"
  | "relations"
  | "followups";

/** SQLite 水合后的文件夹摘要统计。 */
export interface FolderCardSummary {
  folderKind: string;
  totalFiles: number;
  totalDirs: number;
  totalBytes: number;
  sampledCount: number;
  summary?: string | null;
}

/** SQLite 校验并水合后的文件夹子项（仅用于真实子项展示）。 */
export interface VerifiedFolderEntry {
  entryId: string;
  itemId: string;
  path: string;
  name: string;
  kind: string;
  extension?: string | null;
  sizeBytes?: number;
  excerpt?: string | null;
  hasPreview: boolean;
}

/** SQLite 校验并水合后的安全条目摘要（绝不含密码明文）。 */
export interface VerifiedItemSummary {
  itemId: string;
  title: string;
  primaryType: string;
  format?: string | null;
  category?: string | null;
  tags: string[];
  sourceKind?: string | null;
  sourceLocation?: string | null;
  sourceUrl?: string | null;
  hasSecret: boolean;
  cloudPolicy?: string | null;
  securityLevel?: string | null;
  updatedAt?: string | null;
  assetPreview?: AssetPreviewMeta | null;
  snapshotPreview?: SnapshotPreviewMeta | null;
  modelSummary?: Model3dSummary | null;
  folderSummary?: FolderCardSummary | null;
  linkedWebpages?: LinkedWebpageSummary[] | null;
}

export interface PresentationItemRef {
  itemId: string;
  reason?: string;
  displayHint: ItemDisplayHint;
  highlights: string[];
  cells: string[];
  folderEntryIds: string[];
  expandChildren: boolean;
  resolved: VerifiedItemSummary;
}

export interface PresentationTimelineEvent {
  date: string;
  label: string;
  note?: string;
  itemId?: string;
}

export interface PresentationRelation {
  fromItemId: string;
  toItemId: string;
  kind?: string;
  note?: string;
}

export interface PresentationFollowup {
  label: string;
  query: string;
  intent: "refine" | "compare" | "expand";
}

export interface PresentationSection {
  id: string;
  kind: SectionKind;
  title?: string;
  displayHint: ItemDisplayHint;
  body?: string;
  bullets: string[];
  items: PresentationItemRef[];
  compareFields: string[];
  events: PresentationTimelineEvent[];
  relations: PresentationRelation[];
}

export interface AgentPresentation {
  schemaVersion: 2;
  title?: string;
  summary?: string;
  layoutHint: LayoutHint;
  sections: PresentationSection[];
  followups: PresentationFollowup[];
  itemsById: Record<string, VerifiedItemSummary>;
  folderEntriesById: Record<string, VerifiedFolderEntry>;
}

const VALID_LAYOUT_HINTS = new Set<LayoutHint>([
  "auto",
  "cards",
  "text",
  "media",
  "compare",
  "timeline",
]);

const VALID_ITEM_HINTS = new Set<ItemDisplayHint>([
  "auto",
  "card",
  "text",
  "media",
  "compact",
]);

const VALID_SECTION_KINDS = new Set<SectionKind>([
  "summary",
  "highlights",
  "cards",
  "text_list",
  "media",
  "compare",
  "timeline",
  "relations",
  "followups",
]);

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
  return value.filter(
    (item): item is string => typeof item === "string" && item.trim().length > 0,
  );
}

function normalizeLayoutHint(raw: unknown): LayoutHint {
  const value = asString(raw)?.toLowerCase();
  if (!value) return "auto";
  if (value === "card" || value === "grid") return "cards";
  if (value === "list") return "text";
  if (VALID_LAYOUT_HINTS.has(value as LayoutHint)) {
    return value as LayoutHint;
  }
  return "auto";
}

function normalizeItemDisplayHint(raw: unknown): ItemDisplayHint {
  const value = asString(raw)?.toLowerCase();
  if (!value) return "auto";
  if (value === "cards") return "card";
  if (value === "list") return "text";
  if (value === "gallery") return "media";
  if (VALID_ITEM_HINTS.has(value as ItemDisplayHint)) {
    return value as ItemDisplayHint;
  }
  return "auto";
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
  const num = (v: unknown) =>
    typeof v === "number" && Number.isFinite(v) ? v : 0;
  const rawDims =
    Array.isArray(map.dimensions) && map.dimensions.length === 3
      ? map.dimensions.every((d) => typeof d === "number" && Number.isFinite(d))
        ? ([map.dimensions[0], map.dimensions[1], map.dimensions[2]] as [
            number,
            number,
            number,
          ])
        : undefined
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

function parseFolderSummary(raw: unknown): FolderCardSummary | null {
  const map = asRecord(raw);
  if (!map) return null;
  const num = (v: unknown) =>
    typeof v === "number" && Number.isFinite(v) ? v : 0;
  const folderKind = asString(map.folderKind) ?? "general";
  return {
    folderKind,
    totalFiles: num(map.totalFiles),
    totalDirs: num(map.totalDirs),
    totalBytes: num(map.totalBytes),
    sampledCount: num(map.sampledFiles ?? map.sampledCount),
    summary: asString(map.overview ?? map.summary) ?? null,
  };
}

function parseLinkedWebpages(raw: unknown): LinkedWebpageSummary[] | null {
  if (!Array.isArray(raw)) {
    return null;
  }
  const items: LinkedWebpageSummary[] = [];
  for (const entry of raw) {
    const map = asRecord(entry);
    if (!map) continue;
    const itemId = asString(map.itemId);
    const url = asString(map.url);
    const title = asString(map.title);
    if (!itemId || !url || !title) continue;
    const summary = asString(map.summary);
    const assetPreview = parseAssetPreview(map.assetPreview);
    items.push({
      itemId,
      url,
      title,
      ...(summary ? { summary } : {}),
      fetched: Boolean(map.fetched),
      ...(assetPreview ? { assetPreview } : {}),
    });
  }
  return items.length > 0 ? items : null;
}

function parseVerifiedItem(
  raw: unknown,
  fallbackId?: string,
): VerifiedItemSummary | null {
  const map = asRecord(raw);
  if (!map) return null;
  const itemId = asString(map.itemId) ?? fallbackId;
  const title = asString(map.title);
  if (!itemId || !title) {
    return null;
  }
  const hasSecret = Boolean(map.hasSecret);
  return {
    itemId,
    title,
    primaryType: asString(map.primaryType) ?? "note",
    format: asString(map.format) ?? null,
    category: asString(map.category) ?? null,
    tags: asStringArray(map.tags),
    sourceKind: asString(map.sourceKind) ?? null,
    sourceLocation: asString(map.sourceLocation) ?? null,
    sourceUrl: asString(map.sourceUrl) ?? null,
    hasSecret,
    cloudPolicy: asString(map.cloudPolicy) ?? null,
    securityLevel: asString(map.securityLevel) ?? null,
    updatedAt: asString(map.updatedAt) ?? null,
    assetPreview: parseAssetPreview(map.assetPreview),
    snapshotPreview: parseSnapshotPreview(map.snapshotPreview),
    modelSummary: parseModel3dSummary(map.modelSummary),
    folderSummary: parseFolderSummary(map.folderSummary),
    linkedWebpages: hasSecret ? null : parseLinkedWebpages(map.linkedWebpages),
  };
}

function parseVerifiedFolderEntry(
  raw: unknown,
  fallbackEntryId?: string,
): VerifiedFolderEntry | null {
  const map = asRecord(raw);
  if (!map) return null;
  const entryId = asString(map.entryId) ?? fallbackEntryId;
  const itemId = asString(map.itemId);
  const path = asString(map.path);
  const name = asString(map.name);
  if (!entryId || !itemId || !path || !name) {
    return null;
  }
  return {
    entryId,
    itemId,
    path,
    name,
    kind: asString(map.kind) ?? "file",
    extension: asString(map.extension) ?? null,
    sizeBytes:
      typeof map.sizeBytes === "number" && Number.isFinite(map.sizeBytes)
        ? map.sizeBytes
        : undefined,
    excerpt: asString(map.excerpt) ?? null,
    hasPreview: Boolean(map.hasPreview),
  };
}

function parseFollowups(raw: unknown): PresentationFollowup[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const out: PresentationFollowup[] = [];
  for (const item of raw) {
    if (typeof item === "string" && item.trim()) {
      const q = item.trim();
      out.push({ label: q, query: q, intent: "expand" });
      continue;
    }
    const map = asRecord(item);
    if (!map) continue;
    const query = asString(map.query);
    if (!query) continue;
    const intentRaw = asString(map.intent);
    const intent =
      intentRaw === "compare" || intentRaw === "refine" ? intentRaw : "expand";
    out.push({
      label: asString(map.label) ?? query,
      query,
      intent,
    });
  }
  return out;
}

function parseSectionItems(
  rawItems: unknown,
  itemsById: Record<string, VerifiedItemSummary>,
): PresentationItemRef[] {
  if (!Array.isArray(rawItems)) {
    return [];
  }
  const refs: PresentationItemRef[] = [];
  for (const candidate of rawItems) {
    if (typeof candidate === "string") {
      const resolved = itemsById[candidate.trim()];
      if (resolved) {
        refs.push({
          itemId: resolved.itemId,
          displayHint: "auto",
          highlights: [],
          cells: [],
          folderEntryIds: [],
          expandChildren: false,
          resolved,
        });
      }
      continue;
    }
    const map = asRecord(candidate);
    if (!map) continue;
    const itemId = asString(map.itemId) ?? asString(map.item_id);
    if (!itemId) continue;
    const inlineResolved = parseVerifiedItem(map.resolved, itemId);
    if (inlineResolved && !itemsById[inlineResolved.itemId]) {
      itemsById[inlineResolved.itemId] = inlineResolved;
    }
    const resolved = itemsById[itemId];
    if (!resolved) continue;

    const highlights = asStringArray(map.highlights);
    const legacyHighlight = asString(map.highlight);
    if (legacyHighlight && !highlights.includes(legacyHighlight)) {
      highlights.push(legacyHighlight);
    }

    const cells = Array.isArray(map.cells)
      ? map.cells.map((c) => (c === null || c === undefined ? "" : String(c)))
      : [];

    refs.push({
      itemId: resolved.itemId,
      reason: asString(map.reason) ?? asString(map.badge),
      displayHint: normalizeItemDisplayHint(map.displayHint ?? map.display_hint),
      highlights,
      cells,
      folderEntryIds: asStringArray(map.folderEntryIds ?? map.folder_entry_ids),
      expandChildren: Boolean(map.expandChildren ?? map.expand_children),
      resolved,
    });
  }
  return refs;
}

function parseV2Section(
  raw: unknown,
  index: number,
  itemsById: Record<string, VerifiedItemSummary>,
): PresentationSection | null {
  const map = asRecord(raw);
  if (!map) return null;
  const kindRaw = asString(map.kind)?.toLowerCase() ?? "cards";
  const kind: SectionKind = VALID_SECTION_KINDS.has(kindRaw as SectionKind)
    ? (kindRaw as SectionKind)
    : "cards";

  const items = parseSectionItems(map.items, itemsById);
  const itemIdsFallback = asStringArray(map.itemIds ?? map.item_ids);
  for (const id of itemIdsFallback) {
    if (!items.some((it) => it.itemId === id) && itemsById[id]) {
      items.push({
        itemId: id,
        displayHint: "auto",
        highlights: [],
        cells: [],
        folderEntryIds: [],
        expandChildren: false,
        resolved: itemsById[id],
      });
    }
  }

  const events: PresentationTimelineEvent[] = [];
  if (Array.isArray(map.events)) {
    for (const rawEv of map.events) {
      const evMap = asRecord(rawEv);
      if (!evMap) continue;
      const date = asRawString(evMap.date ?? evMap.dateLabel).trim();
      const label = asString(evMap.label ?? evMap.title);
      if (!label) continue;
      const evItemId =
        asString(evMap.itemId ?? evMap.item_id) ??
        asStringArray(evMap.itemIds)[0];
      events.push({
        date,
        label,
        note: asString(evMap.note ?? evMap.summary),
        ...(evItemId && itemsById[evItemId] ? { itemId: evItemId } : {}),
      });
    }
  }

  const relations: PresentationRelation[] = [];
  if (Array.isArray(map.relations)) {
    for (const rawRel of map.relations) {
      const relMap = asRecord(rawRel);
      if (!relMap) continue;
      const fromItemId = asString(
        relMap.fromItemId ?? relMap.from_item_id ?? relMap.from,
      );
      const toItemId = asString(
        relMap.toItemId ?? relMap.to_item_id ?? relMap.to,
      );
      if (!fromItemId || !toItemId) continue;
      if (!itemsById[fromItemId] || !itemsById[toItemId]) continue;
      relations.push({
        fromItemId,
        toItemId,
        kind: asString(relMap.kind),
        note: asString(relMap.note),
      });
    }
  }

  const body = asString(map.body);
  const bullets = asStringArray(map.bullets);
  if (
    !body &&
    bullets.length === 0 &&
    items.length === 0 &&
    events.length === 0 &&
    relations.length === 0
  ) {
    return null;
  }

  return {
    id: asString(map.id) ?? `sec-${index + 1}`,
    kind,
    title: asString(map.title),
    displayHint: normalizeItemDisplayHint(map.displayHint ?? map.display_hint),
    body,
    bullets,
    items,
    compareFields: asStringArray(map.compareFields ?? map.compare_fields),
    events,
    relations,
  };
}

/** 将持久化的历史 schemaVersion: 1 blocks 载荷兼容归一到语义 v2（丢弃 widget_slot）。 */
function parseLegacyV1Blocks(map: Record<string, unknown>): AgentPresentation | null {
  const blocks = Array.isArray(map.blocks) ? map.blocks : [];
  const itemsById: Record<string, VerifiedItemSummary> = {};
  const sections: PresentationSection[] = [];
  const followups: PresentationFollowup[] = [];

  for (let idx = 0; idx < blocks.length; idx += 1) {
    const block = asRecord(blocks[idx]);
    if (!block) continue;
    const type = asString(block.type);
    if (!type || type === "widget_slot") {
      continue;
    }
    if (type === "followup_queries") {
      followups.push(...parseFollowups(block.queries));
      continue;
    }
    if (type === "callout") {
      const body = asString(block.body);
      if (!body) continue;
      sections.push({
        id: `sec-legacy-${idx + 1}`,
        kind: "summary",
        title: asString(block.title),
        displayHint: "auto",
        body,
        bullets: [],
        items: [],
        compareFields: [],
        events: [],
        relations: [],
      });
      continue;
    }
    if (type === "metric_strip") {
      const rawMetrics = Array.isArray(block.metrics) ? block.metrics : [];
      const bullets: string[] = [];
      for (const m of rawMetrics) {
        const mMap = asRecord(m);
        if (!mMap) continue;
        const label = asString(mMap.label);
        const value = asString(mMap.value);
        if (!label || !value) continue;
        bullets.push(`${label}：${value}`);
      }
      if (bullets.length > 0) {
        sections.push({
          id: `sec-legacy-${idx + 1}`,
          kind: "highlights",
          displayHint: "auto",
          bullets,
          items: [],
          compareFields: [],
          events: [],
          relations: [],
        });
      }
      continue;
    }
    if (type === "item_cards" || type === "gallery") {
      const rawItems =
        type === "gallery"
          ? Array.isArray(block.media)
            ? block.media
            : []
          : Array.isArray(block.items)
            ? block.items
            : [];
      const parsedItems = parseSectionItems(rawItems, itemsById);
      if (parsedItems.length === 0) continue;
      const displayRaw =
        type === "gallery" ? "media" : asString(block.display) ?? "auto";
      sections.push({
        id: `sec-legacy-${idx + 1}`,
        kind:
          type === "gallery"
            ? "media"
            : displayRaw === "list"
              ? "text_list"
              : "cards",
        title: asString(block.heading) ?? asString(block.title),
        displayHint: normalizeItemDisplayHint(displayRaw),
        bullets: [],
        items: parsedItems,
        compareFields: [],
        events: [],
        relations: [],
      });
      continue;
    }
    if (type === "comparison_table") {
      const compareFields = asStringArray(block.columns);
      const rawRows = Array.isArray(block.rows) ? block.rows : [];
      const rowItems: PresentationItemRef[] = [];
      for (const rawRow of rawRows) {
        const rMap = asRecord(rawRow);
        if (!rMap) continue;
        const itemId = asString(rMap.itemId);
        const label = asString(rMap.label);
        if (!itemId || !label) continue;
        if (!itemsById[itemId]) {
          itemsById[itemId] = {
            itemId,
            title: label,
            primaryType: "note",
            tags: [],
            hasSecret: false,
          };
        }
        const cells = Array.isArray(rMap.cells)
          ? rMap.cells.map((c) => (c === null || c === undefined ? "" : String(c)))
          : [];
        rowItems.push({
          itemId,
          displayHint: "auto",
          highlights: [],
          cells,
          folderEntryIds: [],
          expandChildren: false,
          resolved: itemsById[itemId],
        });
      }
      if (rowItems.length > 0) {
        sections.push({
          id: `sec-legacy-${idx + 1}`,
          kind: "compare",
          title: asString(block.heading),
          displayHint: "auto",
          bullets: [],
          items: rowItems,
          compareFields,
          events: [],
          relations: [],
        });
      }
      continue;
    }
    if (type === "timeline") {
      const rawEvents = Array.isArray(block.events) ? block.events : [];
      const events: PresentationTimelineEvent[] = [];
      for (const rawEv of rawEvents) {
        const evMap = asRecord(rawEv);
        if (!evMap) continue;
        const label = asString(evMap.title ?? evMap.label);
        if (!label) continue;
        events.push({
          date: asRawString(evMap.dateLabel ?? evMap.date).trim(),
          label,
          note: asString(evMap.summary ?? evMap.note),
          itemId: asStringArray(evMap.itemIds)[0],
        });
      }
      if (events.length > 0) {
        sections.push({
          id: `sec-legacy-${idx + 1}`,
          kind: "timeline",
          title: asString(block.heading),
          displayHint: "auto",
          bullets: [],
          items: [],
          compareFields: [],
          events,
          relations: [],
        });
      }
      continue;
    }
    if (type === "relation_map") {
      const rawNodes = Array.isArray(block.nodes) ? block.nodes : [];
      const nodeToItem = new Map<string, string>();
      for (const rawNode of rawNodes) {
        const nMap = asRecord(rawNode);
        if (!nMap) continue;
        const id = asString(nMap.id);
        const itemId = asString(nMap.itemId);
        const label = asString(nMap.label);
        if (id && itemId && label) {
          nodeToItem.set(id, itemId);
          if (!itemsById[itemId]) {
            itemsById[itemId] = {
              itemId,
              title: label,
              primaryType: "note",
              tags: [],
              hasSecret: false,
            };
          }
        }
      }
      const rawEdges = Array.isArray(block.edges) ? block.edges : [];
      const relations: PresentationRelation[] = [];
      for (const rawEdge of rawEdges) {
        const eMap = asRecord(rawEdge);
        if (!eMap) continue;
        const fromId = nodeToItem.get(asString(eMap.from) ?? "");
        const toId = nodeToItem.get(asString(eMap.to) ?? "");
        if (!fromId || !toId) continue;
        relations.push({
          fromItemId: fromId,
          toItemId: toId,
          kind: asString(eMap.label),
        });
      }
      if (relations.length > 0) {
        sections.push({
          id: `sec-legacy-${idx + 1}`,
          kind: "relations",
          title: asString(block.heading),
          displayHint: "auto",
          bullets: [],
          items: [],
          compareFields: [],
          events: [],
          relations,
        });
      }
    }
  }

  if (sections.length === 0 && followups.length === 0) {
    return null;
  }
  return {
    schemaVersion: 2,
    title: asString(map.title),
    summary: asString(map.subtitle ?? map.summary),
    layoutHint: normalizeLayoutHint(map.layout),
    sections,
    followups,
    itemsById,
    folderEntriesById: {},
  };
}

/**
 * 安全解析来自核心流式事件或历史记录的 `presentation` JSON（支持 v2 与遗留 v1）。
 * 任何未知字段、孤立幻觉 id 或已下线的 `widget_slot` 都会被静默过滤。
 */
export function parseAgentPresentation(
  raw: unknown,
): AgentPresentation | null {
  const map = asRecord(raw);
  if (!map) {
    return null;
  }
  if (!Array.isArray(map.sections) && Array.isArray(map.blocks)) {
    return parseLegacyV1Blocks(map);
  }

  const itemsById: Record<string, VerifiedItemSummary> = {};
  const rawItemsMap = asRecord(map.itemsById);
  if (rawItemsMap) {
    for (const [key, val] of Object.entries(rawItemsMap)) {
      const parsed = parseVerifiedItem(val, key);
      if (parsed) {
        itemsById[parsed.itemId] = parsed;
      }
    }
  }

  const folderEntriesById: Record<string, VerifiedFolderEntry> = {};
  const rawEntriesMap = asRecord(map.folderEntriesById);
  if (rawEntriesMap) {
    for (const [key, val] of Object.entries(rawEntriesMap)) {
      const parsed = parseVerifiedFolderEntry(val, key);
      if (parsed) {
        folderEntriesById[parsed.entryId] = parsed;
      }
    }
  }

  const rawSections = Array.isArray(map.sections) ? map.sections : [];
  const sections: PresentationSection[] = [];
  for (let i = 0; i < rawSections.length; i += 1) {
    const parsed = parseV2Section(rawSections[i], i, itemsById);
    if (parsed) {
      sections.push(parsed);
    }
  }

  const followups = parseFollowups(map.followups);
  const title = asString(map.title);
  const summary = asString(map.summary ?? map.subtitle);
  if (sections.length === 0 && !summary && followups.length === 0) {
    return null;
  }

  return {
    schemaVersion: 2,
    title,
    summary,
    layoutHint: normalizeLayoutHint(map.layoutHint ?? map.layout_hint),
    sections,
    followups,
    itemsById,
    folderEntriesById,
  };
}

/** 合并同一次运行内先后触发的多份 `presentation` 载荷。 */
export function mergePresentationRecords(
  existing: Record<string, unknown> | undefined,
  incoming: Record<string, unknown>,
): Record<string, unknown> {
  if (!existing) {
    return incoming;
  }
  const existingSections = Array.isArray(existing.sections)
    ? existing.sections
    : [];
  const incomingSections = Array.isArray(incoming.sections)
    ? incoming.sections
    : [];
  if (existingSections.length > 0 || incomingSections.length > 0) {
    return {
      ...existing,
      ...incoming,
      schemaVersion: 2,
      title: incoming.title ?? existing.title,
      summary: incoming.summary ?? existing.summary,
      layoutHint: incoming.layoutHint ?? existing.layoutHint ?? "auto",
      sections: [...existingSections, ...incomingSections],
      followups: [
        ...(Array.isArray(existing.followups) ? existing.followups : []),
        ...(Array.isArray(incoming.followups) ? incoming.followups : []),
      ],
      itemsById: {
        ...(asRecord(existing.itemsById) ?? {}),
        ...(asRecord(incoming.itemsById) ?? {}),
      },
      folderEntriesById: {
        ...(asRecord(existing.folderEntriesById) ?? {}),
        ...(asRecord(incoming.folderEntriesById) ?? {}),
      },
    };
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
    blocks: [...existingBlocks, ...incomingBlocks],
  };
}
