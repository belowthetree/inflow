import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { DEFAULT_PARSING_SETTINGS } from "../bridge/types";
import type { LibraryItem } from "../bridge/types";
import { ItemDetail } from "../components/ItemDetail";
import { CategorySidebar } from "../components/library-workspace/CategorySidebar";
import { OnboardingDepsStep } from "../components/onboarding/OnboardingDepsStep";
import { ParsingSettingsSection } from "../components/settings/ParsingSettingsSection";
import { TEST_EMBEDDING_PAGE } from "../test/bridgeStub";
import whisperCatalog from "../test/fixtures/whisper-catalog.json";
import { applyLocaleSettingsSnapshot } from "./index";

function setEnglish() {
  applyLocaleSettingsSnapshot({
    preference: "en",
    resolved: "en",
    systemLocale: "en",
    aiOutputLanguage: "follow_content",
  });
}

function makeItem(): LibraryItem {
  return {
    id: "item-1",
    title: "Weekly sync",
    primaryType: "note",
    category: "笔记",
    tags: ["会议", "custom"],
    content: "Notes from weekly sync",
    source: {
      kind: "text",
      label: "划词添加",
      labelKind: "selection_popup",
    },
    securityLevel: "normal",
    cloudPolicy: "cloud_allowed",
    hasSecret: false,
    saveMode: "inline",
    format: "text",
    revision: 3,
    createdAt: "2026-01-01T00:00:00Z",
    updatedAt: "2026-01-01T00:00:00Z",
  };
}

