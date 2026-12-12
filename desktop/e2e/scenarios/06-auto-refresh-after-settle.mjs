// 场景 6：收入一条笔记后，任务完成时列表与分类计数自动重读（T6.0）。
//
// 收入的正文命中 fake provider 的“工作项目”关键词桶，但本地规则分类先把它写成
// 「笔记」分类 + 「会议」标签。流水线完成后，卡片上的分类与标签必须自己变成
// 模型结果，且分类侧栏的模型分类计数 +1 —— 期间不切换视图、不刷新页面，
// 这正是 T6.0 修的“任务完成后列表与分类计数不自动刷新”。
//
// 说明：收入命令本身会把视图切到“全部条目”（`useLibrary.captureText` 的既有
// 行为），这不是本场景做的视图切换；此后到断言结束都不再切换视图。分类侧栏
// 只在该视图之外渲染，所以计数断言放在最后一步切回分类视图读取——视图切换
// 本身不会重读分类（`useLibraryCollections` 只在文件页启停时读取），读到的是
// 任务完成时 `onSettled → collections.refresh()` 写下的数据。

import { classifyText } from "../fake-provider.mjs";

export const name = "auto-refresh-after-settle";
export const description =
  "收入笔记后不切换视图，流水线完成时列表卡片标签与分类侧栏计数自动重读（T6.0）";

/** 本场景收入的笔记：规则分类给「笔记」+「会议」，模型分类给「工作项目」。 */
export const NOTE = {
  title: "E2E 自动刷新验证笔记",
  text: "会议纪要：跨组同步的要点与后续行动项。",
};

/** 本地规则分类（`inflow-parsing` 的 KEYWORD_TAGS 表）会给这条笔记的标签。 */
const RULE_TAGS = ["#会议"];
/** 本地规则分类给笔记的分类（`CATEGORY_NOTE`）。 */
const RULE_CATEGORY = "笔记";

const AUTO_REFRESH_TIMEOUT_MS = 30_000;
const ITEM_LIST = 'ul[aria-label="条目列表"]';

