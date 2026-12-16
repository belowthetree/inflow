import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import { describeError } from "../../bridge/DesktopBridge";
import type {
  BridgeRuntime,
  FolderEntryDto,
  FolderEntryPageDto,
  FolderHealth,
  FolderPreviewImageDto,
  FolderSnapshotView,
  LibraryItem,
} from "../../bridge/types";
import {
  FOLDER_FAMILY_LABELS,
  FOLDER_KIND_LABELS,
} from "../../bridge/types";
import { useRequestGuard } from "../../hooks/useAsyncResource";
import {
  dynamicLabelMap,
  formatNumberForLocale,
  t as translate,
  useI18n,
} from "../../i18n";
import {
  buildFolderEntryPreviewUrl,
  formatAssetSize,
} from "../../lib/assetUrl";
import { formatDateTime, formatShortDate } from "../../lib/format";
import { fileManagerLabel, isMacOS } from "../../lib/platform";
import { ErrorNotice } from "../ErrorNotice";
import { FolderCompositionBar, folderFamilyTone } from "./formatRegistry";

export interface FolderContentViewerProps {
  bridge: DesktopBridge;
  item: LibraryItem;
  runtime: BridgeRuntime;
  onOpenItem?: (itemId: string) => void;
  onItemUpdated?: (item: LibraryItem) => void;
  onJobsMutated?: () => void;
}

const TREE_PAGE_LIMIT = 100;
const POLL_INTERVAL_MS = 2500;
const MAX_POLL_TICKS = 24;

const HEALTH_META: Record<
  FolderHealth,
  {
    labelKey:
      | "presenter.folder.health.ok"
      | "presenter.folder.health.stale"
      | "presenter.folder.health.missing";
    dotClass: string;
  }
> = {
  ok: { labelKey: "presenter.folder.health.ok", dotClass: "is-ok" },
  stale_hint: { labelKey: "presenter.folder.health.stale", dotClass: "is-stale" },
  missing: { labelKey: "presenter.folder.health.missing", dotClass: "is-missing" },
};

const SAMPLE_STATUS_LABELS: Record<string, string> = dynamicLabelMap({
  sampled: "presenter.folder.sample.sampled",
  skipped_secret: "presenter.folder.sample.skippedSecret",
  skipped_binary: "presenter.folder.sample.skippedBinary",
  skipped_size: "presenter.folder.sample.skippedSize",
  parse_failed: "presenter.folder.sample.parseFailed",
  not_sampled: "presenter.folder.sample.notSampled",
});

const FAMILY_FILTER_OPTIONS = [
  { id: "", labelKey: "presenter.folder.filter.allTypes" },
  { id: "code", labelKey: "folderFamily.code" },
  { id: "doc", labelKey: "folderFamily.doc" },
  { id: "pdf", labelKey: "folderFamily.pdf" },
  { id: "data", labelKey: "folderFamily.data" },
  { id: "image", labelKey: "folderFamily.image" },
  { id: "media", labelKey: "folderFamily.media" },
  { id: "model3d", labelKey: "folderFamily.model3d" },
  { id: "archive", labelKey: "folderFamily.archive" },
  { id: "other", labelKey: "folderFamily.other" },
] as const;

const SORT_OPTIONS = [
  { id: "name", labelKey: "presenter.folder.sort.name" },
  { id: "size", labelKey: "presenter.folder.sort.size" },
  { id: "mtime", labelKey: "presenter.folder.sort.mtime" },
  { id: "importance", labelKey: "presenter.folder.sort.importance" },
] as const;

interface LightboxTarget {
  entryId: string;
  name: string;
  relativePath: string;
  sizeBytes: number;
}

function normalizeRelativeDir(path: string): string {
  return path.replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
}

/**
 * 文件夹条目专属查看器：
 * 1. 本机路径与实时健康状态条（打开 / 复制 / 重新扫描 / 失效重定位）；
 * 2. 代表性图片缩略图预览带 + Lightbox（基于 UUID 鉴权的受控协议）；
 * 3. 四列等宽规模指标 + 可交互的文件类型构成条；
 * 4. 渐进式分析报告（未完成时展示 4 步进度轨道，完成后展示 AI / 本地规则解读与推荐文件）；
 * 5. 可检索、可按类型/排序过滤的懒加载目录树与文件内联详情（定位 / 单条收入信息库）。
 */
