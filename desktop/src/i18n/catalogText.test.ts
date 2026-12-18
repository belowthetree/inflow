import { describe, expect, it } from "vitest";
import pipelineDefinitions from "../test/fixtures/pipeline-definitions.json";
import whisperCatalog from "../test/fixtures/whisper-catalog.json";
import {
  displayCategory,
  displayEmbeddingModel,
  displayProviderDefaultLabel,
  displaySourceLabel,
  displayStageDescription,
  displayStageName,
  displayStageOptionDescription,
  displayStageOptionLabel,
  displayTag,
  displayWhisperProfileLabel,
  normalizeCategoryInput,
  normalizeTagInput,
  normalizeTagsInput,
  sortEmbeddingModelsForLocale,
} from "./index";

const CJK_RE = /[\u4e00-\u9fff]/;

describe("catalogText display and normalization", () => {
  it("matches all 5 pipeline stages and 17 options verbatim in zh-CN and translates them in en", () => {
    expect(pipelineDefinitions).toHaveLength(5);
    let optionCount = 0;

    for (const stage of pipelineDefinitions) {
      expect(displayStageName(stage.id, stage.name, "zh-CN")).toBe(stage.name);
      expect(displayStageDescription(stage.id, stage.description, "zh-CN")).toBe(
        stage.description,
      );

      const enName = displayStageName(stage.id, stage.name, "en");
      const enDesc = displayStageDescription(stage.id, stage.description, "en");
      expect(enName.length).toBeGreaterThan(0);
      expect(enDesc.length).toBeGreaterThan(0);
      expect(CJK_RE.test(enName)).toBe(false);
      expect(CJK_RE.test(enDesc)).toBe(false);

      for (const option of stage.options) {
        optionCount += 1;
        expect(
          displayStageOptionLabel(stage.id, option.key, option.label, "zh-CN"),
        ).toBe(option.label);
        expect(
          displayStageOptionDescription(
            stage.id,
            option.key,
            option.description,
            "zh-CN",
          ),
        ).toBe(option.description);

        const enOptLabel = displayStageOptionLabel(
          stage.id,
          option.key,
          option.label,
          "en",
        );
        const enOptDesc = displayStageOptionDescription(
          stage.id,
          option.key,
          option.description,
          "en",
        );
        expect(CJK_RE.test(enOptLabel)).toBe(false);
        expect(CJK_RE.test(enOptDesc)).toBe(false);
      }
    }

    expect(optionCount).toBe(17);
    expect(displayStageName("unknown_stage", "Custom", "en")).toBe("Custom");
    expect(displayStageName("", null, "zh-CN")).toBe("未命名工序");
    expect(displayStageName("", null, "en")).toBe("Unnamed stage");
  });

  it("sorts and badges built-in embedding models by locale without mutating input", () => {
    const entries = [
      { id: "bge-small-zh-v1.5", name: "BGE Small 中文", description: "d1", languages: "中文" },
      { id: "bge-m3", name: "BGE-M3 多语", description: "d2", languages: "多语" },
      { id: "all-MiniLM-L6-v2", name: "MiniLM 英文", description: "d3", languages: "英文" },
    ];

    expect(sortEmbeddingModelsForLocale(entries, "zh-CN").map((e) => e.id)).toEqual([
      "bge-small-zh-v1.5",
      "bge-m3",
      "all-MiniLM-L6-v2",
    ]);
    expect(sortEmbeddingModelsForLocale(entries, "en").map((e) => e.id)).toEqual([
      "bge-m3",
      "bge-small-zh-v1.5",
      "all-MiniLM-L6-v2",
    ]);
    expect(entries[0]!.id).toBe("bge-small-zh-v1.5");

    expect(displayEmbeddingModel(entries[0]!, "zh-CN")).toMatchObject({
      badge: "recommended",
      badgeLabel: "推荐",
    });
    expect(displayEmbeddingModel(entries[1]!, "en")).toMatchObject({
      badge: "recommended",
      badgeLabel: "Recommended",
    });
    expect(displayEmbeddingModel(entries[2]!, "en")).toMatchObject({
      badge: "lightweight",
      badgeLabel: "Lightweight English",
    });

    for (const entry of entries) {
      const en = displayEmbeddingModel(entry, "en");
      expect(CJK_RE.test(`${en.name} ${en.description} ${en.languages}`)).toBe(
        false,
      );
    }
  });

  it("localizes all 7 Whisper profiles verbatim in zh-CN and neutrally in en", () => {
    expect(whisperCatalog).toHaveLength(7);
    for (const profile of whisperCatalog) {
      expect(displayWhisperProfileLabel(profile, "zh-CN")).toBe(profile.label);
      const en = displayWhisperProfileLabel(profile, "en");
      expect(en.startsWith(profile.id)).toBe(true);
      expect(CJK_RE.test(en)).toBe(false);
    }
    expect(displayWhisperProfileLabel({ id: "custom", label: "My GGML" }, "en")).toBe(
      "My GGML",
    );
  });

  it("localizes ItemSource placeholders only when labelKind is set", () => {
    const kinds = [
      "unknown",
      "file",
      "folder",
      "url",
      "manual",
      "selection_popup",
      "browser_extension",
      "os_context_menu",
      "macos_service",
      "subscription_feed",
      "subscription_email",
      "subscription_webpage",
      "subscription_digest",
    ];
    for (const labelKind of kinds) {
      const en = displaySourceLabel({ label: "", labelKind }, "en");
      expect(en.length).toBeGreaterThan(0);
      expect(CJK_RE.test(en)).toBe(false);
    }
    expect(
      displaySourceLabel(
        { label: "RSS 订阅", labelKind: "subscription_feed" },
        "en",
      ),
    ).toBe("RSS feed");
    expect(
      displaySourceLabel(
        { label: "订阅简报", labelKind: "subscription_digest" },
        "en",
      ),
    ).toBe("Subscription Digest");
    expect(
      displaySourceLabel(
        { label: "网页监控", labelKind: "subscription_webpage" },
        "en",
      ),
    ).toBe("Web Watch");
    expect(
      displaySourceLabel(
        { label: "Morning Tech Brief", labelKind: "subscription_digest" },
        "en",
      ),
    ).toBe("Morning Tech Brief");
    expect(
      displaySourceLabel(
        { label: "Rust Blog Weekly", labelKind: "subscription_feed" },
        "en",
      ),
    ).toBe("Rust Blog Weekly");
    // A real file literally named "本地文件" has no labelKind and must stay untouched.
    expect(displaySourceLabel({ label: "本地文件" }, "en")).toBe("本地文件");
    expect(displaySourceLabel({ label: "example.com" }, "en")).toBe("example.com");
  });

  it("maps the 9 canonical categories and 13 deterministic keyword tags with round-trip normalization", () => {
    const categories: Array<[string, string]> = [
      ["笔记", "Notes"],
      ["文档", "Documents"],
      ["网页", "Webpages"],
      ["图片", "Images"],
      ["音视频", "Media"],
      ["文件", "Files"],
      ["文件夹", "Folders"],
      ["3D 模型", "3D Models"],
      ["其他", "Other"],
    ];
    for (const [canonical, en] of categories) {
      expect(displayCategory(canonical, "zh-CN")).toBe(canonical);
      expect(displayCategory(canonical, "en")).toBe(en);
      expect(normalizeCategoryInput(en)).toBe(canonical);
      expect(normalizeCategoryInput(en.toLowerCase())).toBe(canonical);
    }
    expect(displayCategory("技术方案", "en")).toBe("技术方案");
    expect(normalizeCategoryInput("Travel")).toBe("Travel");

    const tags: Array<[string, string, string[]]> = [
      ["会议", "meeting", ["Meeting", "minutes"]],
      ["报告", "report", ["report"]],
      ["合同", "contract", ["agreement"]],
      ["发票", "invoice", ["receipt"]],
      ["简历", "resume", ["curriculum vitae"]],
      ["方案", "proposal", ["PROPOSAL"]],
      ["预算", "budget", ["budget"]],
      ["需求", "requirement", ["prd"]],
      ["设计", "design", ["design"]],
      ["总结", "summary", ["retrospective"]],
      ["教程", "tutorial", ["guide"]],
      ["论文", "paper", ["research"]],
      ["代码", "code", ["code"]],
    ];
    for (const [canonical, en, aliases] of tags) {
      expect(displayTag(canonical, "zh-CN")).toBe(canonical);
      expect(displayTag(canonical, "en")).toBe(en);
      for (const alias of aliases) {
        expect(normalizeTagInput(alias)).toBe(canonical);
      }
    }
    expect(normalizeTagsInput(["meeting", "会议", "prd", "Rust", "rust"])).toEqual([
      "会议",
      "需求",
      "Rust",
      "rust",
    ]);
  });

  it("translates only the core default OpenAI-compatible provider label", () => {
    expect(
      displayProviderDefaultLabel("OpenAI 兼容", "openai_compatible", "en"),
    ).toBe("OpenAI-compatible");
    expect(
      displayProviderDefaultLabel("OpenAI 兼容", "openai_compatible", "zh-CN"),
    ).toBe("OpenAI 兼容");
    expect(displayProviderDefaultLabel("公司代理", "openai_compatible", "en")).toBe(
      "公司代理",
    );
  });
});
