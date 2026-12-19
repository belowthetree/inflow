// 场景 10：外部订阅机制 Phase 1–4 实机闭环（Feed / 网页变更监控 / 本地只读 Maildir / AI 简报）。
//
// 驱动真实 Tauri 桌面应用（WebView2 + TauriDesktopBridge + IwCore + SQLite + fake-provider）：
//   A. 冷启动检查真实桥接并打开 设置 → 订阅中心；
//   B. 新增并同步本地回环 RSS 2.0 订阅（allowPrivateNetwork）；
//   C. 新增网页变更监控（CSS `#status` + exclude `li.ads`），抓取基线 → 切换 V2 并篡改广告项 → 再同步；
//   D. 新增本地只读 Maildir 订阅（目录含非 ASCII 无后缀文件「邮件」验证 P1 不崩溃、无密码输入框）；
//   E. 创建并立即运行 AI 定期订阅简报（验证真实命中 fake-provider LLM）；
//   F. 打开简报详情 → 校验引用与来源清单 → 点击邮件来源跳转查看邮件信封头 → 返回全部条目校验网页变更 Diff 与广告排除。

import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

import { resolveExpectedSystemLocale } from "./09-i18n-locale-switch.mjs";

export const name = "subscriptions";
export const description =
  "外部订阅 Phase 1–4 实机闭环：Feed 同步、网页监控 Diff 与 excludeSelectors、非 ASCII Maildir、AI 简报与引用跳转";

const COPY = {
  "zh-CN": {
    navSettings: "设置",
    allItemsCard: "全部条目",
    ingested: (count) => `已收入 ${count} 条`,
    neverSynced: "尚未同步",
  },
  en: {
    navSettings: "Settings",
    allItemsCard: "All items",
    ingested: (count) => `${count} ingested`,
    neverSynced: "Never synced",
  },
};

const RSS_FEED_XML = `<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>E2E Loopback Feed</title>
    <link>http://127.0.0.1/</link>
    <description>Deterministic RSS feed for real WebView2 E2E testing.</description>
    <item>
      <guid>e2e-rss-item-1</guid>
      <title>E2E RSS Article Headline</title>
      <link>http://127.0.0.1/articles/1</link>
      <description><![CDATA[<p>E2E_FEED_BODY_MARKER deterministic feed body content.</p>]]></description>
      <pubDate>Mon, 15 Jan 2026 09:00:00 +0000</pubDate>
    </item>
  </channel>
</rss>`;

const WATCH_V1 = `<html><head><title>E2E Watch Page</title></head><body><main id="status"><ul><li>Initial operational status line for E2E monitor.</li><li class="ads">EXCLUDED_AD_V1</li></ul></main></body></html>`;
const WATCH_V2 = `<html><head><title>E2E Watch Page</title></head><body><main id="status"><ul><li>Initial operational status line for E2E monitor.</li><li class="ads">EXCLUDED_AD_V2_MUTATED</li><li>Major release v2.5 deployed cleanly across all nodes.</li></ul></main></body></html>`;

const MAIL_EML = [
  'From: "E2E Dispatch" <dispatch@example.com>',
  "To: reader@example.com",
  "Subject: E2E Maildir Dispatch",
  "Date: Mon, 15 Jan 2026 09:30:00 +0000",
  "Message-ID: <e2e-maildir-1@example.com>",
  "Content-Type: text/plain; charset=utf-8",
  "",
  "E2E_MAILDIR_BODY_MARKER Hello from real WebView2 Maildir test.",
  "",
].join("\r\n");

function startSubscriptionFixturesServer() {
  let watchVersion = 1;
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    if (url.pathname === "/feed.xml") {
      const body = Buffer.from(RSS_FEED_XML, "utf8");
      res.writeHead(200, {
        "content-type": "application/rss+xml; charset=utf-8",
        "content-length": body.length,
      });
      res.end(body);
      return;
    }
    if (url.pathname === "/watch") {
      const html = watchVersion === 1 ? WATCH_V1 : WATCH_V2;
      const body = Buffer.from(html, "utf8");
      res.writeHead(200, {
        "content-type": "text/html; charset=utf-8",
        "content-length": body.length,
      });
      res.end(body);
      return;
    }
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("not found");
  });

  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      if (!addr || typeof addr === "string") {
        reject(new Error("failed to bind loopback subscription fixture server"));
        return;
      }
      resolve({
        baseUrl: `http://127.0.0.1:${addr.port}`,
        setWatchVersion(v) {
          watchVersion = v;
        },
        close() {
          return new Promise((resClose) => server.close(() => resClose()));
        },
      });
    });
  });
}