describe("Phase 3 UI localization wiring", () => {
  it("CategorySidebar shows English labels under en while emitting canonical category keys", async () => {
    act(() => {
      setEnglish();
    });
    const user = userEvent.setup();
    const onSelect = vi.fn();
    render(
      <CategorySidebar
        categories={[
          { name: "笔记", count: 4 },
          { name: "Travel", count: 2 },
        ]}
        state="ready"
        error={null}
        selected="笔记"
        totalCount={null}
        onSelect={onSelect}
        onRetry={vi.fn()}
      />,
    );

    const notesBtn = screen.getByRole("button", { name: /Notes/ });
    expect(notesBtn).toHaveAttribute("aria-pressed", "true");
    await user.click(notesBtn);
    expect(onSelect).toHaveBeenCalledWith("笔记");

    await user.click(screen.getByRole("button", { name: /Travel/ }));
    expect(onSelect).toHaveBeenCalledWith("Travel");
  });

  it("ItemDetail displays localized category/tag/source under en and submits canonical keys on save", async () => {
    act(() => {
      setEnglish();
    });
    const user = userEvent.setup();
    const item = makeItem();
    const onUpdateItem = vi.fn().mockResolvedValue({
      ...item,
      category: "文档",
      tags: ["需求", "custom"],
      revision: 4,
    });

    render(
      <ItemDetail
        item={item}
        state="ready"
        error={null}
        runtime="tauri"
        editable
        onRetry={vi.fn()}
        onUpdateItem={onUpdateItem}
      />,
    );

    expect(screen.getByText("Notes")).toBeInTheDocument();
    expect(screen.getByText("#meeting")).toBeInTheDocument();
    expect(screen.getByText("Selection capture")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Edit/ }));
    const categoryInput = screen.getByRole("textbox", { name: "Category" });
    const tagsInput = screen.getByRole("textbox", {
      name: "Tags (space-separated)",
    });
    expect(categoryInput).toHaveValue("Notes");
    expect(tagsInput).toHaveValue("meeting custom");

    await user.clear(categoryInput);
    await user.type(categoryInput, "Documents");
    await user.clear(tagsInput);
    await user.type(tagsInput, "prd custom");
    await user.click(screen.getByRole("button", { name: "Save" }));

    expect(onUpdateItem).toHaveBeenCalledWith({
      itemId: "item-1",
      expectedRevision: 3,
      category: "文档",
      tags: ["需求", "custom"],
    });
  });

  it("ParsingSettingsSection shows the ASR auto hint only under en when asrLanguage is zh and applies auto on click", async () => {
    const user = userEvent.setup();
    const onSave = vi.fn().mockResolvedValue(undefined);
    const onNotice = vi.fn();
    const whisperForm = {
      activeProfileId: "small",
      onSelectProfile: vi.fn(),
      modelPathDraft: "",
      onModelPathChange: vi.fn(),
      modelPickerError: null,
      onPickModel: vi.fn(),
    };
    const whisper = {
      status: null,
      state: "ready" as const,
      error: null,
      busy: false,
      progress: null,
      notice: null,
      refresh: vi.fn(),
      download: vi.fn(),
      cancelDownload: vi.fn(),
      usePath: vi.fn(),
      importModel: vi.fn(),
    };

    const { rerender } = render(
      <ParsingSettingsSection
        active
        settings={{ ...DEFAULT_PARSING_SETTINGS, asrLanguage: "zh" }}
        status={null}
        state="ready"
        error={null}
        saving={false}
        notice={null}
        onNotice={onNotice}
        onSave={onSave}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
        whisper={whisper}
        whisperForm={whisperForm}
      />,
    );
    expect(screen.queryByTestId("asr-non-zh-hint")).toBeNull();

    act(() => {
      setEnglish();
    });
    rerender(
      <ParsingSettingsSection
        active
        settings={{ ...DEFAULT_PARSING_SETTINGS, asrLanguage: "zh" }}
        status={null}
        state="ready"
        error={null}
        saving={false}
        notice={null}
        onNotice={onNotice}
        onSave={onSave}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
        whisper={whisper}
        whisperForm={whisperForm}
      />,
    );

    const hint = screen.getByTestId("asr-non-zh-hint");
    await user.click(within(hint).getByRole("button", { name: "Switch to auto" }));
    expect(onSave).toHaveBeenCalledWith({
      ...DEFAULT_PARSING_SETTINGS,
      asrLanguage: "auto",
    });
    expect(screen.queryByTestId("asr-non-zh-hint")).toBeNull();
  });

  it("OnboardingDepsStep ranks bge-m3 first, translates Whisper options, and shows ASR auto hint under en", async () => {
    act(() => {
      setEnglish();
    });
    const user = userEvent.setup();
    const saveParsing = vi.fn().mockResolvedValue(undefined);

    const { container } = render(
      <OnboardingDepsStep
        embedding={{
          page: structuredClone(TEST_EMBEDDING_PAGE),
          state: "ready",
          error: null,
          saving: false,
          downloading: false,
          progress: null,
          rebuilding: false,
          rebuildProgress: null,
          notice: null,
          setNotice: vi.fn(),
          save: vi.fn(),
          download: vi.fn(),
          cancelDownload: vi.fn(),
          deleteModel: vi.fn(),
          verifyModel: vi.fn(),
          rebuild: vi.fn(),
          refresh: vi.fn(),
        }}
        whisper={{
          status: {
            engine: "whisper-cli",
            mode: "auto",
            configured: false,
            available: false,
            detail: "not configured",
            model: null,
            profiles: structuredClone(whisperCatalog),
          },
          state: "ready",
          error: null,
          busy: false,
          progress: null,
          notice: null,
          refresh: vi.fn(),
          download: vi.fn(),
          cancelDownload: vi.fn(),
          usePath: vi.fn(),
          importModel: vi.fn(),
        }}
        parsing={{
          settings: { ...DEFAULT_PARSING_SETTINGS, asrLanguage: "zh" },
          saving: false,
          save: saveParsing,
        }}
        mock={false}
        onRefresh={vi.fn()}
      />,
    );

    const items = [...container.querySelectorAll<HTMLElement>("[data-model-id]")];
    expect(items.map((el) => el.dataset.modelId)).toEqual([
      "bge-m3",
      "bge-small-zh-v1.5",
      "all-MiniLM-L6-v2",
    ]);
    expect(
      screen.getByRole("option", { name: "tiny (75 MiB, fallback, fastest)" }),
    ).toBeInTheDocument();

    const hint = screen.getByTestId("onboarding-asr-non-zh-hint");
    await user.click(within(hint).getByRole("button", { name: "Switch to auto" }));
    expect(saveParsing).toHaveBeenCalledWith({
      ...DEFAULT_PARSING_SETTINGS,
      asrLanguage: "auto",
    });
  });
});