export function FolderContentViewer({
  bridge,
  item,
  runtime,
  onOpenItem,
  onItemUpdated,
  onJobsMutated,
}: FolderContentViewerProps) {
  const { t, tPlural, locale } = useI18n();
  const snapshotGuard = useRequestGuard();
  const flatGuard = useRequestGuard();

  const [snapshot, setSnapshot] = useState<FolderSnapshotView | null>(null);
  const [snapshotState, setSnapshotState] = useState<
    "loading" | "ready" | "error"
  >("loading");
  const [snapshotError, setSnapshotError] = useState<string | null>(null);

  // 操作态反馈
  const [actionStatus, setActionStatus] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [rescanning, setRescanning] = useState(false);
  const [relocating, setRelocating] = useState(false);
  const [openingPath, setOpeningPath] = useState(false);
  const [copyState, setCopyState] = useState<"idle" | "copied" | "unavailable">(
    "idle",
  );
  const [promotingPath, setPromotingPath] = useState<string | null>(null);
  const [promotedLinks, setPromotedLinks] = useState<Record<string, string>>(
    {},
  );
  const [lightbox, setLightbox] = useState<LightboxTarget | null>(null);

  // 目录树与检索状态
  const [searchDraft, setSearchDraft] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [familyFilter, setFamilyFilter] = useState("");
  const [sortBy, setSortBy] = useState("name");
  const [scopedDir, setScopedDir] = useState<string | null>(null);
  const [expandedDirs, setExpandedDirs] = useState<Record<string, boolean>>({});
  const [treePages, setTreePages] = useState<
    Record<string, FolderEntryPageDto>
  >({});
  const [loadingParents, setLoadingParents] = useState<Record<string, boolean>>(
    {},
  );
  const [treeError, setTreeError] = useState<string | null>(null);
  const [flatPage, setFlatPage] = useState<FolderEntryPageDto | null>(null);
  const [flatLoading, setFlatLoading] = useState(false);
  const [selectedEntryPath, setSelectedEntryPath] = useState<string | null>(
    null,
  );

  // 轮询控制：L1 扫描中或用户点击重新扫描后，轻量拉取最新快照
  const [awaitingScan, setAwaitingScan] = useState(false);
  const pollTicksRef = useRef(0);
  const treeSectionRef = useRef<HTMLElement | null>(null);

  const isFlatMode =
    searchQuery.trim().length > 0 ||
    familyFilter.length > 0 ||
    sortBy !== "name" ||
    scopedDir !== null;

  // 切换条目时重置所有局部状态
  useEffect(() => {
    setSnapshot(null);
    setSnapshotState("loading");
    setSnapshotError(null);
    setActionStatus(null);
    setActionError(null);
    setCopyState("idle");
    setPromotingPath(null);
    setPromotedLinks({});
    setLightbox(null);
    setSearchDraft("");
    setSearchQuery("");
    setFamilyFilter("");
    setSortBy("name");
    setScopedDir(null);
    setExpandedDirs({});
    setTreePages({});
    setLoadingParents({});
    setTreeError(null);
    setFlatPage(null);
    setSelectedEntryPath(null);
    setAwaitingScan(false);
    pollTicksRef.current = 0;
  }, [item.id]);

  // 搜索防抖（180ms）
  useEffect(() => {
    const timer = window.setTimeout(() => {
      setSearchQuery(searchDraft.trim());
    }, 180);
    return () => window.clearTimeout(timer);
  }, [searchDraft]);

  // Lightbox Escape 关闭
  useEffect(() => {
    if (!lightbox) return;
    const handleKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setLightbox(null);
      }
    };
    window.addEventListener("keydown", handleKey, true);
    return () => window.removeEventListener("keydown", handleKey, true);
  }, [lightbox]);

  const loadSnapshot = useCallback(
    async (silent = false) => {
      const reqId = snapshotGuard.next();
      if (!silent) {
        setSnapshotState("loading");
        setSnapshotError(null);
      }
      try {
        const view = await bridge.getFolderSnapshot(item.id);
        if (!snapshotGuard.isCurrent(reqId)) return null;
        setSnapshot(view);
        setSnapshotState("ready");
        setSnapshotError(null);
        return view;
      } catch (err) {
        if (!snapshotGuard.isCurrent(reqId)) return null;
        if (!silent) {
          setSnapshotError(
            describeError(err, translate("presenter.folder.error.snapshot")),
          );
          setSnapshotState("error");
        }
        return null;
      }
    },
    [bridge, item.id, snapshotGuard],
  );

  // 首次读取或 revision 变化时刷新快照与目录树缓存
  useEffect(() => {
    setTreePages({});
    setExpandedDirs({});
    setFlatPage(null);
    void loadSnapshot(false);
  }, [item.id, item.revision, loadSnapshot]);

  // 未生成快照或用户刚触发重扫时，轻量轮询直到 L1 就绪
  useEffect(() => {
    const shouldPoll =
      awaitingScan || (snapshotState === "ready" && snapshot !== null && !snapshot.hasSnapshot);
    if (!shouldPoll) {
      pollTicksRef.current = 0;
      return;
    }
    const prevSnapshotId = snapshot?.snapshotId ?? null;
    const prevScannedAt = snapshot?.scannedAt ?? null;
    const timer = window.setInterval(() => {
      pollTicksRef.current += 1;
      if (pollTicksRef.current > MAX_POLL_TICKS) {
        setAwaitingScan(false);
        return;
      }
      void loadSnapshot(true).then(async (next) => {
        if (!next) return;
        const becameReady = !prevSnapshotId && next.hasSnapshot;
        const updatedScan =
          awaitingScan &&
          next.hasSnapshot &&
          (next.snapshotId !== prevSnapshotId || next.scannedAt !== prevScannedAt);
        if (becameReady || updatedScan) {
          setAwaitingScan(false);
          setTreePages({});
          setFlatPage(null);
          try {
            const refreshed = await bridge.getItem(item.id);
            if (refreshed) {
              onItemUpdated?.(refreshed);
            }
          } catch {
            // 快照本身已刷新，列表条目重读失败不覆盖快照。
          }
        }
      });
    }, POLL_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [
    awaitingScan,
    bridge,
    item.id,
    loadSnapshot,
    onItemUpdated,
    snapshot,
    snapshotState,
  ]);

  const loadTreeChildren = useCallback(
    async (parentPath: string, append = false) => {
      const existing = treePages[parentPath];
      const offset = append && existing ? existing.entries.length : 0;
      setLoadingParents((prev) => ({ ...prev, [parentPath]: true }));
      setTreeError(null);
      try {
        const page = await bridge.listFolderEntries({
          itemId: item.id,
          parentPath,
          sort: "name",
          limit: TREE_PAGE_LIMIT,
          offset,
        });
        setTreePages((prev) => {
          const prior = append ? prev[parentPath]?.entries ?? [] : [];
          return {
            ...prev,
            [parentPath]: {
              ...page,
              entries: [...prior, ...page.entries],
            },
          };
        });
      } catch (err) {
        setTreeError(describeError(err, translate("presenter.folder.error.entries")));
      } finally {
        setLoadingParents((prev) => ({ ...prev, [parentPath]: false }));
      }
    },
    [bridge, item.id, treePages],
  );

  // 快照就绪后自动加载根目录子节点
  useEffect(() => {
    if (!snapshot?.hasSnapshot || isFlatMode) {
      return;
    }
    if (treePages[""] || loadingParents[""]) {
      return;
    }
    void loadTreeChildren("");
  }, [snapshot?.hasSnapshot, snapshot?.snapshotId, isFlatMode, treePages, loadingParents, loadTreeChildren]);

  // 检索 / 过滤 / 排序 / 指定目录模式加载平铺列表
  const loadFlatEntries = useCallback(
    async (append = false) => {
      if (!snapshot?.hasSnapshot) return;
      const reqId = flatGuard.next();
      const offset = append && flatPage ? flatPage.entries.length : 0;
      setFlatLoading(true);
      setTreeError(null);
      try {
        const page = await bridge.listFolderEntries({
          itemId: item.id,
          ...(scopedDir !== null ? { parentPath: scopedDir } : {}),
          ...(searchQuery ? { search: searchQuery } : {}),
          ...(familyFilter ? { formatFamily: familyFilter } : {}),
          sort: sortBy,
          limit: TREE_PAGE_LIMIT,
          offset,
        });
        if (!flatGuard.isCurrent(reqId)) return;
        setFlatPage((prev) => {
          const prior = append && prev ? prev.entries : [];
          return {
            ...page,
            entries: [...prior, ...page.entries],
          };
        });
      } catch (err) {
        if (!flatGuard.isCurrent(reqId)) return;
        setTreeError(
          describeError(err, translate("presenter.folder.error.searchEntries")),
        );
      } finally {
        if (flatGuard.isCurrent(reqId)) {
          setFlatLoading(false);
        }
      }
    },
    [
      bridge,
      familyFilter,
      flatGuard,
      flatPage,
      item.id,
      scopedDir,
      searchQuery,
      snapshot?.hasSnapshot,
      sortBy,
    ],
  );

  useEffect(() => {
    if (!snapshot?.hasSnapshot || !isFlatMode) {
      return;
    }
    void loadFlatEntries(false);
    // 刻意不依赖 flatPage，避免加载后重复触发第 0 页。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    snapshot?.hasSnapshot,
    snapshot?.snapshotId,
    isFlatMode,
    searchQuery,
    familyFilter,
    sortBy,
    scopedDir,
    item.id,
  ]);

  const linkedByPath = useMemo(() => {
    const map = new Map<string, string>();
    for (const entry of snapshot?.sampledEntries ?? []) {
      if (entry.linkedItemId) {
        map.set(entry.relativePath, entry.linkedItemId);
      }
    }
    for (const page of Object.values(treePages)) {
      for (const entry of page.entries) {
        if (entry.linkedItemId) {
          map.set(entry.relativePath, entry.linkedItemId);
        }
      }
    }
    for (const entry of flatPage?.entries ?? []) {
      if (entry.linkedItemId) {
        map.set(entry.relativePath, entry.linkedItemId);
      }
    }
    for (const [path, linkedId] of Object.entries(promotedLinks)) {
      map.set(path, linkedId);
    }
    return map;
  }, [flatPage, promotedLinks, snapshot?.sampledEntries, treePages]);

  const handleOpenLocation = async (relativePath?: string) => {
    if (openingPath) return;
    setOpeningPath(true);
    setActionError(null);
    try {
      await bridge.openItemLocation({
        itemId: item.id,
        ...(relativePath ? { relativePath } : {}),
      });
    } catch (err) {
      setActionError(describeError(err, t("presenter.folder.error.openLocation")));
    } finally {
      setOpeningPath(false);
    }
  };

  const handleCopyPath = async () => {
    if (!snapshot?.rootPath) return;
    const clipboard = navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setCopyState("unavailable");
      return;
    }
    try {
      await clipboard.writeText(snapshot.rootPath);
      setCopyState("copied");
      window.setTimeout(() => setCopyState("idle"), 2500);
    } catch {
      setCopyState("unavailable");
    }
  };

  const handleRescan = async () => {
    if (rescanning) return;
    setRescanning(true);
    setActionError(null);
    setActionStatus(null);
    try {
      await bridge.rescanFolder(item.id);
      setActionStatus(t("presenter.folder.status.rescanQueued"));
      setAwaitingScan(true);
      pollTicksRef.current = 0;
      onJobsMutated?.();
    } catch (err) {
      setActionError(describeError(err, t("presenter.folder.error.rescan")));
    } finally {
      setRescanning(false);
    }
  };

  const handleRelocate = async () => {
    if (relocating) return;
    setRelocating(true);
    setActionError(null);
    setActionStatus(null);
    try {
      const picked = await bridge.pickFolder();
      if (!picked) {
        return;
      }
      await bridge.relocateFolder({ itemId: item.id, path: picked });
      setActionStatus(t("presenter.folder.status.relocated"));
      setAwaitingScan(true);
      pollTicksRef.current = 0;
      setTreePages({});
      setFlatPage(null);
      await loadSnapshot(true);
      const refreshed = await bridge.getItem(item.id);
      if (refreshed) {
        onItemUpdated?.(refreshed);
      }
      onJobsMutated?.();
    } catch (err) {
      setActionError(describeError(err, t("presenter.folder.error.relocate")));
    } finally {
      setRelocating(false);
    }
  };

  const handlePromoteFile = async (relativePath: string) => {
    if (promotingPath) return;
    setPromotingPath(relativePath);
    setActionError(null);
    setActionStatus(null);
    try {
      const result = await bridge.promoteFolderFile({
        itemId: item.id,
        relativePath,
      });
      const linkedId = result.item.id;
      setPromotedLinks((prev) => ({ ...prev, [relativePath]: linkedId }));
      setActionStatus(
        result.alreadyPromoted
          ? t("presenter.folder.status.alreadyPromoted", {
              title: result.item.title,
            })
          : t("presenter.folder.status.promoted", { title: result.item.title }),
      );
      onJobsMutated?.();
    } catch (err) {
      setActionError(describeError(err, t("presenter.folder.error.promote")));
    } finally {
      setPromotingPath(null);
    }
  };

  const handleToggleDir = (dirPath: string) => {
    const nextOpen = !expandedDirs[dirPath];
    setExpandedDirs((prev) => ({ ...prev, [dirPath]: nextOpen }));
    if (nextOpen && !treePages[dirPath] && !loadingParents[dirPath]) {
      void loadTreeChildren(dirPath);
    }
  };

  const jumpToDirectory = (rawDirPath: string) => {
    const normalized = normalizeRelativeDir(rawDirPath);
    setScopedDir(normalized);
    setSearchDraft("");
    setSearchQuery("");
    treeSectionRef.current?.scrollIntoView({
      behavior: "smooth",
      block: "nearest",
    });
  };

  const toggleFamilyFilter = (family: string) => {
    setFamilyFilter((current) => (current === family ? "" : family));
    treeSectionRef.current?.scrollIntoView({
      behavior: "smooth",
      block: "nearest",
    });
  };

  if (snapshotState === "loading" && !snapshot) {
    return (
      <section
        className="format-viewer folder-viewer"
        aria-label={t("presenter.folder.viewAria")}
        role="status"
      >
        <div className="folder-skeleton-lines">
          <span className="skeleton-line skeleton-line-short" />
          <span className="skeleton-line" />
          <span className="skeleton-line skeleton-line-medium" />
        </div>
      </section>
    );
  }

  if (snapshotState === "error" && !snapshot) {
    return (
      <section
        className="format-viewer folder-viewer"
        aria-label={t("presenter.folder.viewAria")}
      >
        <ErrorNotice
          compact
          message={snapshotError ?? t("presenter.folder.error.analysis")}
          onRetry={() => void loadSnapshot(false)}
        />
      </section>
    );
  }

  if (!snapshot) {
    return null;
  }

  const healthMeta = HEALTH_META[snapshot.health] ?? HEALTH_META.ok;
  const folderKindLabel = snapshot.folderKind
    ? (FOLDER_KIND_LABELS[snapshot.folderKind] ?? snapshot.folderKind)
    : t("presenter.folder.kindPending");
  const hasAnalysis = Boolean(snapshot.analysis);
  const diffTotal = snapshot.diff
    ? snapshot.diff.addedCount +
      snapshot.diff.removedCount +
      snapshot.diff.modifiedCount
    : 0;

  const renderFileInspector = (entry: FolderEntryDto) => {
    const linkedId = linkedByPath.get(entry.relativePath) ?? entry.linkedItemId;
    const isSecretSkipped = entry.sampleStatus === "skipped_secret";
    const sampleLabel =
      SAMPLE_STATUS_LABELS[entry.sampleStatus] ?? entry.sampleStatus;
    const promoting = promotingPath === entry.relativePath;
    const thumbUrl = entry.isPreviewableImage
      ? buildFolderEntryPreviewUrl(runtime, item.id, entry.id, {
          thumb: true,
          label: entry.name,
        })
      : null;

    return (
      <div className="folder-entry-inspector" data-testid="folder-entry-inspector">
        <div className="folder-inspector-meta">
          <code className="folder-inspector-relpath">{entry.relativePath}</code>
          <span>{formatAssetSize(entry.sizeBytes)}</span>
          {entry.mtime ? (
            <span>
              {t("presenter.folder.modifiedAt", {
                time: formatDateTime(entry.mtime),
              })}
            </span>
          ) : null}
          <span
            className={`folder-sample-pill is-${entry.sampleStatus}`}
          >
            {sampleLabel}
          </span>
        </div>

        {thumbUrl ? (
          <button
            type="button"
            className="folder-inspector-thumb-btn"
            onClick={() =>
              setLightbox({
                entryId: entry.id,
                name: entry.name,
                relativePath: entry.relativePath,
                sizeBytes: entry.sizeBytes,
              })
            }
          >
            <img
              src={thumbUrl}
              alt={entry.name}
              className="folder-inspector-thumb"
              loading="lazy"
            />
            <span>{t("presenter.folder.clickToZoom")}</span>
          </button>
        ) : null}

        {entry.excerpt ? (
          <pre className="folder-inspector-excerpt">{entry.excerpt}</pre>
        ) : null}

        <div className="folder-inspector-actions">
          <button
            type="button"
            className="ghost-button compact-btn"
            disabled={snapshot.health === "missing" || openingPath}
            onClick={() => void handleOpenLocation(entry.relativePath)}
          >
            {isMacOS()
              ? t("presenter.folder.revealInFileManager", {
                  fileManager: fileManagerLabel(),
                })
              : t("presenter.folder.locateInFileManager", {
                  fileManager: fileManagerLabel(),
                })}
          </button>

          {linkedId ? (
            <button
              type="button"
              className="primary-button compact-btn"
              onClick={() => onOpenItem?.(linkedId)}
            >
              {t("presenter.folder.savedViewItem")}
            </button>
          ) : isSecretSkipped ? (
            <span className="folder-secret-blocked-note">
              {t("presenter.folder.secretBlockedNote")}
            </span>
          ) : (
            <button
              type="button"
              className="ghost-button compact-btn"
              disabled={snapshot.health === "missing" || promoting}
              onClick={() => void handlePromoteFile(entry.relativePath)}
            >
              {promoting
                ? t("presenter.folder.saving")
                : t("presenter.folder.promoteFull")}
            </button>
          )}
        </div>
      </div>
    );
  };

  const renderTreeLevel = (parentPath: string, depth: number) => {
    const page = treePages[parentPath];
    const loading = Boolean(loadingParents[parentPath]);
    if (loading && !page) {
      return (
        <div
          className="folder-tree-status"
          style={{ paddingLeft: `${depth * 16 + 10}px` }}
        >
          {t("presenter.folder.tree.loading")}
        </div>
      );
    }
    if (!page || page.entries.length === 0) {
      return depth === 0 ? (
        <p className="folder-tree-empty">{t("presenter.folder.tree.emptyRoot")}</p>
      ) : (
        <div
          className="folder-tree-status"
          style={{ paddingLeft: `${depth * 16 + 10}px` }}
        >
          {t("presenter.folder.tree.emptyDir")}
        </div>
      );
    }

    return (
      <ul className="folder-tree-list" role={depth === 0 ? "tree" : "group"}>
        {page.entries.map((entry) => {
          const isDir = entry.entryKind === "dir";
          const isOpen = isDir && Boolean(expandedDirs[entry.relativePath]);
          const isSelected = !isDir && selectedEntryPath === entry.relativePath;
          const linkedId =
            linkedByPath.get(entry.relativePath) ?? entry.linkedItemId;
          const familyLabel =
            FOLDER_FAMILY_LABELS[entry.formatFamily] ?? entry.formatFamily;

          return (
            <li
              key={entry.id}
              className="folder-tree-node"
              role="treeitem"
              aria-expanded={isDir ? isOpen : undefined}
            >
              <button
                type="button"
                className={`folder-tree-row${isSelected ? " is-selected" : ""}${isDir ? " is-dir" : " is-file"}`}
                style={{ paddingLeft: `${depth * 16 + 8}px` }}
                onClick={() => {
                  if (isDir) {
                    handleToggleDir(entry.relativePath);
                  } else {
                    setSelectedEntryPath((cur) =>
                      cur === entry.relativePath ? null : entry.relativePath,
                    );
                  }
                }}
              >
                <span className="folder-tree-caret" aria-hidden="true">
                  {isDir ? (isOpen ? "▾" : "▸") : "·"}
                </span>
                <span className="folder-tree-name" title={entry.relativePath}>
                  {entry.name}
                  {isDir ? "/" : ""}
                </span>
                <span className="folder-tree-badges">
                  {isDir ? (
                    <span className="folder-tree-count">
                      {tPlural("presenter.common.entryCount", entry.childCount)}
                    </span>
                  ) : (
                    <>
                      <span
                        className={`folder-family-dot tone-${folderFamilyTone(entry.formatFamily)}`}
                        title={familyLabel}
                        aria-hidden="true"
                      />
                      {entry.sampleStatus === "sampled" ? (
                        <span className="folder-entry-tag">
                          {t("presenter.folder.sample.sampled")}
                        </span>
                      ) : entry.sampleStatus === "skipped_secret" ? (
                        <span className="folder-entry-tag is-secret">
                          {t("presenter.folder.badge.sensitive")}
                        </span>
                      ) : null}
                      {linkedId ? (
                        <span className="folder-entry-tag is-linked">
                          {t("presenter.folder.badge.saved")}
                        </span>
                      ) : null}
                    </>
                  )}
                  <span className="folder-tree-size">
                    {formatAssetSize(entry.sizeBytes)}
                  </span>
                </span>
              </button>

              {isDir && isOpen
                ? renderTreeLevel(entry.relativePath, depth + 1)
                : null}
              {!isDir && isSelected ? renderFileInspector(entry) : null}
            </li>
          );
        })}

        {page.entries.length < page.total ? (
          <li
            className="folder-tree-more"
            style={{ paddingLeft: `${depth * 16 + 24}px` }}
          >
            <button
              type="button"
              className="text-button"
              disabled={loading}
              onClick={() => void loadTreeChildren(parentPath, true)}
            >
              {loading
                ? t("presenter.action.loading")
                : t("presenter.folder.tree.loadMore", {
                    shown: page.entries.length,
                    total: page.total,
                  })}
            </button>
          </li>
        ) : null}
      </ul>
    );
  };

  return (
    <section
      className="format-viewer folder-viewer"
      aria-label={t("presenter.folder.mainAria")}
      data-testid="folder-content-viewer"
    >
      {/* 1. 路径与实时健康状态条 */}
      <div className="folder-path-card">
        <div className="folder-path-top">
          <span className="folder-health-pill">
            <span
              className={`folder-status-dot ${healthMeta.dotClass}`}
              aria-hidden="true"
            />
            <span>{t(healthMeta.labelKey)}</span>
          </span>
          <span className="folder-save-mode-tag">{t("saveMode.reference")}</span>
          {snapshot.scannedAt ? (
            <span className="folder-scanned-at">
              {t("presenter.folder.scannedAt", {
                time: formatDateTime(snapshot.scannedAt),
              })}
            </span>
          ) : null}
        </div>

        <code className="folder-root-path" title={snapshot.rootPath}>
          {snapshot.rootPath}
        </code>

        <div className="folder-path-actions">
          <button
            type="button"
            className="ghost-button compact-btn"
            disabled={snapshot.health === "missing" || openingPath}
            onClick={() => void handleOpenLocation()}
          >
            {t("presenter.folder.openFolder")}
          </button>
          <button
            type="button"
            className="ghost-button compact-btn"
            onClick={() => void handleCopyPath()}
          >
            {copyState === "copied"
              ? t("presenter.folder.pathCopied")
              : copyState === "unavailable"
                ? t("presenter.folder.copyUnavailable")
                : t("presenter.folder.copyPath")}
          </button>
          <button
            type="button"
            className="ghost-button compact-btn"
            disabled={rescanning || snapshot.health === "missing"}
            onClick={() => void handleRescan()}
          >
            {rescanning
              ? t("presenter.folder.submitting")
              : t("presenter.folder.rescan")}
          </button>
          {snapshot.health === "missing" && runtime === "tauri" ? (
            <button
              type="button"
              className="primary-button compact-btn"
              disabled={relocating}
              onClick={() => void handleRelocate()}
            >
              {relocating
                ? t("presenter.folder.relocating")
                : t("presenter.folder.relocatePath")}
            </button>
          ) : null}
        </div>

        {snapshot.health === "missing" ? (
          <div className="folder-missing-banner" role="alert">
            <strong>{t("presenter.folder.missingTitle")}</strong>
            <p>{t("presenter.folder.missingBody")}</p>
          </div>
        ) : null}

        {actionStatus ? (
          <p className="folder-action-status" role="status">
            {actionStatus}
          </p>
        ) : null}
        {actionError ? (
          <p className="field-error folder-action-error" role="alert">
            {actionError}
          </p>
        ) : null}
      </div>

      {/* 2. 代表性图片缩略图预览带（决策 #3） */}
      {snapshot.previewImages.length > 0 ? (
        <section
          className="folder-section"
          aria-label={t("presenter.folder.previewsAria")}
        >
          <div className="folder-section-header">
            <h3>{t("presenter.viewer.image.preview")}</h3>
            <span className="folder-section-meta">
              {tPlural(
                "presenter.folder.previewCount",
                snapshot.previewImages.length,
              )}
            </span>
          </div>
          <div className="folder-preview-strip">
            {snapshot.previewImages.map((img: FolderPreviewImageDto) => {
              const thumbUrl = buildFolderEntryPreviewUrl(
                runtime,
                item.id,
                img.entryId,
                { thumb: true, label: img.name },
              );
              return (
                <button
                  key={img.entryId}
                  type="button"
                  className="folder-preview-tile"
                  title={`${img.relativePath} · ${formatAssetSize(img.sizeBytes)}`}
                  onClick={() =>
                    setLightbox({
                      entryId: img.entryId,
                      name: img.name,
                      relativePath: img.relativePath,
                      sizeBytes: img.sizeBytes,
                    })
                  }
                >
                  <img src={thumbUrl} alt={img.name} loading="lazy" />
                  <span className="folder-preview-caption">{img.name}</span>
                </button>
              );
            })}
          </div>
        </section>
      ) : null}

      {/* 3. 未扫描完成时的 4 步渐进轨道 vs 已扫描后的规模指标 + 分析报告 + 目录树 */}
      {!snapshot.hasSnapshot ? (
        <section
          className="folder-section"
          aria-label={t("presenter.folder.progress.aria")}
        >
          <div className="folder-section-header">
            <h3>{t("presenter.folder.progress.title")}</h3>
            <span className="folder-section-meta">
              {t("presenter.folder.progress.subtitle")}
            </span>
          </div>
          <ol className="folder-progress-rail">
            <li className="is-done">
              <span className="folder-step-dot" aria-hidden="true" />
              <span>{t("presenter.folder.progress.step1")}</span>
            </li>
            <li className="is-active">
              <span className="folder-step-dot" aria-hidden="true" />
              <span>{t("presenter.folder.progress.step2")}</span>
            </li>
            <li className="is-pending">
              <span className="folder-step-dot" aria-hidden="true" />
              <span>{t("presenter.folder.progress.step3")}</span>
            </li>
            <li className="is-pending">
              <span className="folder-step-dot" aria-hidden="true" />
              <span>{t("presenter.folder.progress.step4")}</span>
            </li>
          </ol>
        </section>
      ) : (
        <>
          {/* 规模指标 4 列 + 技术栈信号 + 类型构成条 */}
          <section
            className="folder-section"
            aria-label={t("presenter.folder.metrics.aria")}
          >
            <div className="folder-metrics-grid">
              <div className="folder-metric-card">
                <span className="folder-metric-label">
                  {t("presenter.folder.metrics.totalFiles")}
                </span>
                <strong className="folder-metric-value">
                  {formatNumberForLocale(snapshot.totalFiles, locale)}
                </strong>
                <span className="folder-metric-sub">
                  {snapshot.skippedIgnored > 0
                    ? t("presenter.folder.metrics.indexedWithIgnored", {
                        indexed: formatNumberForLocale(
                          snapshot.indexedFiles,
                          locale,
                        ),
                        ignored: snapshot.skippedIgnored,
                      })
                    : t("presenter.folder.metrics.indexed", {
                        indexed: formatNumberForLocale(
                          snapshot.indexedFiles,
                          locale,
                        ),
                      })}
                </span>
              </div>
              <div className="folder-metric-card">
                <span className="folder-metric-label">
                  {t("presenter.folder.metrics.subdirs")}
                </span>
                <strong className="folder-metric-value">
                  {formatNumberForLocale(snapshot.totalDirs, locale)}
                </strong>
                <span className="folder-metric-sub">
                  {tPlural(
                    "presenter.folder.metrics.maxDepth",
                    snapshot.maxDepthReached,
                  )}
                </span>
              </div>
              <div className="folder-metric-card">
                <span className="folder-metric-label">
                  {t("presenter.folder.metrics.totalSize")}
                </span>
                <strong className="folder-metric-value">
                  {formatAssetSize(snapshot.totalBytes)}
                </strong>
                <span className="folder-metric-sub">{folderKindLabel}</span>
              </div>
              <div className="folder-metric-card">
                <span className="folder-metric-label">
                  {t("presenter.folder.metrics.lastActive")}
                </span>
                <strong className="folder-metric-value">
                  {snapshot.latestMtime
                    ? formatShortDate(snapshot.latestMtime)
                    : "—"}
                </strong>
                <span className="folder-metric-sub">
                  {t("presenter.folder.metrics.recentActivity", {
                    d7: snapshot.recent7dFiles,
                    d30: snapshot.recent30dFiles,
                  })}
                </span>
              </div>
            </div>

            {snapshot.gitBranch ||
            snapshot.techSignals.length > 0 ||
            snapshot.secretFilesSkipped > 0 ? (
              <div className="folder-signal-chips">
                {snapshot.gitBranch ? (
                  <span className="folder-signal-chip">
                    Git: {snapshot.gitBranch}
                  </span>
                ) : null}
                {snapshot.techSignals.map((signal) => (
                  <span key={signal} className="folder-signal-chip">
                    {signal}
                  </span>
                ))}
                {snapshot.secretFilesSkipped > 0 ? (
                  <span className="folder-signal-chip is-secret-info">
                    {tPlural(
                      "presenter.folder.secretFilesIsolated",
                      snapshot.secretFilesSkipped,
                    )}
                  </span>
                ) : null}
              </div>
            ) : null}

            {snapshot.truncatedReason ? (
              <p className="folder-truncated-note" role="status">
                {t("presenter.folder.truncatedNote", {
                  reason: snapshot.truncatedReason,
                })}
              </p>
            ) : null}

            {snapshot.formatBreakdown.length > 0 ? (
              <div className="folder-composition-block">
                <FolderCompositionBar
                  breakdown={snapshot.formatBreakdown}
                  activeFamily={familyFilter || null}
                  onSelectFamily={toggleFamilyFilter}
                />
                <div className="folder-comp-legend">
                  {snapshot.formatBreakdown.slice(0, 6).map((segment) => {
                    const label =
                      FOLDER_FAMILY_LABELS[segment.family] ?? segment.family;
                    const active = familyFilter === segment.family;
                    return (
                      <button
                        key={segment.family}
                        type="button"
                        className={`folder-legend-chip${active ? " is-active" : ""}`}
                        aria-pressed={active}
                        onClick={() => toggleFamilyFilter(segment.family)}
                      >
                        <span
                          className={`folder-family-dot tone-${folderFamilyTone(segment.family)}`}
                          aria-hidden="true"
                        />
                        <span>
                          {label} {Math.round(segment.ratio * 100)}%
                        </span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ) : null}
          </section>

          {/* 4. 分析报告区（AI 语义解读 / 本地规则分析） */}
          <section
            className="folder-section"
            aria-label={t("presenter.folder.report.aria")}
          >
            <div className="folder-section-header">
              <h3>{t("presenter.folder.report.title")}</h3>
              <span className="folder-analysis-badge">
                {hasAnalysis
                  ? t("presenter.folder.report.badgeAi")
                  : t("presenter.folder.report.badgeRule")}
              </span>
            </div>

            {snapshot.analysis ? (
              <div className="folder-analysis-body">
                <p className="folder-analysis-overview">
                  {snapshot.analysis.overview}
                </p>
                {snapshot.analysis.purpose ? (
                  <p className="folder-analysis-purpose">
                    <strong>{t("presenter.folder.report.purposeLabel")}</strong>
                    {snapshot.analysis.purpose}
                  </p>
                ) : null}
              </div>
            ) : snapshot.ruleSummary ? (
              <p className="folder-analysis-overview">{snapshot.ruleSummary}</p>
            ) : null}

            {diffTotal > 0 && snapshot.diff ? (
              <div className="folder-diff-banner" role="status">
                <strong>{t("presenter.folder.report.diffLabel")}</strong>
                <span>
                  {t("presenter.folder.report.diffSummary", {
                    added: snapshot.diff.addedCount,
                    modified: snapshot.diff.modifiedCount,
                    removed: snapshot.diff.removedCount,
                  })}
                </span>
              </div>
            ) : null}

            {snapshot.analysis &&
            snapshot.analysis.structureNotes.length > 0 ? (
              <div className="folder-subblock">
                <h4>{t("presenter.folder.report.structureNotes")}</h4>
                <ul className="folder-structure-list">
                  {snapshot.analysis.structureNotes.map((note) => (
                    <li key={note.path}>
                      <button
                        type="button"
                        className="folder-structure-link"
                        onClick={() => jumpToDirectory(note.path)}
                      >
                        <code>{note.path}</code>
                        <span>{note.role}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            ) : snapshot.topSubdirs.length > 0 ? (
              <div className="folder-subblock">
                <h4>{t("presenter.folder.report.topSubdirs")}</h4>
                <ul className="folder-structure-list">
                  {snapshot.topSubdirs.slice(0, 6).map((dir) => (
                    <li key={dir.path}>
                      <button
                        type="button"
                        className="folder-structure-link"
                        onClick={() => jumpToDirectory(dir.path)}
                      >
                        <code>{dir.path}/</code>
                        <span>
                          {tPlural("presenter.folder.filesAndSize", dir.fileCount, {
                            size: formatAssetSize(dir.totalBytes),
                          })}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}

            {snapshot.analysis && snapshot.analysis.keyFindings.length > 0 ? (
              <div className="folder-subblock">
                <h4>{t("presenter.folder.report.keyFindings")}</h4>
                <ul className="folder-findings-list">
                  {snapshot.analysis.keyFindings.map((finding, idx) => (
                    <li key={idx}>{finding}</li>
                  ))}
                </ul>
              </div>
            ) : null}

            {snapshot.analysis &&
            snapshot.analysis.recommendedFiles.length > 0 ? (
              <div className="folder-subblock">
                <h4>{t("presenter.folder.report.recommendedFiles")}</h4>
                <ul className="folder-rec-list">
                  {snapshot.analysis.recommendedFiles.map((rec) => {
                    const linkedId = linkedByPath.get(rec.path);
                    const promoting = promotingPath === rec.path;
                    return (
                      <li key={rec.path} className="folder-rec-item">
                        <div className="folder-rec-copy">
                          <code>{rec.path}</code>
                          <span>{rec.reason}</span>
                        </div>
                        <div className="folder-rec-actions">
                          <button
                            type="button"
                            className="text-button"
                            disabled={snapshot.health === "missing"}
                            onClick={() =>
                              void handleOpenLocation(rec.path)
                            }
                          >
                            {t("presenter.folder.locate")}
                          </button>
                          {linkedId ? (
                            <button
                              type="button"
                              className="text-button"
                              onClick={() => onOpenItem?.(linkedId)}
                            >
                              {t("presenter.folder.viewItem")}
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="text-button"
                              disabled={
                                snapshot.health === "missing" || promoting
                              }
                              onClick={() =>
                                void handlePromoteFile(rec.path)
                              }
                            >
                              {promoting
                                ? t("presenter.folder.saving")
                                : t("presenter.folder.promoteShort")}
                            </button>
                          )}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              </div>
            ) : snapshot.sampledEntries.length > 0 ? (
              <div className="folder-subblock">
                <h4>
                  {t("presenter.folder.report.sampledFiles", {
                    count: snapshot.sampledEntries.length,
                  })}
                </h4>
                <ul className="folder-rec-list">
                  {snapshot.sampledEntries.slice(0, 6).map((entry) => {
                    const linkedId =
                      linkedByPath.get(entry.relativePath) ??
                      entry.linkedItemId;
                    const promoting = promotingPath === entry.relativePath;
                    return (
                      <li key={entry.id} className="folder-rec-item">
                        <div className="folder-rec-copy">
                          <code>{entry.relativePath}</code>
                          <span>
                            {formatAssetSize(entry.sizeBytes)}
                            {entry.excerpt
                              ? ` · ${entry.excerpt.slice(0, 68)}`
                              : ""}
                          </span>
                        </div>
                        <div className="folder-rec-actions">
                          <button
                            type="button"
                            className="text-button"
                            disabled={snapshot.health === "missing"}
                            onClick={() =>
                              void handleOpenLocation(entry.relativePath)
                            }
                          >
                            {t("presenter.folder.locate")}
                          </button>
                          {linkedId ? (
                            <button
                              type="button"
                              className="text-button"
                              onClick={() => onOpenItem?.(linkedId)}
                            >
                              {t("presenter.folder.viewItem")}
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="text-button"
                              disabled={
                                snapshot.health === "missing" || promoting
                              }
                              onClick={() =>
                                void handlePromoteFile(entry.relativePath)
                              }
                            >
                              {promoting
                                ? t("presenter.folder.saving")
                                : t("presenter.folder.promoteShort")}
                            </button>
                          )}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              </div>
            ) : null}
          </section>

          {/* 5. 可检索、可懒加载的目录树浏览器 */}
          <section
            ref={treeSectionRef}
            className="folder-section folder-tree-section"
            aria-label={t("presenter.folder.tree.aria")}
          >
            <div className="folder-section-header">
              <h3>{t("presenter.folder.tree.title")}</h3>
              <span className="folder-section-meta">
                {isFlatMode && flatPage
                  ? tPlural("presenter.folder.tree.matchedCount", flatPage.total)
                  : tPlural(
                      "presenter.folder.tree.indexedFiles",
                      snapshot.indexedFiles,
                    )}
              </span>
            </div>

            <div className="folder-tree-toolbar">
              <input
                type="search"
                className="folder-tree-search"
                aria-label={t("presenter.folder.tree.searchAria")}
                placeholder={t("presenter.folder.tree.searchPlaceholder")}
                value={searchDraft}
                onChange={(event) => setSearchDraft(event.target.value)}
              />
              <select
                className="folder-tree-select"
                aria-label={t("presenter.folder.tree.filterAria")}
                value={familyFilter}
                onChange={(event) => setFamilyFilter(event.target.value)}
              >
                {FAMILY_FILTER_OPTIONS.map((opt) => (
                  <option key={opt.id || "all"} value={opt.id}>
                    {t(opt.labelKey)}
                  </option>
                ))}
              </select>
              <select
                className="folder-tree-select"
                aria-label={t("presenter.folder.tree.sortAria")}
                value={sortBy}
                onChange={(event) => setSortBy(event.target.value)}
              >
                {SORT_OPTIONS.map((opt) => (
                  <option key={opt.id} value={opt.id}>
                    {t(opt.labelKey)}
                  </option>
                ))}
              </select>
            </div>

            {scopedDir !== null || familyFilter || searchQuery || sortBy !== "name" ? (
              <div className="folder-active-filters">
                {scopedDir !== null ? (
                  <button
                    type="button"
                    className="active-filter-chip"
                    onClick={() => setScopedDir(null)}
                  >
                    {t("presenter.folder.tree.scopeChip", {
                      dir: scopedDir || "/",
                    })}
                  </button>
                ) : null}
                {familyFilter ? (
                  <button
                    type="button"
                    className="active-filter-chip"
                    onClick={() => setFamilyFilter("")}
                  >
                    {t("presenter.folder.tree.typeChip", {
                      type: FOLDER_FAMILY_LABELS[familyFilter] ?? familyFilter,
                    })}
                  </button>
                ) : null}
                <button
                  type="button"
                  className="active-filter-reset"
                  onClick={() => {
                    setScopedDir(null);
                    setFamilyFilter("");
                    setSearchDraft("");
                    setSearchQuery("");
                    setSortBy("name");
                  }}
                >
                  {t("presenter.folder.tree.resetTree")}
                </button>
              </div>
            ) : null}

            {treeError ? (
              <p className="field-error" role="alert">
                {treeError}
              </p>
            ) : null}

            <div className="folder-tree-viewport">
              {isFlatMode ? (
                flatLoading && !flatPage ? (
                  <div className="folder-tree-status">
                    {t("presenter.folder.tree.searching")}
                  </div>
                ) : !flatPage || flatPage.entries.length === 0 ? (
                  <p className="folder-tree-empty">
                    {t("presenter.folder.tree.noMatches")}
                  </p>
                ) : (
                  <ul className="folder-tree-list">
                    {flatPage.entries.map((entry) => {
                      const isDir = entry.entryKind === "dir";
                      const isSelected =
                        !isDir && selectedEntryPath === entry.relativePath;
                      const linkedId =
                        linkedByPath.get(entry.relativePath) ??
                        entry.linkedItemId;
                      return (
                        <li key={entry.id} className="folder-tree-node">
                          <button
                            type="button"
                            className={`folder-tree-row${isSelected ? " is-selected" : ""}${isDir ? " is-dir" : " is-file"}`}
                            onClick={() => {
                              if (isDir) {
                                jumpToDirectory(entry.relativePath);
                              } else {
                                setSelectedEntryPath((cur) =>
                                  cur === entry.relativePath
                                    ? null
                                    : entry.relativePath,
                                );
                              }
                            }}
                          >
                            <span
                              className="folder-tree-caret"
                              aria-hidden="true"
                            >
                              {isDir ? "▸" : "·"}
                            </span>
                            <span
                              className="folder-tree-name"
                              title={entry.relativePath}
                            >
                              {entry.relativePath}
                              {isDir ? "/" : ""}
                            </span>
                            <span className="folder-tree-badges">
                              {isDir ? (
                                <span className="folder-tree-count">
                                  {tPlural("presenter.common.entryCount", entry.childCount)}
                                </span>
                              ) : (
                                <>
                                  <span
                                    className={`folder-family-dot tone-${folderFamilyTone(entry.formatFamily)}`}
                                    aria-hidden="true"
                                  />
                                  {linkedId ? (
                                    <span className="folder-entry-tag is-linked">
                                      {t("presenter.folder.badge.saved")}
                                    </span>
                                  ) : null}
                                </>
                              )}
                              <span className="folder-tree-size">
                                {formatAssetSize(entry.sizeBytes)}
                              </span>
                            </span>
                          </button>
                          {!isDir && isSelected
                            ? renderFileInspector(entry)
                            : null}
                        </li>
                      );
                    })}
                    {flatPage.entries.length < flatPage.total ? (
                      <li className="folder-tree-more">
                        <button
                          type="button"
                          className="text-button"
                          disabled={flatLoading}
                          onClick={() => void loadFlatEntries(true)}
                        >
                          {flatLoading
                            ? t("presenter.action.loading")
                            : t("presenter.folder.tree.loadMore", {
                                shown: flatPage.entries.length,
                                total: flatPage.total,
                              })}
                        </button>
                      </li>
                    ) : null}
                  </ul>
                )
              ) : (
                renderTreeLevel("", 0)
              )}
            </div>
          </section>
        </>
      )}

      {/* 代表性图片 Lightbox */}
      {lightbox ? (
        <div
          className="format-lightbox-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label={t("presenter.viewer.image.lightboxAria", {
            name: lightbox.name,
          })}
          onClick={() => setLightbox(null)}
        >
          <div
            className="format-lightbox-content"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="format-lightbox-bar">
              <div className="folder-lightbox-meta">
                <strong>{lightbox.name}</strong>
                <span>
                  {lightbox.relativePath} · {formatAssetSize(lightbox.sizeBytes)}
                </span>
              </div>
              <div className="folder-lightbox-actions">
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  disabled={snapshot.health === "missing"}
                  onClick={() => void handleOpenLocation(lightbox.relativePath)}
                >
                  {t("presenter.folder.locateFile")}
                </button>
                {linkedByPath.get(lightbox.relativePath) ? (
                  <button
                    type="button"
                    className="primary-button compact-btn"
                    onClick={() => {
                      const targetId = linkedByPath.get(lightbox.relativePath);
                      setLightbox(null);
                      if (targetId) {
                        onOpenItem?.(targetId);
                      }
                    }}
                  >
                    {t("presenter.folder.viewItem")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="ghost-button compact-btn"
                    disabled={
                      snapshot.health === "missing" ||
                      promotingPath === lightbox.relativePath
                    }
                    onClick={() =>
                      void handlePromoteFile(lightbox.relativePath)
                    }
                  >
                    {promotingPath === lightbox.relativePath
                      ? t("presenter.folder.saving")
                      : t("presenter.folder.promoteShort")}
                  </button>
                )}
                <button
                  type="button"
                  className="ghost-button compact-btn"
                  onClick={() => setLightbox(null)}
                >
                  {t("presenter.action.close")}
                </button>
              </div>
            </div>
            <img
              src={buildFolderEntryPreviewUrl(
                runtime,
                item.id,
                lightbox.entryId,
                { thumb: false, label: lightbox.name },
              )}
              alt={lightbox.name}
              className="format-lightbox-img"
            />
          </div>
        </div>
      ) : null}
    </section>
  );
}