export async function run(ctx) {
  const { page } = ctx;

  // 与 run.mjs 计算期望值用同一个确定性函数，不另写一份关键词表。
  const model = classifyText(`${NOTE.title}\n${NOTE.text}`);
  ctx.assert(
    model.category !== RULE_CATEGORY,
    `模型的分类（${model.category}）必须与规则分类（${RULE_CATEGORY}）不同，否则无法证明列表被重读`,
  );
  const modelTags = model.tags.map((tag) => `#${tag}`);
  const totalBefore = ctx.fixture.items.length + 1; // seed + 场景 2 收入的一条
  const totalAfter = totalBefore + 1;

  let baseline = [];
  await ctx.step("记录分类侧栏基线", async () => {
    await page.click("#library-view-tab-categories");
    await page.waitForSelector(".library-category-list", { timeout: 15_000 });
    await ctx.waitForCondition(
      async () =>
        (await ctx.categoryCounts()).reduce((sum, entry) => sum + entry.count, 0) === totalBefore,
      `分类计数之和应为 ${totalBefore}`,
      30_000,
    );
    baseline = await ctx.categoryCounts();
    const entry = baseline.find((candidate) => candidate.name === model.category);
    ctx.assert(
      entry,
      `基线里应已有模型分类“${model.category}”（fake provider 会给出它），实际为 ${JSON.stringify(baseline)}`,
    );
  });

  await ctx.step(`收入一条笔记“${NOTE.title}”`, async () => {
    await page.click(".library-capture-toggle");
    await page.waitForSelector("#capture-text", { timeout: 15_000 });
    await page.fill("#capture-text", NOTE.text);
    await page.fill("#capture-title", NOTE.title);
    // 普通文本默认允许云端处理，保留 check 幂等确认以便观察模型分类覆盖规则分类。
    await page.check("#capture-cloud");
    await page.click(".capture-card button[type=submit]");
    await ctx.waitForText(".capture-meta", "已收入", 30_000);

    await page.waitForSelector(ITEM_LIST, { timeout: 30_000 });
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).includes(NOTE.title),
      `收入后列表应出现“${NOTE.title}”，实际为 ${JSON.stringify(await ctx.itemTitles())}`,
      30_000,
    );
  });

  await ctx.step("收入后的卡片仍是规则分类结果", async () => {
    // 收入命令立即把写后条目放进列表，流水线结果要等到任务完成后的自动重读。
    await ctx.waitForCondition(
      async () => {
        const card = (await ctx.itemCards()).find((candidate) => candidate.title === NOTE.title);
        return Boolean(card && card.tags.length > 0);
      },
      `“${NOTE.title}”的卡片应出现规则分类的标签`,
      10_000,
    );
    const card = (await ctx.itemCards()).find((candidate) => candidate.title === NOTE.title);
    ctx.assert(
      card.category === RULE_CATEGORY,
      `收入后的分类应是规则分类“${RULE_CATEGORY}”，实际为“${card.category}”（模型分类是“${model.category}”）`,
    );
    ctx.assert(
      JSON.stringify(card.tags) === JSON.stringify(RULE_TAGS),
      `收入后的标签应是规则标签 ${JSON.stringify(RULE_TAGS)}，实际为 ${JSON.stringify(card.tags)}（模型标签是 ${JSON.stringify(modelTags)}）`,
    );
  });

  await ctx.step("不切换视图等待任务完成：卡片标签自动变成模型结果", async () => {
    await ctx.waitForCondition(
      async () => {
        const card = (await ctx.itemCards()).find((candidate) => candidate.title === NOTE.title);
        return (
          Boolean(card) &&
          card.category === model.category &&
          JSON.stringify(card.tags) === JSON.stringify(modelTags)
        );
      },
      `“${NOTE.title}”的卡片应在 ${AUTO_REFRESH_TIMEOUT_MS / 1000} 秒内自动更新为模型分类“${model.category}”与标签 ${JSON.stringify(modelTags)}（未切换视图、未刷新页面，实际卡片为 ${JSON.stringify((await ctx.itemCards()).find((candidate) => candidate.title === NOTE.title))}）`,
      AUTO_REFRESH_TIMEOUT_MS,
    );

    // 等待期间必须一直停在“全部条目”：证明变化来自自动重读而不是用户操作。
    const selected = await page.locator("#library-view-tab-all").getAttribute("aria-selected");
    ctx.assert(
      selected === "true",
      `等待期间应保持在“全部条目”视图，实际 aria-selected=${JSON.stringify(selected)}`,
    );
    const total = (await ctx.textOf(".library-total")).trim();
    ctx.assert(
      total.includes(`${totalAfter} 条`),
      `列表总数应为 ${totalAfter} 条，实际页头为“${total}”`,
    );
  });

  await ctx.step("分类计数自动重读：模型分类计数 +1、规则分类消失", async () => {
    const before =
      baseline.find((candidate) => candidate.name === model.category)?.count ?? 0;
    await page.click("#library-view-tab-categories");
    await page.waitForSelector(".library-category-list", { timeout: 15_000 });
    await ctx.waitForCondition(
      async () => {
        const counts = await ctx.categoryCounts();
        return (
          counts.some(
            (candidate) => candidate.name === model.category && candidate.count === before + 1,
          ) && !counts.some((candidate) => candidate.name === RULE_CATEGORY)
        );
      },
      `分类侧栏“${model.category}”应为 ${before + 1} 条（基线 ${before} + 1）且不再有“${RULE_CATEGORY}”分类，实际为 ${JSON.stringify(await ctx.categoryCounts())}`,
      30_000,
    );
    const counts = await ctx.categoryCounts();
    ctx.assert(
      !counts.some((candidate) => candidate.name === RULE_CATEGORY),
      `规则分类“${RULE_CATEGORY}”应已消失，实际为 ${JSON.stringify(counts)}`,
    );
    const sum = counts.reduce((total, candidate) => total + candidate.count, 0);
    ctx.assert(
      sum === totalAfter,
      `分类计数之和应为 ${totalAfter}，实际为 ${sum}：${JSON.stringify(counts)}`,
    );
  });

  await ctx.step("详情里该条目的分类与标签与卡片一致", async () => {
    await page
      .locator(".item-card", { hasText: NOTE.title })
      .first()
      .locator(".item-card-open")
      .click();
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === NOTE.title,
      `详情标题应为“${NOTE.title}”`,
      30_000,
    );
    await ctx.waitForCondition(
      async () => {
        const meta = await ctx.textOf(".detail-meta");
        const tags = await ctx.tagList();
        return (
          hasToken(meta, model.category) &&
          modelTags.every((tag) => tags.includes(tag))
        );
      },
      `详情应显示分类“${model.category}”与标签 ${modelTags.join(" ")}`,
      30_000,
    );
  });

  await ctx.screenshot("auto-refresh-after-settle");
}

/// 元信息按换行拼接，逐个 token 精确比较而不是整段包含。
function hasToken(text, token) {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .includes(token);
}
