// 场景 9：多语言冷启动、首次引导切换、设置实时热更新、跨窗口同步与恢复默认。
//
// 面向当前 Search-First 真实 Tauri 桌面（四窗口 WebView2 + TauriDesktopBridge），
// 按 INFOWORLD_LANG（zh-CN 或 en）动态计算预期基线并双向验证 Phase 6 验收目标：
//   1. 冷启动 system (<INFOWORLD_LANG>) 下严格只读不写 `localStorage["inflow.locale"]` 与 `locale.json`；
//   2. 首次引导第 1 页语言选择器 `targetLocale` ↔ `system` 热切换并严格校验四窗口同步；
//   3. 初始语言主界面与本地信息库浏览视图基线校验；
//   4. 设置 → 常规切换界面语言与 AI 生成语言为 `targetLocale`，校验 `locale.json` 落盘与四窗口同步；
//   5. 切换后主界面与本地信息库浏览视图校验（en 下额外断言无中文残留）；
//   6. 重开设置验证持久化，点击「恢复默认」回到 `system` (`<INFOWORLD_LANG>`) 并清理 `inflow.locale`。

import fs from "node:fs";

export const name = "i18n-locale-switch";
export const description =
  "动态响应 INFOWORLD_LANG：冷启动只读基线 → 引导页轻量切换 → 设置页界面与 AI 语言双向切换 → 严格四窗口同步与落盘校验 → 浏览视图校验 → 恢复默认";

const REQUIRED_WINDOW_KINDS = ["main", "floating", "quick-search", "capture-overlay"];

const LOCALE_COPY = {
  "zh-CN": {
    shotPrefix: "zh",
    titles: {
      main: "信息流",
      floating: "信息流悬浮球",
      "quick-search": "信息流快速搜索",
      "capture-overlay": "信息流采集提示",
    },
    onboardingHeading: "欢迎使用信息流",
    runtimeCore: "本地核心",
    brandTitle: "信息流",
    browseTitles: ["全部条目", "分类浏览", "叙事浏览"],
    allItemsCard: "全部条目",
    navSettings: "设置",
    navTasks: "任务中心",
    navGuide: "使用说明",
    closeSettings: "关闭设置",
    settingsGeneralHeading: "常规",
    localeCardHeading: "语言 / Language",
    nativeName: "简体中文",
    savedNotice: "已更新语言设置。",
    backToHome: "← 返回搜索主页",
  },
  en: {
    shotPrefix: "en",
    titles: {
      main: "inflow",
      floating: "inflow Floating Tile",
      "quick-search": "inflow Quick Search",
      "capture-overlay": "inflow Capture",
    },
    onboardingHeading: "Welcome to inflow",
    runtimeCore: "Local core",
    brandTitle: "inflow",
    browseTitles: ["All items", "Categories", "Narratives"],
    allItemsCard: "All items",
    navSettings: "Settings",
    navTasks: "Task Center",
    navGuide: "User guide",
    closeSettings: "Close settings",
    settingsGeneralHeading: "General",
    localeCardHeading: "Language",
    nativeName: "English",
    savedNotice: "Language settings updated.",
    backToHome: "← Back to home",
  },
};

const CJK_RE = /[\u4e00-\u9fff]/;

/// Parse `INFOWORLD_LANG` using the same normalization semantics as
/// `inflow_domain::locale::match_locale_tag` and
/// `desktop/src-tauri/src/locale.rs::resolve_system_locale_from`.
/// Returns `"zh-CN"`, `"en"`, or `null` when the value cannot deterministically
/// pin a known locale (empty, `"system"`, or unsupported tag).
export function resolveExpectedSystemLocale(rawLang) {
  if (typeof rawLang !== "string") {
    return null;
  }
  const trimmed = rawLang.trim();
  if (!trimmed || trimmed.toLowerCase() === "system") {
    return null;
  }
  const withoutEncoding = trimmed.split(/[.@]/, 1)[0] ?? "";
  const normalized = withoutEncoding.replaceAll("_", "-").toLowerCase();
  if (!normalized) {
    return null;
  }
  if (normalized === "c" || normalized === "posix") {
    return "en";
  }
  const primary = normalized.split("-", 1)[0] ?? "";
  if (primary === "zh") {
    return "zh-CN";
  }
  if (primary === "en") {
    return "en";
  }
  return null;
}

