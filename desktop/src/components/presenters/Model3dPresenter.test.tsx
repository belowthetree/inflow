import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { HybridSearchHit, LibraryItem } from "../../bridge/types";
import { buildSnapshotPreviewUrl } from "../../lib/assetUrl";
import { FormatContentViewer } from "./FormatContentViewer";
import {
  HitPresenterCard,
  getPresenterMeta,
  resolvePresenterKind,
} from "./formatRegistry";

const ITEM_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a3d";
const PRIMARY_SNAP_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19b01";
const SHEET_SNAP_ID = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19b02";

function makeModelItem(overrides: Partial<LibraryItem> = {}): LibraryItem {
  return {
    id: ITEM_ID,
    title: "titan_mech.fbx",
    primaryType: "model_3d",
    content: "# titan_mech.fbx\n\n## 模型概览\n- 格式：FBX 7.4 (Binary)",
    tags: ["机甲"],
    category: "3D 模型",
    format: "model_3d",
    source: {
      kind: "file",
      label: "titan_mech.fbx",
      location: "E:\\Assets\\titan_mech.fbx",
    },
    securityLevel: "normal",
    cloudPolicy: "local_only",
    hasSecret: false,
    saveMode: "managed",
    assetPreview: {
      assetId: "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a99",
      mimeType: "model/vnd.autodesk.fbx",
      originalName: "titan_mech.fbx",
      sizeBytes: 2_450_000,
      previewKind: "model3d",
    },
    snapshotPreview: {
      snapshotId: PRIMARY_SNAP_ID,
      role: "primary",
      kind: "model_3d",
      mimeType: "image/png",
      width: 640,
      height: 640,
      sizeBytes: 120_000,
    },
    snapshots: [
      {
        snapshotId: PRIMARY_SNAP_ID,
        role: "primary",
        kind: "model_3d",
        mimeType: "image/png",
        width: 640,
        height: 640,
        sizeBytes: 120_000,
      },
      {
        snapshotId: SHEET_SNAP_ID,
        role: "contact_sheet",
        kind: "model_3d",
        mimeType: "image/png",
        width: 640,
        height: 640,
        sizeBytes: 145_000,
      },
    ],
    modelSummary: {
      modelFormat: "FBX 7.4 (Binary)",
      meshCount: 4,
      vertexCount: 12_480,
      triangleCount: 8_320,
      materialCount: 3,
      textureCount: 2,
      embeddedTextureCount: 2,
      boneCount: 24,
      animationCount: 2,
      dimensions: [1.8, 2.4, 1.1],
      generator: "Blender 4.2",
      renderer: "builtin-software",
    },
    createdAt: "2026-12-08T00:00:00Z",
    updatedAt: "2026-12-08T00:00:00Z",
    revision: 1,
    ...overrides,
  };
}

function makeModelHit(overrides: Partial<HybridSearchHit> = {}): HybridSearchHit {
  return {
    itemId: ITEM_ID,
    documentId: "doc-1",
    chunkId: "chunk-1",
    title: "titan_mech.fbx",
    primaryType: "model_3d",
    category: "3D 模型",
    tags: ["机甲"],
    snippet: "FBX 7.4 (Binary) · TitanMech · TitaniumCoat",
    score: 0.92,
    updatedAt: "2026-12-08T00:00:00Z",
    sourceLocator: null,
    cloudPolicy: "local_only",
    securityLevel: "normal",
    format: "model_3d",
    sourceKind: "file",
    hasSecret: false,
    assetPreview: {
      assetId: "asset-1",
      mimeType: "model/vnd.autodesk.fbx",
      originalName: "titan_mech.fbx",
      sizeBytes: 2_450_000,
      previewKind: "model3d",
    },
    snapshotPreview: {
      snapshotId: PRIMARY_SNAP_ID,
      role: "primary",
      kind: "model_3d",
      mimeType: "image/png",
      width: 640,
      height: 640,
      sizeBytes: 120_000,
    },
    modelSummary: {
      modelFormat: "FBX 7.4 (Binary)",
      meshCount: 4,
      vertexCount: 12_480,
      triangleCount: 8_320,
      materialCount: 3,
      textureCount: 2,
      embeddedTextureCount: 2,
      boneCount: 24,
      animationCount: 2,
      dimensions: [1.8, 2.4, 1.1],
    },
    ...overrides,
  };
}

