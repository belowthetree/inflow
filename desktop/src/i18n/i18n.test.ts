import { describe, expect, it, vi } from "vitest";
import { ITEM_TYPE_LABELS } from "../bridge/types";
import { formatDateTime } from "../lib/format";
import { createBridgeStub } from "../test/bridgeStub";
import {
  LOCALE_STORAGE_KEY,
  applyInitialLocale,
  applyLocaleSettingsSnapshot,
  dynamicLabelMap,
  getAiOutputLanguage,
  getLocale,
  getLocalePreference,
  hydrateLocaleFromBridge,
  interpolate,
  matchLocaleTag,
  resetLocaleForTests,
  resolveLocale,
  t,
  tPlural,
} from "./index";
import { EN_MODULES, en } from "./messages/en";
import { ZH_MODULES, zhCN } from "./messages/zh-CN";

function extractPlaceholders(template: string): string[] {
  const names = new Set<string>();
  for (const match of template.matchAll(/\{([A-Za-z0-9_]+)\}/g)) {
    names.add(match[1]!);
  }
  return [...names].sort();
}

describe("i18n message catalogs", () => {
  it("keeps zh-CN and en key sets, non-empty values, and placeholders strictly aligned", () => {
    const zhKeys = Object.keys(zhCN).sort();
    const enKeys = Object.keys(en).sort();
    expect(enKeys).toEqual(zhKeys);

    for (const key of zhKeys as Array<keyof typeof zhCN>) {
      expect(zhCN[key].trim().length, `zh-CN empty: ${key}`).toBeGreaterThan(0);
      expect(en[key].trim().length, `en empty: ${key}`).toBeGreaterThan(0);
      expect(extractPlaceholders(en[key]), `placeholder mismatch: ${key}`).toEqual(
        extractPlaceholders(zhCN[key]),
      );
    }
  });

  it("has no duplicate keys across domain message modules", () => {
    for (const [localeName, modules] of [
      ["zh-CN", ZH_MODULES],
      ["en", EN_MODULES],
    ] as const) {
      const owner = new Map<string, string>();
      const duplicates: string[] = [];
      for (const [moduleName, catalog] of Object.entries(modules)) {
        for (const key of Object.keys(catalog)) {
          const prev = owner.get(key);
          if (prev !== undefined) {
            duplicates.push(`${localeName}: "${key}" in ${prev} and ${moduleName}`);
          } else {
            owner.set(key, moduleName);
          }
        }
      }
      expect(duplicates).toEqual([]);
    }
  });

  it("keeps en catalog free of CJK characters except native zh-CN endonyms", () => {
    const cjkRe = /[\u4e00-\u9fff]/;
    const allowedZhEndonymKeys = new Set([
      "locale.native.zh-CN",
      "settings.locale.ai.zh-CN",
    ]);
    const unexpectedCjkKeys = Object.entries(en)
      .filter(([key, value]) => !allowedZhEndonymKeys.has(key) && cjkRe.test(value))
      .map(([key]) => key);

    expect(unexpectedCjkKeys).toEqual([]);
  });

  it("evaluates dynamicLabelMap, exported label maps, and date formatting per active locale", () => {
    const custom = dynamicLabelMap({ done: "common.done", saved: "common.saved" });
    expect(Object.keys(custom)).toEqual(["done", "saved"]);
    expect(custom.done).toBe("完成");
    expect(ITEM_TYPE_LABELS.note).toBe("笔记");
    expect(formatDateTime("not-a-date")).toBe("时间未知");

    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });

    expect(custom.done).toBe("Done");
    expect(custom.saved).toBe("Saved");
    expect({ ...custom }).toEqual({ done: "Done", saved: "Saved" });
    expect(ITEM_TYPE_LABELS.note).toBe("Note");
    expect(formatDateTime("not-a-date")).toBe("Unknown time");
  });
});

describe("i18n BCP-47 negotiation", () => {
  it("matches tags identically to inflow_domain::locale::match_locale_tag", () => {
    for (const tag of [
      "zh",
      "zh-CN",
      "zh_CN",
      "zh_CN.UTF-8",
      "ZH-HANS-SG",
      "zh-TW",
      "zh-HK",
      " zh-Hant-MO ",
    ]) {
      expect(matchLocaleTag(tag), tag).toBe("zh-CN");
    }
    for (const tag of [
      "en",
      "en-US",
      "en_GB.UTF-8",
      "en_US@euro",
      "C",
      "POSIX",
      "C.UTF-8",
    ]) {
      expect(matchLocaleTag(tag), tag).toBe("en");
    }
    for (const tag of ["", "   ", "ja-JP", "fr-FR", "de", ".UTF-8", "ko-KR"]) {
      expect(matchLocaleTag(tag), tag).toBeNull();
    }
  });

  it("resolves preference and ordered fallback identically to Rust", () => {
    expect(resolveLocale("zh-CN", ["en-US"])).toBe("zh-CN");
    expect(resolveLocale("en", ["zh-CN"])).toBe("en");
    expect(resolveLocale("system", ["en-US", "zh-Hans-CN"])).toBe("en");
    expect(resolveLocale("system", ["ja-JP", "zh-TW"])).toBe("zh-CN");
    expect(resolveLocale("system", ["", "zh_CN.UTF-8"])).toBe("zh-CN");
    expect(resolveLocale("system", ["C", "zh_CN.UTF-8"])).toBe("en");
    expect(resolveLocale("system", ["fr-FR", "de-DE"])).toBe("en");
    expect(resolveLocale("system", [])).toBe("en");
  });
});