function createTempMaildir() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "inflow-e2e-maildir-"));
  const newDir = path.join(root, "new");
  fs.mkdirSync(newDir, { recursive: true });
  // Regression guard: non-ASCII filename without `.eml` must not panic directory scan.
  fs.writeFileSync(path.join(root, "邮件"), "non-eml unicode note", "utf8");
  fs.writeFileSync(path.join(newDir, "e2e-mail-1.eml"), MAIL_EML, "utf8");
  return root;
}

async function assertNoSubError(ctx) {
  const errCount = await ctx.page.locator('[data-testid="sub-error"]').count();
  if (errCount > 0) {
    const errText = await ctx.textOf('[data-testid="sub-error"]');
    ctx.assert(false, `订阅中心出现错误提示：${errText.trim()}`);
  }
}

async function findRowByName(page, prefix, label) {
  const locator = page.locator(`[data-testid^="${prefix}"]`, { hasText: label }).first();
  await locator.waitFor({ state: "visible", timeout: 15_000 });
  const testId = await locator.getAttribute("data-testid");
  if (!testId) {
    throw new Error(`未找到匹配 ${label} 的行 data-testid`);
  }
  return { locator, id: testId.slice(prefix.length) };
}

async function syncRowAndWait(ctx, subId, copy, expectedMinIngested) {
  const { page } = ctx;
  const syncBtn = page.locator(`[data-testid="sub-sync-${subId}"]`);
  const row = page.locator(`[data-testid="sub-row-${subId}"]`);
  await syncBtn.click();
  await ctx.waitForCondition(
    async () => {
      const disabled = await syncBtn.isDisabled();
      if (disabled) {
        return false;
      }
      const errCount = await page.locator('[data-testid="sub-error"]').count();
      if (errCount > 0) {
        return true;
      }
      const text = await row.innerText();
      return !text.includes(copy.neverSynced) && text.includes(copy.ingested(expectedMinIngested));
    },
    `订阅 ${subId} 应完成同步并显示 ${copy.ingested(expectedMinIngested)}`,
    30_000,
  );
  await assertNoSubError(ctx);
}

