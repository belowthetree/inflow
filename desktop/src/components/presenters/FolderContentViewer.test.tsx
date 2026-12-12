import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { DesktopBridge } from "../../bridge/DesktopBridge";
import type {
  FolderEntryDto,
  FolderSnapshotView,
  LibraryItem,
} from "../../bridge/types";
import { createBridgeStub } from "../../test/bridgeStub";
import { FolderContentViewer } from "./FolderContentViewer";
import { getPresenterMeta, resolvePresenterKind } from "./formatRegistry";

const FOLDER_ITEM_ID = "11111111-1111-4111-8111-111111111111";
const PROMOTED_ITEM_ID = "22222222-2222-4222-8222-222222222222";
const PREVIEW_ENTRY_ID = "33333333-3333-4333-8333-333333333333";

function makeFolderItem(): LibraryItem {
  return {
    id: FOLDER_ITEM_ID,
    title: "InfoWorld",
    primaryType: "folder",
    format: "folder",
    category: "文件夹",
    content: "# 文件夹：InfoWorld\n\n本地桌面知识库项目。",
    tags: ["rust", "desktop"],
    source: {
      kind: "folder",
      label: "InfoWorld",
      location: "E:\\Project\\InfoWorld",
    },
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    hasSecret: false,
    saveMode: "reference",
    createdAt: "2026-12-06T10:00:00Z",
    updatedAt: "2026-12-06T10:05:00Z",
    revision: 2,
  };
}

function makeSnapshot(
  overrides: Partial<FolderSnapshotView> = {},
): FolderSnapshotView {
  return {
    itemId: FOLDER_ITEM_ID,
    rootPath: "E:\\Project\\InfoWorld",
    health: "ok",
    hasSnapshot: true,
    snapshotId: "snap-1",
    revision: 2,
    fingerprint: "abc123",
    folderKind: "code_repo",
    scanStatus: "ready",
    totalFiles: 148,
    totalDirs: 24,
    totalBytes: 18_400_000,
    indexedFiles: 148,
    sampledFiles: 12,
    skippedIgnored: 3,
    skippedUnreadable: 0,
    maxDepthReached: 6,
    latestMtime: "2026-12-06T09:50:00Z",
    scannedAt: "2026-12-06T10:05:00Z",
    gitBranch: "main",
    techSignals: ["Rust", "React"],
    ignoredDirNames: ["target", "node_modules"],
    recent7dFiles: 19,
    recent30dFiles: 45,
    secretFilesSkipped: 1,
    formatBreakdown: [
      { family: "code", fileCount: 90, totalBytes: 10_000_000, ratio: 0.61 },
      { family: "doc", fileCount: 38, totalBytes: 4_200_000, ratio: 0.26 },
      { family: "image", fileCount: 20, totalBytes: 4_200_000, ratio: 0.13 },
    ],
    topExtensions: [{ extension: "rs", fileCount: 55, totalBytes: 6_000_000 }],
    topSubdirs: [
      { path: "crates", name: "crates", fileCount: 62, totalBytes: 7_500_000 },
    ],
    largestFiles: [
      {
        relativePath: "assets/arch.png",
        name: "arch.png",
        sizeBytes: 1_200_000,
        formatFamily: "image",
      },
    ],
    analysis: {
      overview: "这是一个基于 Tauri 与 Rust 的本地桌面信息库工程。",
      purpose: "用于集中收录、解析和语义检索多格式本地文件与文件夹。",
      structureNotes: [{ path: "crates/", role: "Rust 核心多 crate 工作区" }],
      keyFindings: ["默认本地存储并按需开启云端语义分析"],
      recommendedFiles: [
        { path: "README.md", reason: "项目总览与开发指南" },
      ],
    },
    ruleSummary: "包含 148 个文件的 Rust / React 代码项目。",
    diff: {
      addedCount: 2,
      removedCount: 0,
      modifiedCount: 1,
      sampleAdded: ["crates/inflow-core/src/folder.rs"],
      sampleRemoved: [],
      sampleModified: ["README.md"],
    },
    previewImages: [
      {
        entryId: PREVIEW_ENTRY_ID,
        relativePath: "assets/arch.png",
        name: "arch.png",
        sizeBytes: 1_200_000,
        extension: "png",
      },
    ],
    sampledEntries: [],
    ...overrides,
  };
}

