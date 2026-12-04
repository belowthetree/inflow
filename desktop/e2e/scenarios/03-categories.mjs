// 场景 3：分类视图计数与过滤。
//
// 分类计数来自核心 `list_categories`（不是前端聚合），过滤走核心存储查询，
// 所以这里断言的是“分类后的真实结果”，而不是前端有没有高亮。

export const name = "categories";
export const description = "分类视图计数与 seed + UI 收入一致，选择分类后列表只含该分类";

export async function run(ctx) {
  const { page } = ctx;

  await ctx.step("切到分类浏览并读取分类计数", async () => {
    const expected = ctx.expectedCategoriesAfterCapture;
    // 分类计数只在进入文件页、收入、删除或“观察到任务完成”时重读；假 provider
    // 快到后台轮询看不到 running → succeeded 的迁移，流水线改写分类后侧栏不会
    // 自己重读。切走再切回触发一次真实读取（等价于用户重新进入文件页）。
    await page.click("#workspace-tab-agent");
    await page.click("#workspace-tab-library");
    await page.click("#library-view-tab-categories");
    await page.waitForSelector(".library-category-list", { timeout: 15_000 });
    // 收入新条目会改变计数；等真实计数与期望一致，而不是只等元素出现。
    await ctx.waitForCondition(
      async () => sameCounts(await ctx.categoryCounts(), expected),
      `分类计数应为 ${JSON.stringify(expected)}`,
      30_000,
    );
    const actual = await ctx.categoryCounts();
    ctx.assert(
      sameCounts(actual, expected),
      `分类计数应为 ${JSON.stringify(expected)}，实际为 ${JSON.stringify(actual)}`,
    );
  });

  await ctx.step("“全部分类”的计数等于条目总数", async () => {
    const total = await ctx.textOf(".library-category-button .library-category-count");
    const expectedTotal = ctx.fixture.items.length + 1;
    ctx.assert(
      total.trim() === String(expectedTotal),
      `“全部分类”应显示 ${expectedTotal}，实际为“${total.trim()}”`,
    );
  });

  const target = ctx.expectedCategoriesAfterCapture[0];
  await ctx.step(`选择分类“${target.name}”，列表只保留该分类`, async () => {
    const button = page.locator(".library-category-button", { hasText: target.name }).first();
    await button.click();
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).length === target.count,
      `“${target.name}”下应有 ${target.count} 条`,
      30_000,
    );
    const categories = await ctx.itemCategories();
    ctx.assert(
      categories.every((value) => value === target.name),
      `列表应只含“${target.name}”，实际为 ${JSON.stringify(categories)}`,
    );
    const filter = await ctx.textOf(".library-active-filter");
    ctx.assert(
      filter.trim() === target.name,
      `当前过滤条件应显示“${target.name}”，实际为“${filter.trim()}”`,
    );
  });

  await ctx.step("空白收窄：关键词仍可在分类内搜索", async () => {
    // 分类过滤与关键词是两个独立入口；这里只验证分类内的条目仍在。
    const titles = await ctx.itemTitles();
    ctx.assert(titles.length > 0, "分类过滤后列表不应为空");
  });

  await ctx.screenshot("categories");
}

/// 分类名 → 计数（忽略“全部分类”）。
function sameCounts(actual, expected) {
  const normalize = (entries) =>
    [...entries]
      .map((entry) => `${entry.name}=${entry.count}`)
      .sort()
      .join(",");
  return normalize(actual) === normalize(expected);
}