/// Fail-fast configuration validator invoked by `run.mjs` before starting seed/Vite/app,
/// and also at the start of `run(ctx)` when invoked directly.
export function validateConfig({ lang } = {}) {
  const resolved = resolveExpectedSystemLocale(lang);
  if (!resolved) {
    throw new Error(
      `场景 "${name}" 要求显式 INFOWORLD_LANG 解析为 "zh-CN" 或 "en"（如 zh-CN、en、en-US），实际值为 ${JSON.stringify(lang ?? "")}`,
    );
  }
  return resolved;
}

function classifyWindow(url) {
  if (!/^https?:\/\/(?:127\.0\.0\.1:1420|tauri\.localhost)\b/i.test(url)) {
    return null;
  }
  if (/\/floating\.html(?:[?#]|$)/i.test(url)) {
    return "floating";
  }
  if (/\/quick-search\.html(?:[?#]|$)/i.test(url)) {
    return "quick-search";
  }
  if (/\/capture-overlay\.html(?:[?#]|$)/i.test(url)) {
    return "capture-overlay";
  }
  return "main";
}

async function readMountedWindows(ctx) {
  const pages = typeof ctx.allPages === "function" ? ctx.allPages() : [ctx.page];
  const entries = [];
  for (const targetPage of pages) {
    const kind = classifyWindow(targetPage.url());
    if (!kind) {
      continue;
    }
    const snapshot = await targetPage
      .evaluate(() => ({
        mounted: (document.getElementById("root")?.childElementCount ?? 0) > 0,
        lang: document.documentElement.lang,
        title: document.title,
      }))
      .catch(() => null);
    if (snapshot?.mounted) {
      entries.push({ kind, url: targetPage.url(), ...snapshot });
    }
  }
  return entries;
}

function formatWindowsSummary(windows) {
  if (!windows.length) {
    return "(无已挂载窗口)";
  }
  return windows.map((entry) => `${entry.kind}[${entry.lang}:"${entry.title}"]`).join(" | ");
}

async function waitForAllWindowsLocale(ctx, expectedLocale, timeoutMs = 15_000) {
  const expectedMap = LOCALE_COPY[expectedLocale].titles;
  let lastWindows = [];
  try {
    await ctx.waitForCondition(
      async () => {
        const windows = await readMountedWindows(ctx);
        lastWindows = windows;
        const mountedKinds = new Set(windows.map((entry) => entry.kind));
        const hasAllRequired = REQUIRED_WINDOW_KINDS.every((kind) => mountedKinds.has(kind));
        if (!hasAllRequired) {
          return false;
        }
        return windows.every(
          (entry) => entry.lang === expectedLocale && entry.title === expectedMap[entry.kind],
        );
      },
      `全部四个窗口 (${REQUIRED_WINDOW_KINDS.join(", ")}) 应挂载并同步为 ${expectedLocale}`,
      timeoutMs,
    );
  } catch (error) {
    const mountedKinds = new Set(lastWindows.map((entry) => entry.kind));
    const missingKinds = REQUIRED_WINDOW_KINDS.filter((kind) => !mountedKinds.has(kind));
    throw new Error(
      `${error instanceof Error ? error.message : String(error)}；` +
        `缺失窗口=${JSON.stringify(missingKinds)}；已挂载=${formatWindowsSummary(lastWindows)}`,
    );
  }

  const settled = await readMountedWindows(ctx);
  const settledKinds = new Set(settled.map((entry) => entry.kind));
  const missingKinds = REQUIRED_WINDOW_KINDS.filter((kind) => !settledKinds.has(kind));
  ctx.assert(
    missingKinds.length === 0,
    `四窗口同步校验缺失已挂载窗口：${JSON.stringify(missingKinds)}；实际=${formatWindowsSummary(settled)}`,
  );
  ctx.assert(
    settled.every(
      (entry) => entry.lang === expectedLocale && entry.title === expectedMap[entry.kind],
    ),
    `四窗口最终状态与预期 ${expectedLocale} 不一致：${formatWindowsSummary(settled)}`,
  );

  process.stdout.write(
    `[e2e] 已验证四窗口 (${expectedLocale})：${formatWindowsSummary(settled)}\n`,
  );
  return settled;
}

async function readDocumentLocale(page) {
  return page.evaluate(() => ({
    lang: document.documentElement.lang,
    title: document.title,
    storedLocale: localStorage.getItem("inflow.locale"),
  }));
}

function readJsonFile(filePath) {
  return JSON.parse(fs.readFileSync(filePath, "utf8"));
}

async function verifyHomeAndBrowse(ctx, locale, { verifyBrowse = true } = {}) {
  const { page } = ctx;
  const copy = LOCALE_COPY[locale];

  const runtimeStatus = await ctx.textOf(".runtime-status");
  ctx.assert(
    runtimeStatus.includes(copy.runtimeCore) && runtimeStatus.includes("TauriDesktopBridge"),
    `${locale} 运行状态应含「${copy.runtimeCore}」与 TauriDesktopBridge，实际为“${runtimeStatus.trim()}”`,
  );

  const brandTitle = (await ctx.textOf(".search-idle-brand h1")).trim();
  ctx.assert(
    brandTitle === copy.brandTitle,
    `${locale} 主标题应为「${copy.brandTitle}」，实际为“${brandTitle}”`,
  );

  for (const label of [copy.navSettings, copy.navTasks, copy.navGuide]) {
    const selector = `button[aria-label="${label}"]`;
    const count = await page.locator(selector).count();
    ctx.assert(count === 1, `${locale} 侧栏应存在 ${selector}，实际 ${count} 个`);
  }

  const browseTitles = await page.$$eval(".quick-browse-card strong", (nodes) =>
    nodes.map((node) => (node.textContent ?? "").trim()),
  );
  ctx.assert(
    JSON.stringify(browseTitles) === JSON.stringify(copy.browseTitles),
    `${locale} 快捷浏览卡片应为 ${JSON.stringify(copy.browseTitles)}，实际为 ${JSON.stringify(browseTitles)}`,
  );
  await ctx.screenshot(`${copy.shotPrefix}-home`);

  if (!verifyBrowse) {
    return;
  }

  await page.locator(".quick-browse-card", { hasText: copy.allItemsCard }).first().click();
  await page.waitForSelector(".library-page", { timeout: 15_000 });

  const libraryHeader = (await ctx.textOf(".library-page-header")).trim();
  const backLabel = (await ctx.textOf(".search-browse-bar button")).trim();
  if (locale === "en") {
    ctx.assert(
      libraryHeader.length > 0 && !CJK_RE.test(libraryHeader),
      `英文信息库页头不应包含中文字符，实际为“${libraryHeader}”`,
    );
    ctx.assert(
      backLabel === copy.backToHome && !CJK_RE.test(backLabel),
      `英文返回主页按钮应为“${copy.backToHome}”且不含中文字符，实际为“${backLabel}”`,
    );
  } else {
    ctx.assert(
      libraryHeader.length > 0 && CJK_RE.test(libraryHeader),
      `中文信息库页头应包含中文文案，实际为“${libraryHeader}”`,
    );
    ctx.assert(
      backLabel === copy.backToHome,
      `中文返回主页按钮应为“${copy.backToHome}”，实际为“${backLabel}”`,
    );
  }

  await page.click(".search-browse-bar button");
  await page.waitForSelector(".search-idle-brand", { timeout: 15_000 });
}

export async function run(ctx) {
  const { page } = ctx;
  const systemLocale = validateConfig({ lang: ctx.lang });
  const targetLocale = systemLocale === "zh-CN" ? "en" : "zh-CN";
  const sysCopy = LOCALE_COPY[systemLocale];
  const targetCopy = LOCALE_COPY[targetLocale];

  await ctx.step(
    `A. 冷启动 ${systemLocale} 与只读不写 localStorage / locale.json 基线`,
    async () => {
      await page.waitForSelector(".search-app-shell", { timeout: 30_000 });
      await ctx.waitForCondition(
        async () => {
          const doc = await readDocumentLocale(page);
          return doc.lang === systemLocale && doc.title === sysCopy.titles.main;
        },
        `冷启动主窗口应解析为 ${systemLocale} 且标题为「${sysCopy.titles.main}」`,
        15_000,
      );
      const doc = await readDocumentLocale(page);
      ctx.assert(
        doc.storedLocale === null,
        `system 模式下冷启动不得写入 localStorage["inflow.locale"]，实际为 ${JSON.stringify(doc.storedLocale)}`,
      );
      ctx.assert(
        ctx.localeConfigPath && !fs.existsSync(ctx.localeConfigPath),
        `冷启动只读基线不应提前创建 locale.json（${ctx.localeConfigPath}）`,
      );
      await waitForAllWindowsLocale(ctx, systemLocale);
    },
  );

  await ctx.step(
    `B. 首次引导第 1 页轻量语言切换（${targetLocale} ↔ system）`,
    async () => {
      const onboardingCount = await page.locator(".onboarding-screen").count();
      ctx.assert(
        onboardingCount === 1,
        `全新 WebView2 profile 下应显示首次引导 .onboarding-screen，实际 ${onboardingCount}`,
      );
      const select = page.locator('[data-testid="onboarding-locale-select"]');
      await select.waitFor({ state: "visible", timeout: 15_000 });
      ctx.assert(
        (await select.inputValue()) === "system",
        `引导页初始语言选项应为 system，实际为 ${await select.inputValue()}`,
      );
      ctx.assert(
        (await ctx.textOf(".onboarding-welcome-slide h1")).trim() === sysCopy.onboardingHeading,
        `引导页初始主标题应为「${sysCopy.onboardingHeading}」，实际为“${await ctx.textOf(".onboarding-welcome-slide h1")}”`,
      );

      await select.selectOption(targetLocale);
      await ctx.waitForCondition(
        async () => {
          const doc = await readDocumentLocale(page);
          return (
            doc.lang === targetLocale &&
            doc.title === targetCopy.titles.main &&
            doc.storedLocale === targetLocale &&
            (await ctx.textOf(".onboarding-welcome-slide h1")).trim() ===
              targetCopy.onboardingHeading
          );
        },
        `引导页切换为 ${targetLocale} 后应立即热更新标题、缓存与 DOM lang`,
        15_000,
      );
      await waitForAllWindowsLocale(ctx, targetLocale);

      await select.selectOption("system");
      await ctx.waitForCondition(
        async () => {
          const doc = await readDocumentLocale(page);
          return (
            doc.lang === systemLocale &&
            doc.title === sysCopy.titles.main &&
            doc.storedLocale === null &&
            (await ctx.textOf(".onboarding-welcome-slide h1")).trim() ===
              sysCopy.onboardingHeading
          );
        },
        `引导页切回 system 后应清除 inflow.locale 并恢复为 ${systemLocale}`,
        15_000,
      );
      await waitForAllWindowsLocale(ctx, systemLocale);

      await page.keyboard.press("Escape");
      await page.waitForSelector(".onboarding-screen", {
        state: "detached",
        timeout: 15_000,
      });
    },
  );

  await ctx.step(`C. ${systemLocale} 主界面与本地信息库浏览基线校验`, async () => {
    await verifyHomeAndBrowse(ctx, systemLocale, { verifyBrowse: true });
  });

  await ctx.step(
    `D. 设置 → 常规切换界面与 AI 生成语言为 ${targetLocale} 并落盘`,
    async () => {
      await page.click(`button[aria-label="${sysCopy.navSettings}"]`);
      await page.waitForSelector(".settings-dialog", { timeout: 15_000 });
      await page.click("#settings-tab-general");
      await page.waitForSelector('[data-testid="locale-preference-select"]', {
        timeout: 15_000,
      });

      const prefSelect = page.locator('[data-testid="locale-preference-select"]');
      const aiSelect = page.locator('[data-testid="ai-output-language-select"]');
      ctx.assert(
        (await prefSelect.inputValue()) === "system",
        `常规页初始界面语言应为 system，实际为 ${await prefSelect.inputValue()}`,
      );
      ctx.assert(
        (await aiSelect.inputValue()) === "follow_content",
        `常规页初始 AI 输出语言应为 follow_content，实际为 ${await aiSelect.inputValue()}`,
      );
      const systemOptionText = await page
        .locator('[data-testid="locale-preference-select"] option[value="system"]')
        .innerText();
      ctx.assert(
        systemOptionText.includes(sysCopy.nativeName),
        `system 选项应展示当前系统语言「${sysCopy.nativeName}」，实际为“${systemOptionText}”`,
      );

      await prefSelect.selectOption(targetLocale);
      await ctx.waitForCondition(
        async () => {
          const doc = await readDocumentLocale(page);
          return (
            doc.lang === targetLocale &&
            doc.title === targetCopy.titles.main &&
            doc.storedLocale === targetLocale &&
            (await ctx.textOf("#settings-panel-general h3")).trim() ===
              targetCopy.settingsGeneralHeading
          );
        },
        `设置页切换为 ${targetLocale} 后应立即热更新标题、表单文案与 localStorage`,
        15_000,
      );
      const cardText = await ctx.textOf('[data-testid="locale-settings-card"]');
      ctx.assert(
        cardText.includes(targetCopy.localeCardHeading),
        `${targetLocale} 设置卡片应显示 ${targetCopy.localeCardHeading}，实际为“${cardText.trim()}”`,
      );

      ctx.assert(
        fs.existsSync(ctx.localeConfigPath),
        `切换偏好后应写入隔离配置文件 ${ctx.localeConfigPath}`,
      );
      const savedConfig = readJsonFile(ctx.localeConfigPath);
      ctx.assert(
        savedConfig.version === 1 && savedConfig.preference === targetLocale,
        `locale.json 应为 {version:1, preference:${JSON.stringify(targetLocale)}}，实际为 ${JSON.stringify(savedConfig)}`,
      );
      await waitForAllWindowsLocale(ctx, targetLocale);

      await ctx.waitForCondition(
        async () => aiSelect.isEnabled(),
        "界面语言切换完成后 AI 语言下拉框应恢复可用",
        15_000,
      );
      await aiSelect.selectOption(targetLocale);
      await ctx.waitForCondition(
        async () =>
          (await aiSelect.isEnabled()) &&
          (await aiSelect.inputValue()) === targetLocale &&
          (await ctx.textOf(".settings-saved")).includes(targetCopy.savedNotice),
        `切换 AI 生成语言后应保持 ${targetLocale} 并显示保存提示 ${targetCopy.savedNotice}`,
        15_000,
      );
      await ctx.screenshot(`${targetCopy.shotPrefix}-settings`);

      await page.click(`button[aria-label="${targetCopy.closeSettings}"]`);
      await page.waitForSelector(".settings-dialog", {
        state: "detached",
        timeout: 15_000,
      });
    },
  );

  await ctx.step(`E. ${targetLocale} 主界面与本地信息库浏览视图校验`, async () => {
    await verifyHomeAndBrowse(ctx, targetLocale, { verifyBrowse: true });
  });

  await ctx.step(
    `F. 重开设置验证持久化并点击「恢复默认」回退 system (${systemLocale})`,
    async () => {
      await page.click(`button[aria-label="${targetCopy.navSettings}"]`);
      await page.waitForSelector(".settings-dialog", { timeout: 15_000 });
      await page.click("#settings-tab-general");
      await page.waitForSelector('[data-testid="locale-preference-select"]', {
        timeout: 15_000,
      });

      const prefSelect = page.locator('[data-testid="locale-preference-select"]');
      const aiSelect = page.locator('[data-testid="ai-output-language-select"]');
      ctx.assert(
        (await prefSelect.inputValue()) === targetLocale,
        `重开设置后界面语言应保持 ${targetLocale}，实际为 ${await prefSelect.inputValue()}`,
      );
      ctx.assert(
        (await aiSelect.inputValue()) === targetLocale,
        `重开设置后 AI 生成语言应保持 ${targetLocale}，实际为 ${await aiSelect.inputValue()}`,
      );

      const resetButton = page.locator(".settings-actions .ghost-button");
      await ctx.waitForCondition(
        async () => resetButton.isEnabled(),
        "常规页「恢复默认」按钮加载完成后应可点击",
        15_000,
      );
      await resetButton.click();

      await ctx.waitForCondition(
        async () => {
          const doc = await readDocumentLocale(page);
          return (
            doc.lang === systemLocale &&
            doc.title === sysCopy.titles.main &&
            doc.storedLocale === null &&
            (await prefSelect.inputValue()) === "system" &&
            (await aiSelect.inputValue()) === "follow_content"
          );
        },
        `点击「恢复默认」后应切回 system (${systemLocale})、follow_content 并清除 inflow.locale`,
        15_000,
      );

      await ctx.waitForCondition(
        async () => {
          if (!fs.existsSync(ctx.localeConfigPath)) {
            return false;
          }
          const cfg = readJsonFile(ctx.localeConfigPath);
          return cfg.preference === "system";
        },
        "恢复默认后 locale.json 应更新为 preference: system",
        15_000,
      );
      await waitForAllWindowsLocale(ctx, systemLocale);

      await page.click(`button[aria-label="${sysCopy.closeSettings}"]`);
      await page.waitForSelector(".settings-dialog", {
        state: "detached",
        timeout: 15_000,
      });
    },
  );
}