const ROOT_ENTRIES: FolderEntryDto[] = [
  {
    id: "dir-crates",
    relativePath: "crates",
    parentPath: "",
    name: "crates",
    entryKind: "dir",
    formatFamily: "other",
    sizeBytes: 7_500_000,
    childCount: 2,
    depth: 1,
    importanceRank: 1,
    sampleStatus: "not_sampled",
    isPreviewableImage: false,
  },
  {
    id: "file-readme",
    relativePath: "README.md",
    parentPath: "",
    name: "README.md",
    entryKind: "file",
    extension: "md",
    formatFamily: "doc",
    sizeBytes: 4096,
    childCount: 0,
    mtime: "2026-12-06T09:00:00Z",
    depth: 1,
    importanceRank: 100,
    sampleStatus: "sampled",
    excerpt: "# InfoWorld\n先保存，再理解。",
    isPreviewableImage: false,
  },
  {
    id: "file-env",
    relativePath: ".env",
    parentPath: "",
    name: ".env",
    entryKind: "file",
    extension: "env",
    formatFamily: "other",
    sizeBytes: 256,
    childCount: 0,
    depth: 1,
    importanceRank: 0,
    sampleStatus: "skipped_secret",
    isPreviewableImage: false,
  },
];

describe("Folder presenter registry", () => {
  it("将文件夹解析为蓝色 fmt-folder 呈现器", () => {
    const kind = resolvePresenterKind({
      format: "folder",
      primaryType: "folder",
      sourceKind: "folder",
    });
    expect(kind).toBe("folder");
    const meta = getPresenterMeta(kind);
    expect(meta.tone).toBe("blue");
    expect(meta.accentClass).toBe("fmt-folder");
    expect(meta.badge).toBe("文件夹");
  });
});

