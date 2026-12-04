// 场景 5：详情里的关联信息、所属叙事与分类/标签纠错（含人工分类锁）。
//
// 覆盖 T6.2 的三块新增界面，并验证 T6.2 的核心约束：用户手工改过分类/标签后，
// 核心给该条目加人工分类锁，流水线重跑不会再覆盖它。断言全部来自真实 DOM：
// 关联条目列表、叙事标题/用途/摘要、纠错成功提示的 role 与文案、任务中心状态
// 与“完成”计数，以及重新选中条目后的分类与标签。

export const name = "detail-context-and-correction";
export const description =
  "详情的关联跳转、所属叙事与用途、分类/标签内联纠错、人工分类锁与分类计数刷新";

/** 纠错写入的新分类：与 fake provider 会给出的任何分类都不同，用来证明锁生效。 */
const NEW_CATEGORY = "人工分类验证";
/** 追加的新标签（保留原标签）。 */
const NEW_TAG = "人工标签";

const RELATION_SECTION = ".detail-relations";
const RELATION_ITEM = ".detail-relation-item";
const NARRATIVE_SECTION = ".detail-narratives";
const NARRATIVE_ITEM = ".detail-narrative-item";
const CATEGORY_INPUT = 'input[aria-label="分类"]';
const TAGS_INPUT = 'input[aria-label="标签（空格分隔）"]';
const SAVE_SUCCESS = "已保存，流水线不会再覆盖此分类";