describe("3D 模型快照呈现与受控 URL", () => {
  it("resolves model_3d presenter kind with blue tone", () => {
    expect(
      resolvePresenterKind({
        primaryType: "model_3d",
        format: "model_3d",
        previewKind: "model3d",
      }),
    ).toBe("model3d");
    const meta = getPresenterMeta("model3d");
    expect(meta.badge).toBe("3D 模型");
    expect(meta.tone).toBe("blue");
  });

  it("builds controlled snapshot URLs in tauri and offline SVG in mock", () => {
    const tauriUrl = buildSnapshotPreviewUrl("tauri", ITEM_ID, PRIMARY_SNAP_ID, {
      thumb: true,
    });
    expect(tauriUrl).toContain(`/snapshot/${ITEM_ID}/${PRIMARY_SNAP_ID}?thumb=1`);

    const mockUrl = buildSnapshotPreviewUrl("mock", ITEM_ID, PRIMARY_SNAP_ID, {
      label: "titan_mech.fbx",
    });
    expect(mockUrl.startsWith("data:image/svg+xml;charset=utf-8,")).toBe(true);
  });

  it("renders snapshot thumbnail and model badge on search hit cards", () => {
    const onSelect = vi.fn();
    render(
      <HitPresenterCard
        hit={makeModelHit()}
        runtime="tauri"
        variant="list"
        onSelect={onSelect}
      />,
    );

    const img = screen.getByRole("img", { name: "titan_mech.fbx" });
    expect(img.getAttribute("src")).toContain(
      `/snapshot/${ITEM_ID}/${PRIMARY_SNAP_ID}?thumb=1`,
    );
    expect(screen.getByText(/FBX 7\.4 \(Binary\) · 8,320 面/)).toBeTruthy();
  });

  it("shows pending indicator when 3D snapshot is not generated yet", () => {
    render(
      <HitPresenterCard
        hit={makeModelHit({
          snapshotPreview: undefined,
          modelSummary: undefined,
        })}
        runtime="tauri"
        variant="list"
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText("快照生成中…")).toBeTruthy();
  });

  it("switches primary and contact sheet snapshots and opens/closes lightbox", () => {
    render(<FormatContentViewer item={makeModelItem()} runtime="tauri" />);

    const img = screen.getByRole("img", { name: "titan_mech.fbx 3D 快照" });
    expect(img.getAttribute("src")).toContain(
      `/snapshot/${ITEM_ID}/${PRIMARY_SNAP_ID}`,
    );
    expect(screen.getByText("8,320 面")).toBeTruthy();
    expect(screen.getByText("3 材质")).toBeTruthy();
    expect(screen.getByText("2 动画")).toBeTruthy();
    expect(screen.getByText("1.8 × 2.4 × 1.1 m")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "四视图" }));
    expect(img.getAttribute("src")).toContain(
      `/snapshot/${ITEM_ID}/${SHEET_SNAP_ID}`,
    );

    fireEvent.click(screen.getByRole("button", { name: "放大查看" }));
    expect(
      screen.getByRole("dialog", { name: "3D 模型快照：titan_mech.fbx" }),
    ).toBeTruthy();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(
      screen.queryByRole("dialog", { name: "3D 模型快照：titan_mech.fbx" }),
    ).toBeNull();
  });

  it("renders graceful empty stage when snapshot rendering was disabled", () => {
    render(
      <FormatContentViewer
        item={makeModelItem({ snapshotPreview: undefined, snapshots: [] })}
        runtime="tauri"
      />,
    );
    expect(screen.getByText(/暂未生成视觉快照/)).toBeTruthy();
    expect(screen.getByText("8,320 面")).toBeTruthy();
  });
});