describe("FolderContentViewer", () => {
  it("展示路径健康态、代表图片预览带与 Lightbox、AI 报告及懒加载目录树操作", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const openItemLocation = vi
      .fn<DesktopBridge["openItemLocation"]>()
      .mockResolvedValue(undefined);
    const promoteFolderFile = vi
      .fn<DesktopBridge["promoteFolderFile"]>()
      .mockResolvedValue({
        item: {
          ...makeFolderItem(),
          id: PROMOTED_ITEM_ID,
          title: "README.md",
          primaryType: "document",
          format: "markdown",
          source: { kind: "file", label: "README.md" },
        },
        jobId: "job-promote",
        alreadyPromoted: false,
      });
    const listFolderEntries = vi
      .fn<DesktopBridge["listFolderEntries"]>()
      .mockImplementation(async (input) => {
        if (input.parentPath === "crates") {
          return {
            snapshotId: "snap-1",
            total: 1,
            entries: [
              {
                id: "file-lib",
                relativePath: "crates/lib.rs",
                parentPath: "crates",
                name: "lib.rs",
                entryKind: "file",
                extension: "rs",
                formatFamily: "code",
                sizeBytes: 1200,
                childCount: 0,
                depth: 2,
                importanceRank: 80,
                sampleStatus: "sampled",
                excerpt: "pub fn hello() {}",
                isPreviewableImage: false,
              },
            ],
          };
        }
        return {
          snapshotId: "snap-1",
          total: ROOT_ENTRIES.length,
          entries: ROOT_ENTRIES,
        };
      });

    const bridge = createBridgeStub({
      getFolderSnapshot: vi
        .fn<DesktopBridge["getFolderSnapshot"]>()
        .mockResolvedValue(makeSnapshot()),
      listFolderEntries,
      openItemLocation,
      promoteFolderFile,
    });

    render(
      <FolderContentViewer
        bridge={bridge}
        item={makeFolderItem()}
        runtime="tauri"
        onOpenItem={onOpenItem}
      />,
    );

    // 1. 路径健康与 AI 语义分析报告
    expect(await screen.findByText("路径有效")).toBeInTheDocument();
    expect(screen.getByText("E:\\Project\\InfoWorld")).toBeInTheDocument();
    expect(screen.getByText("AI 语义分析")).toBeInTheDocument();
    expect(
      screen.getByText("这是一个基于 Tauri 与 Rust 的本地桌面信息库工程。"),
    ).toBeInTheDocument();
    expect(screen.getByText("已本地隔离 1 个敏感文件")).toBeInTheDocument();

    // 2. 代表性图片预览带与 Lightbox
    const thumbImg = screen.getByRole("img", { name: "arch.png" });
    expect(thumbImg.getAttribute("src")).toContain(
      `inflow-asset://localhost/folder-entry/${FOLDER_ITEM_ID}/${PREVIEW_ENTRY_ID}?thumb=1`,
    );
    await user.click(thumbImg.closest("button")!);
    expect(
      await screen.findByRole("dialog", { name: "图片预览：arch.png" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "关闭" }));

    // 3. 懒加载展开子目录
    const tree = await screen.findByRole("tree");
    const cratesBtn = await within(tree).findByRole("button", {
      name: /crates\//,
    });
    await user.click(cratesBtn);
    expect(await screen.findByText("lib.rs")).toBeInTheDocument();
    expect(listFolderEntries).toHaveBeenCalledWith(
      expect.objectContaining({ itemId: FOLDER_ITEM_ID, parentPath: "crates" }),
    );

    // 4. 点击敏感文件 .env，确认禁止单条收入
    await user.click(within(tree).getByRole("button", { name: /\.env/ }));
    expect(
      await screen.findByText("敏感文件已本地隔离，不支持单条收入"),
    ).toBeInTheDocument();

    // 5. 点击 README.md，触发单条收入并跳转查看新条目
    await user.click(within(tree).getByRole("button", { name: /README\.md/ }));
    expect(await screen.findByText(/先保存，再理解/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "单独收入信息库" }));
    expect(promoteFolderFile).toHaveBeenCalledWith({
      itemId: FOLDER_ITEM_ID,
      relativePath: "README.md",
    });
    const jumpBtn = await screen.findByRole("button", {
      name: /已入库 · 查看条目/,
    });
    await user.click(jumpBtn);
    expect(onOpenItem).toHaveBeenCalledWith(PROMOTED_ITEM_ID);
  });

  it("未完成首次扫描时展示 4 步进度轨道，路径失效时提供重新定位按钮", async () => {
    const user = userEvent.setup();
    const pickFolder = vi
      .fn<DesktopBridge["pickFolder"]>()
      .mockResolvedValue("D:\\Moved\\InfoWorld");
    const relocateFolder = vi
      .fn<DesktopBridge["relocateFolder"]>()
      .mockResolvedValue({
        item: makeFolderItem(),
        jobId: "job-rescan",
      });

    const bridge = createBridgeStub({
      getFolderSnapshot: vi
        .fn<DesktopBridge["getFolderSnapshot"]>()
        .mockResolvedValue(
          makeSnapshot({
            hasSnapshot: false,
            health: "missing",
            previewImages: [],
          }),
        ),
      pickFolder,
      relocateFolder,
    });

    render(
      <FolderContentViewer
        bridge={bridge}
        item={makeFolderItem()}
        runtime="tauri"
      />,
    );

    expect(await screen.findByText("原路径已失效")).toBeInTheDocument();
    expect(screen.getByText("正在后台分析文件夹")).toBeInTheDocument();
    expect(screen.getByText("2. 扫描目录与规模统计")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "重新定位路径" }));
    await waitFor(() =>
      expect(relocateFolder).toHaveBeenCalledWith({
        itemId: FOLDER_ITEM_ID,
        path: "D:\\Moved\\InfoWorld",
      }),
    );
  });
});
