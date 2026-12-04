// 场景 1：启动与列表。
//
// 目的不是“页面能打开”，而是证明这一次连接的是真实 Tauri 桥接：运行状态必须
// 显示“本地核心”，分类侧栏的数量必须等于 seed 写入的真实分类计数，条目列表
// 必须出现 seed 的标题。

export const name = "startup-and-list";
export const description = "启动 debug 应用 → 文件检索页 → 分类计数与条目列表来自真实核心";

export async function run(ctx) {
  const { page } = ctx;

  await ctx.step("等待应用外壳加载", async () => {
    await page.waitForSelector(".app-shell", { timeout: 30_000 });
  });

  await ctx.step("断言运行在真实 Tauri 桥接（不是浏览器 Mock）", async () => {
    const status = await ctx.textOf(".runtime-status");
    ctx.assert(
      status.includes("本地核心"),
      `运行状态应显示“本地核心”，实际为“${status.trim()}”`,
    );
    ctx.assert(
      status.includes("TauriDesktopBridge"),
      `运行状态应包含 TauriDesktopBridge，实际为“${status.trim()}”`,
    );
  });

  await ctx.step("打开文件检索页", async () => {
    await page.click("#workspace-tab-library");
    await page.waitForSelector(".library-page", { timeout: 30_000 });
    const heading = await ctx.textOf(".library-page-header h1");
    ctx.assert(heading.trim() === "文件检索", `页标题应为“文件检索”，实际为“${heading.trim()}”`);
  });

  await ctx.step("分类侧栏的计数与 seed 一致", async () => {
    await ctx.waitForCondition(
      async () => sameCounts(await ctx.categoryCounts(), ctx.expectedCategories),
      `分类计数应为 ${JSON.stringify(ctx.expectedCategories)}`,
      30_000,
    );
    const actual = await ctx.categoryCounts();
    ctx.assert(
      sameCounts(actual, ctx.expectedCategories),
      `分类计数应为 ${JSON.stringify(ctx.expectedCategories)}，实际为 ${JSON.stringify(actual)}`,
    );
  });

  await ctx.step("条目列表出现 seed 的全部标题", async () => {
    const titles = await ctx.itemTitles();
    for (const expected of ctx.fixture.items) {
      ctx.assert(
        titles.includes(expected.title),
        `条目列表缺少标题“${expected.title}”，实际为 ${JSON.stringify(titles)}`,
      );
    }
    ctx.assert(
      titles.length === ctx.fixture.items.length,
      `条目列表应有 ${ctx.fixture.items.length} 条，实际 ${titles.length} 条`,
    );
  });

  await ctx.step("页头总数与全局分类计数一致", async () => {
    const total = await ctx.textOf(".library-total");
    ctx.assert(
      total.includes(`${ctx.fixture.items.length} 条`),
      `页头应显示“${ctx.fixture.items.length} 条”，实际为“${total.trim()}”`,
    );
    const allCategories = await ctx.categoryCounts();
    const sum = allCategories.reduce((acc, entry) => acc + entry.count, 0);
    ctx.assert(
      sum === ctx.fixture.items.length,
      `分类计数之和应为 ${ctx.fixture.items.length}，实际 ${sum}`,
    );
  });

  await ctx.screenshot("startup");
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