export async function run(ctx) {
  const { page } = ctx;
  const locale = resolveExpectedSystemLocale(ctx.lang) ?? "zh-CN";
  const copy = COPY[locale];
  const server = await startSubscriptionFixturesServer();
  const maildirRoot = createTempMaildir();

  try {
    await ctx.step("A. 冷启动检查真实桥接并打开 设置 → 订阅中心", async () => {
      await page.waitForSelector(".search-app-shell", { timeout: 30_000 });
      if ((await page.locator(".onboarding-screen").count()) > 0) {
        await page.keyboard.press("Escape");
        await page.waitForSelector(".onboarding-screen", {
          state: "detached",
          timeout: 15_000,
        });
      }
      const status = await ctx.textOf(".runtime-status");
      ctx.assert(
        status.includes("TauriDesktopBridge"),
        `运行状态应包含 TauriDesktopBridge，实际为“${status.trim()}”`,
      );

      await page.click(`button[aria-label="${copy.navSettings}"]`);
      await page.waitForSelector(".settings-dialog", { timeout: 15_000 });
      await page.click("#settings-tab-subscriptions");
      await page.waitForSelector('[data-testid="sub-runtime-badge"]', { timeout: 15_000 });
      await ctx.screenshot("sub-01-settings-open");
    });

    await ctx.step("B. 新增并同步本地回环 RSS 2.0 订阅（Phase 1）", async () => {
      await page.click('[data-testid="sub-add-btn"]');
      await page.click('[data-testid="sub-tab-feed"]');
      await page.fill('[data-testid="sub-form-url"]', `${server.baseUrl}/feed.xml`);
      await page.fill('[data-testid="sub-form-name"]', "E2E Feed");
      await page.locator('[data-testid="sub-form-allow-private"]').check();

      await page.click('[data-testid="sub-test-conn-btn"]');
      await page.waitForSelector('[data-testid="sub-test-result"]', { timeout: 20_000 });
      await assertNoSubError(ctx);

      await page.click('[data-testid="sub-form-save"]');
      const { id: feedId } = await findRowByName(page, "sub-row-", "E2E Feed");
      await syncRowAndWait(ctx, feedId, copy, 1);
    });

    await ctx.step("C. 新增网页变更监控（CSS 选择器 + 广告排除 + Diff 更新，Phase 4）", async () => {
      await page.click('[data-testid="sub-add-btn"]');
      await page.click('[data-testid="sub-tab-webpage"]');
      await page.fill('[data-testid="sub-webpage-url"]', `${server.baseUrl}/watch`);
      await page.fill('[data-testid="sub-form-name"]', "E2E Web Watch");
      await page.fill('[data-testid="sub-webpage-selector"]', "#status");
      await page.fill('[data-testid="sub-webpage-excludes"]', "li.ads");
      await page.fill('[data-testid="sub-webpage-min-change"]', "10");
      await page.locator('[data-testid="sub-form-allow-private"]').check();

      await page.click('[data-testid="sub-test-conn-btn"]');
      await page.waitForSelector('[data-testid="sub-test-result"]', { timeout: 20_000 });
      await assertNoSubError(ctx);

      await page.click('[data-testid="sub-form-save"]');
      const { id: webId } = await findRowByName(page, "sub-row-", "E2E Web Watch");
      await syncRowAndWait(ctx, webId, copy, 1);

      // Flip page to V2 (new real line + mutated excluded ad item) and re-sync.
      server.setWatchVersion(2);
      const syncBtn = page.locator(`[data-testid="sub-sync-${webId}"]`);
      await syncBtn.click();
      await ctx.waitForCondition(
        async () => !(await syncBtn.isDisabled()),
        "网页监控 V2 同步应结束",
        30_000,
      );
      await assertNoSubError(ctx);
    });

    await ctx.step("D. 新增本地只读 Maildir 订阅（含无后缀非 ASCII 文件，Phase 4）", async () => {
      await page.click('[data-testid="sub-add-btn"]');
      await page.click('[data-testid="sub-tab-maildir"]');
      ctx.assert(
        (await page.locator('[data-testid="sub-email-password"]').count()) === 0,
        "local_maildir 表单不应渲染密码输入框",
      );
      await page.fill('[data-testid="sub-maildir-path"]', maildirRoot);
      await page.fill('[data-testid="sub-form-name"]', "E2E Maildir");
      await page.fill('[data-testid="sub-maildir-lookback"]', "0");

      await page.click('[data-testid="sub-test-conn-btn"]');
      await page.waitForSelector('[data-testid="sub-test-result"]', { timeout: 20_000 });
      await assertNoSubError(ctx);

      await page.click('[data-testid="sub-form-save"]');
      const { id: mailId } = await findRowByName(page, "sub-row-", "E2E Maildir");
      await syncRowAndWait(ctx, mailId, copy, 1);
      await ctx.screenshot("sub-02-all-sources-synced");
    });

    await ctx.step("E. 创建并立即运行 AI 定期订阅简报（Phase 3）", async () => {
      await page.click('[data-testid="digest-new-btn"]');
      await page.waitForSelector('[data-testid="digest-form"]', { timeout: 15_000 });
      await page.fill('[data-testid="digest-name-input"]', "E2E Daily Briefing");
      await page.locator('[data-testid="digest-run-immediately-checkbox"]').check();
      await page.click('[data-testid="digest-form-save"]');

      const { id: digestId } = await findRowByName(page, "digest-row-", "E2E Daily Briefing");
      const openLatestBtn = page.locator(`[data-testid="digest-open-latest-${digestId}"]`);
      await openLatestBtn.waitFor({ state: "visible", timeout: 45_000 });
      await assertNoSubError(ctx);
      await ctx.screenshot("sub-03-digest-ready");
      await openLatestBtn.click();
    });

    await ctx.step("F. 校验简报真实 LLM 调用、引用跳转邮件与网页监控 Diff/排除项", async () => {
      await page.waitForSelector(".settings-dialog", {
        state: "detached",
        timeout: 15_000,
      });
      await page.waitForSelector(".format-viewer-digest", { timeout: 20_000 });

      const stats = await ctx.providerStats();
      ctx.assert(
        Array.isArray(stats.other) && stats.other.length >= 1,
        `应至少触发 1 次 fake-provider 简报 LLM 请求，实际 stats=${JSON.stringify(stats)}`,
      );

      const sourceCount = await page.locator(".format-digest-source-item").count();
      ctx.assert(
        sourceCount >= 3,
        `简报来源清单应包含至少 3 条订阅条目，实际为 ${sourceCount}`,
      );
      await ctx.screenshot("sub-04-digest-viewer");

      const mailSourceRow = page
        .locator(".format-digest-source-item", { hasText: "E2E Maildir Dispatch" })
        .first();
      await mailSourceRow.waitFor({ state: "visible", timeout: 15_000 });
      await mailSourceRow.locator("button").click();

      await page.waitForSelector('[data-testid="email-headers"]', { timeout: 15_000 });
      const emailHeaders = await ctx.textOf('[data-testid="email-headers"]');
      ctx.assert(
        emailHeaders.includes("dispatch@example.com"),
        `邮件信封头应包含发件人 dispatch@example.com，实际为“${emailHeaders.trim()}”`,
      );
      await ctx.screenshot("sub-05-email-viewer");

      // Close detail modal and open WebPage monitor item from "All items" browse view.
      await page.keyboard.press("Escape");
      await page.waitForSelector(".format-viewer-email", {
        state: "detached",
        timeout: 15_000,
      });

      const browseCard = page.locator(".quick-browse-card", { hasText: copy.allItemsCard }).first();
      if ((await browseCard.count()) > 0 && (await browseCard.isVisible())) {
        await browseCard.click();
      }
      await page.waitForSelector(".library-page", { timeout: 15_000 });
      const watchCard = page
        .locator(".item-card")
        .filter({
          has: page.locator(".item-card-title", { hasText: /^E2E Watch Page$/ }),
        })
        .first();
      await watchCard.waitFor({ state: "visible", timeout: 20_000 });
      await watchCard.locator(".item-card-open").click();

      await page.waitForSelector(".library-detail-pane .format-viewer-webpage", {
        timeout: 15_000,
      });
      await ctx.waitForCondition(
        async () => {
          const titleCount = await page.locator(".library-detail-pane #detail-title").count();
          if (titleCount === 0) {
            return false;
          }
          return (await ctx.textOf(".library-detail-pane #detail-title")).trim() === "E2E Watch Page";
        },
        "右侧详情面板应打开 E2E Watch Page",
        15_000,
      );
      const addedDiffLine = page.locator(".library-detail-pane .md-diff-add").first();
      await addedDiffLine.waitFor({ state: "visible", timeout: 15_000 });
      const addedDiffText = (await addedDiffLine.innerText()).trim();
      ctx.assert(
        addedDiffText.includes("Major release v2.5 deployed cleanly across all nodes."),
        `diff 新增高亮行应包含 V2 新内容，实际为“${addedDiffText}”`,
      );
      const detailText = await ctx.textOf(".library-detail-pane");
      ctx.assert(
        detailText.includes("Change Summary"),
        `网页监控详情应包含 Change Summary Diff，实际为“${detailText.slice(0, 600)}”`,
      );
      ctx.assert(
        !detailText.includes("```diff"),
        "网页监控详情不应渲染原始 ```diff 代码围栏",
      );
      ctx.assert(
        !detailText.includes("EXCLUDED_AD_V1") && !detailText.includes("EXCLUDED_AD_V2_MUTATED"),
        "网页监控详情不应包含被 li.ads 排除的广告文本",
      );
      await ctx.screenshot("sub-06-webpage-diff-viewer");
    });
  } finally {
    await server.close().catch(() => {});
    fs.rmSync(maildirRoot, { recursive: true, force: true });
  }
}