describe("i18n formatting & pluralization", () => {
  it("interpolates placeholders and keeps unknown placeholders literal", () => {
    expect(interpolate("Hello {name}", { name: "inflow" })).toBe("Hello inflow");
    expect(interpolate("Keep {missing}", {})).toBe("Keep {missing}");
  });

  it("formats singular and plural counts per locale", () => {
    expect(tPlural("common.itemCount", 1, undefined, "en")).toBe("1 item");
    expect(tPlural("common.itemCount", 0, undefined, "en")).toBe("0 items");
    expect(tPlural("common.itemCount", 3, undefined, "en")).toBe("3 items");
    expect(tPlural("common.itemCount", 1, undefined, "zh-CN")).toBe("1 条");
    expect(tPlural("common.itemCount", 3, undefined, "zh-CN")).toBe("3 条");
  });
});

describe("i18n storage invariants & bridge hydration", () => {
  it("keeps applyInitialLocale strictly read-only on localStorage", () => {
    resetLocaleForTests("zh-CN");
    const setItemSpy = vi.spyOn(Storage.prototype, "setItem");
    const removeItemSpy = vi.spyOn(Storage.prototype, "removeItem");

    const state = applyInitialLocale("main");
    expect(state.preference).toBe("system");
    expect(state.resolved).toBe("zh-CN");
    expect(document.documentElement.lang).toBe("zh-CN");
    expect(document.title).toBe("信息流");
    expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBeNull();
    expect(setItemSpy).not.toHaveBeenCalled();
    expect(removeItemSpy).not.toHaveBeenCalled();
  });

  it("caches explicit preference and deletes key when returning to system", () => {
    applyInitialLocale("main");
    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_ui",
    });
    expect(getLocale()).toBe("en");
    expect(getLocalePreference()).toBe("en");
    expect(getAiOutputLanguage()).toBe("follow_ui");
    expect(t("common.done")).toBe("Done");
    expect(document.documentElement.lang).toBe("en");
    expect(document.title).toBe("inflow");
    expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe("en");

    applyLocaleSettingsSnapshot({
      preference: "system",
      resolved: "zh-CN",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });
    expect(getLocale()).toBe("zh-CN");
    expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBeNull();
    expect(document.title).toBe("信息流");
  });

  it("does not write localStorage when hydration confirms system preference", async () => {
    applyInitialLocale("quick-search");
    const setItemSpy = vi.spyOn(Storage.prototype, "setItem");
    const bridge = createBridgeStub();
    const stop = hydrateLocaleFromBridge(bridge, "quick-search");
    await Promise.resolve();
    await Promise.resolve();
    stop();

    expect(setItemSpy).not.toHaveBeenCalled();
    expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBeNull();
  });

  it("ignores stale hydration response if a newer selection happened first", async () => {
    applyInitialLocale("main");
    let resolveGet!: (value: {
      preference: "system";
      resolved: "zh-CN";
      systemLocale: "zh-CN";
      aiOutputLanguage: "follow_content";
    }) => void;
    const bridge = createBridgeStub({
      getLocaleSettings: vi.fn().mockImplementation(
        () =>
          new Promise((resolve) => {
            resolveGet = resolve;
          }),
      ),
    });

    const stop = hydrateLocaleFromBridge(bridge, "main");
    applyLocaleSettingsSnapshot({
      preference: "en",
      resolved: "en",
      systemLocale: "zh-CN",
      aiOutputLanguage: "en",
    });
    resolveGet({
      preference: "system",
      resolved: "zh-CN",
      systemLocale: "zh-CN",
      aiOutputLanguage: "follow_content",
    });
    await Promise.resolve();
    await Promise.resolve();
    stop();

    expect(getLocale()).toBe("en");
    expect(getAiOutputLanguage()).toBe("en");
  });

  it("uses navigator.languages when test override is cleared", () => {
    const langSpy = vi
      .spyOn(navigator, "languages", "get")
      .mockReturnValue(["fr-FR", "en-GB"]);
    resetLocaleForTests(null);
    expect(applyInitialLocale("floating").resolved).toBe("en");
    expect(document.title).toBe("inflow Floating Tile");
    langSpy.mockRestore();
  });
});