export async function run(ctx) {
  const { page } = ctx;

  // 选一条“与另一条同分类”的 seed 条目：分类计数 ≥ 2 才有同分类对端。
  const sharedCategory = ctx.expectedCategories.find((entry) => entry.count >= 2);
  ctx.assert(
    sharedCategory,
    `seed 里应有计数 ≥ 2 的分类，实际为 ${JSON.stringify(ctx.expectedCategories)}`,
  );
  const target = ctx.fixture.items.find(
    (item) => ctx.expectedFor(item.title).category === sharedCategory.name,
  );
  ctx.assert(target, `seed 里应有分类为“${sharedCategory.name}”的条目`);
  /** fake provider 会给这条条目写回的分类；与新分类不同才能证明锁。 */
  const providerCategory = ctx.expectedFor(target.title).category;
  ctx.assert(
    providerCategory !== NEW_CATEGORY,
    `夹具条目的模型分类（${providerCategory}）不能与新分类相同，否则无法证明锁生效`,
  );

  let currentTitle = target.title;
  let succeededBaseline = 0;

  await ctx.step(`选中同分类条目“${target.title}”并读取关联信息`, async () => {
    await page.click("#library-view-tab-all");
    await page.waitForSelector(".library-page", { timeout: 30_000 });
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).includes(target.title),
      `条目列表应包含“${target.title}”`,
      30_000,
    );

    await page
      .locator(".item-card", { hasText: target.title })
      .first()
      .locator(".item-card-open")
      .click();
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === target.title,
      `详情标题应为“${target.title}”`,
      30_000,
    );

    await page.waitForSelector(RELATION_SECTION, { timeout: 30_000 });
    const heading = await ctx.textOf("#detail-relations-title");
    ctx.assert(
      heading.trim() === "关联信息",
      `详情关联区标题应为“关联信息”，实际为“${heading.trim()}”`,
    );
    await ctx.waitForCondition(
      async () => (await page.locator(RELATION_ITEM).count()) > 0,
      `“${target.title}”所在分类“${sharedCategory.name}”有 ${sharedCategory.count} 条，应至少有一条关联`,
      30_000,
    );

    // 关联跳转：点第一条关联后详情标题必须变成对端条目的标题。
    const otherTitle = (await page.locator(`${RELATION_ITEM} strong`).first().innerText()).trim();
    ctx.assert(otherTitle.length > 0, "关联条目应显示对端标题，实际为空");
    ctx.assert(
      otherTitle !== target.title,
      `关联对端不应是条目自己，实际标题为“${otherTitle}”`,
    );
    await page.locator(`${RELATION_ITEM} button`).first().click();
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === otherTitle,
      `点击关联后详情标题应变为“${otherTitle}”`,
      30_000,
    );
    currentTitle = otherTitle;
  });

  await ctx.step(`详情出现“${currentTitle}”的所属叙事与用途`, async () => {
    await page.waitForSelector(NARRATIVE_SECTION, { timeout: 30_000 });
    const heading = await ctx.textOf("#detail-narratives-title");
    ctx.assert(
      heading.trim() === "所属叙事与用途",
      `所属叙事区标题应为“所属叙事与用途”，实际为“${heading.trim()}”`,
    );
    await ctx.waitForCondition(
      async () => (await page.locator(NARRATIVE_ITEM).count()) > 0,
      `“${currentTitle}”应至少属于一条叙事（seed 阶段已生成叙事）`,
      30_000,
    );
    const narratives = await page.$$eval(NARRATIVE_ITEM, (nodes) =>
      nodes.map((node) => ({
        title: (node.querySelector("strong")?.textContent ?? "").trim(),
        purpose: (node.querySelector("span")?.textContent ?? "").trim(),
        summary: (node.querySelector("p")?.textContent ?? "").trim(),
      })),
    );
    for (const narrative of narratives) {
      ctx.assert(
        narrative.title.length > 0,
        `每条叙事的标题不能为空，实际为 ${JSON.stringify(narratives)}`,
      );
      ctx.assert(
        narrative.purpose.length > 0 || narrative.summary.length > 0,
        `叙事“${narrative.title}”应有用途或摘要，实际为 ${JSON.stringify(narrative)}`,
      );
    }
  });

  await ctx.step("记录任务中心“完成”数基线", async () => {
    // 纠错会入队流水线（+ 嵌入）任务；“完成”计数是判断它们跑完的确定性信号，
    // 不受假 provider 快到两次轮询之间就跑完的影响。
    await page.click('[aria-label="任务中心"]');
    await page.waitForSelector("#task-center-title", { timeout: 15_000 });
    await page.locator(".task-filter", { hasText: "全部" }).click();
    await ctx.waitForCondition(
      async () => Number((await ctx.taskCounts())["完成"] ?? 0) > 0,
      "任务中心应显示“完成”计数",
      30_000,
    );
    succeededBaseline = Number((await ctx.taskCounts())["完成"] ?? 0);
    ctx.assert(
      succeededBaseline > 0,
      `“完成”数基线应为正数，实际为 ${succeededBaseline}`,
    );
    await page.click('[aria-label="关闭任务中心"]');
    await page.waitForSelector("#task-center-title", { state: "detached", timeout: 15_000 });
  });

  await ctx.step("把分类改成新值、追加标签并保存", async () => {
    const existingTags = (await ctx.tagList()).map((tag) => tag.replace(/^#/, ""));
    const nextTags = [...new Set([...existingTags, NEW_TAG])];

    await page.locator(".detail-edit button", { hasText: "编辑分类与标签" }).first().click();
    await page.waitForSelector(CATEGORY_INPUT, { timeout: 15_000 });
    await page.fill(CATEGORY_INPUT, NEW_CATEGORY);
    await page.fill(TAGS_INPUT, nextTags.join(" "));
    await page.locator('.detail-edit button[type="submit"]').first().click();

    await ctx.waitForCondition(
      async () =>
        (await page.locator(".detail-edit-success").count()) > 0 &&
        (await page.locator(".detail-edit-success").innerText()).includes(SAVE_SUCCESS),
      `保存后应出现“${SAVE_SUCCESS}”`,
      30_000,
    );
    const role = await page.locator(".detail-edit-success").getAttribute("role");
    ctx.assert(
      role === "status",
      `“${SAVE_SUCCESS}”应有 role="status"，实际为 ${JSON.stringify(role)}`,
    );

    await ctx.waitForCondition(
      async () => {
        const meta = await ctx.textOf(".detail-meta");
        const tags = await ctx.tagList();
        return (
          hasToken(meta, NEW_CATEGORY) &&
          nextTags.every((tag) => tags.includes(`#${tag}`))
        );
      },
      `详情应显示分类“${NEW_CATEGORY}”与标签 ${nextTags.map((tag) => `#${tag}`).join(" ")}`,
      30_000,
    );
  });

  await ctx.step("等待纠错触发的流水线进入终态", async () => {
    await page.click('[aria-label="任务中心"]');
    await page.waitForSelector("#task-center-title", { timeout: 15_000 });
    await page.locator(".task-filter", { hasText: "全部" }).click();
    await ctx.waitForCondition(
      async () => Number((await ctx.taskCounts())["完成"] ?? 0) >= succeededBaseline + 1,
      `任务中心“完成”数应从 ${succeededBaseline} 增加到至少 ${succeededBaseline + 1}`,
      60_000,
    );

    const row = page.locator(".task-row", { hasText: currentTitle }).first();
    await ctx.waitForCondition(
      async () =>
        (await row.count()) > 0 &&
        !["排队中", "进行中", "等待重试"].includes(
          (await row.locator(".task-status").innerText()).trim(),
        ),
      `“${currentTitle}”的任务卡应进入终态`,
      60_000,
    );
    const status = (await row.locator(".task-status").innerText()).trim();
    ctx.assert(
      status === "已完成",
      `“${currentTitle}”的流水线任务应为“已完成”，实际为“${status}”`,
    );

    await page.click('[aria-label="关闭任务中心"]');
    await page.waitForSelector("#task-center-title", { state: "detached", timeout: 15_000 });
  });

  await ctx.step("重新选中后分类与标签仍是人工值（分类锁生效）", async () => {
    // 详情是 `getItem` 的快照：先选另一条再回来，才会触发一次真实重读。
    const other = ctx.fixture.items.find((item) => item.title !== currentTitle);
    await page
      .locator(".item-card", { hasText: other.title })
      .first()
      .locator(".item-card-open")
      .click();
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === other.title,
      `详情应切换到“${other.title}”`,
      30_000,
    );
    await page
      .locator(".item-card", { hasText: currentTitle })
      .first()
      .locator(".item-card-open")
      .click();
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === currentTitle,
      `详情应重新切换到“${currentTitle}”`,
      30_000,
    );

    await ctx.waitForCondition(
      async () => {
        const meta = await ctx.textOf(".detail-meta");
        const tags = await ctx.tagList();
        return hasToken(meta, NEW_CATEGORY) && tags.includes(`#${NEW_TAG}`);
      },
      `流水线重跑后分类仍应为“${NEW_CATEGORY}”、标签仍应含 #${NEW_TAG}（fake provider 会给出分类“${providerCategory}”）`,
      30_000,
    );
    const meta = await ctx.textOf(".detail-meta");
    const tags = await ctx.tagList();
    ctx.assert(
      hasToken(meta, NEW_CATEGORY),
      `人工锁应阻止流水线覆盖分类：期望仍是“${NEW_CATEGORY}”（fake provider 会给出“${providerCategory}”），实际元信息为“${meta.trim()}”`,
    );
    if (providerCategory !== NEW_CATEGORY) {
      ctx.assert(
        !hasToken(meta, providerCategory),
        `分类不应被流水线改回“${providerCategory}”，实际元信息为“${meta.trim()}”`,
      );
    }
    ctx.assert(
      tags.includes(`#${NEW_TAG}`),
      `人工锁应保留用户标签 #${NEW_TAG}，实际标签为 ${JSON.stringify(tags)}`,
    );
  });

  await ctx.step(`分类侧栏出现“${NEW_CATEGORY}”且计数为 1`, async () => {
    await page.click("#library-view-tab-categories");
    await page.waitForSelector(".library-category-list", { timeout: 15_000 });
    await ctx.waitForCondition(
      async () =>
        (await ctx.categoryCounts()).some(
          (entry) => entry.name === NEW_CATEGORY && entry.count === 1,
        ),
      `分类侧栏应出现“${NEW_CATEGORY}”且计数为 1，实际为 ${JSON.stringify(await ctx.categoryCounts())}`,
      30_000,
    );
    const counts = await ctx.categoryCounts();
    const entry = counts.find((candidate) => candidate.name === NEW_CATEGORY);
    ctx.assert(
      entry && entry.count === 1,
      `“${NEW_CATEGORY}”的计数应为 1，实际为 ${JSON.stringify(counts)}`,
    );
    // 纠错只移动这一条：所有分类计数之和必须仍等于条目总数（seed 6 + 场景 2 收入 1）。
    const expectedTotal = ctx.fixture.items.length + 1;
    const sum = counts.reduce((total, candidate) => total + candidate.count, 0);
    ctx.assert(
      sum === expectedTotal,
      `分类计数之和应为 ${expectedTotal}（纠错没有新增或丢失条目），实际为 ${sum}：${JSON.stringify(counts)}`,
    );
  });

  await ctx.screenshot("detail-context-and-correction");
}

/// 元信息按换行拼接，逐个 token 精确比较而不是整段包含。
function hasToken(text, token) {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .includes(token);
}
