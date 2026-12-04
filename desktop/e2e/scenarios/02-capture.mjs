// 场景 2：收入 → 任务中心 4 道工序 → 详情出现分类与标签。
//
// 这一段同时验证三件事：真实 UI 的收入命令写入核心、后台 Worker 把
// process_pipeline 跑完四个工序、详情页展示的是流水线产出的分类与标签。

export const name = "capture-pipeline-detail";
export const description = "UI 收入一条笔记 → 任务中心出现四道工序 → 详情显示模型分类与标签";

/// 本场景收入的条目：正文命中“工作项目”关键词，fake provider 会返回该分类。
export const CAPTURED = {
  title: "E2E 发布复盘记录",
  text: "工作项目：本次发布的复盘记录，确认了下个版本的需求排期与风险项。",
};

export async function run(ctx) {
  const { page } = ctx;

  await ctx.step("打开收入抽屉并提交一条笔记", async () => {
    await page.click(".library-capture-toggle");
    await page.waitForSelector("#capture-text", { timeout: 15_000 });
    await page.fill("#capture-text", CAPTURED.text);
    await page.fill("#capture-title", CAPTURED.title);
    // 自 T3.4 起新收入默认 local_only：分类 / 叙事工序会被 cloud_policy_denied 跳过，
    // 所以本场景显式勾选「允许云端模型处理」才能看到模型分类与标签。
    await page.check("#capture-cloud");
    await page.click(".capture-card button[type=submit]");
    await ctx.waitForText(".capture-meta", "已收入", 30_000);
  });

  await ctx.step("列表总数增加为 seed + 1", async () => {
    const expectedTotal = ctx.fixture.items.length + 1;
    await ctx.waitForCondition(
      async () => (await ctx.textOf(".library-total")).includes(`${expectedTotal} 条`),
      `页头应显示“${expectedTotal} 条”`,
      30_000,
    );
  });

  await ctx.step("任务中心出现该条目的任务卡", async () => {
    await page.click('[aria-label="任务中心"]');
    await page.waitForSelector("#task-center-title", { timeout: 15_000 });
    // 默认筛选“进行中”，收入后的任务很快完成，切到“全部”才能看到。
    await page.locator(".task-filter", { hasText: "全部" }).click();
    await ctx.waitForCondition(
      async () => (await ctx.taskRowTitles()).includes(CAPTURED.title),
      `任务中心应出现“${CAPTURED.title}”的任务卡`,
      90_000,
    );
  });

  await ctx.step("收入后立即打开任务详情（不等任务终态）", async () => {
    const row = page.locator(".task-row", { hasText: CAPTURED.title }).first();
    await row.locator("button", { hasText: "详情" }).click();
    await page.waitForSelector('[data-testid="task-details-backdrop"]', { timeout: 15_000 });
    await page.waitForSelector('[data-testid="job-details"]', { timeout: 30_000 });

    // 详情默认选中最近一条任务，但流水线任务的顺序可能被嵌入任务挤后，显式点选。
    const pipelineButton = page.locator(".task-details-job", { hasText: "流水线处理" }).first();
    await ctx.waitForCondition(
      async () => (await pipelineButton.count()) > 0,
      "详情左侧应列出“流水线处理”任务",
      30_000,
    );
    await pipelineButton.click();

    // 打开这一刻流水线任务可能还在排队/运行：右侧必须先给出进度说明，或者已经
    // 能读到工序（流水线跑得比打开快）。两种都算正确，唯独不能再说“不是流水线任务”。
    await ctx.waitForCondition(
      async () => {
        const panel = await ctx.textOf('[data-testid="job-details"]');
        return (
          panel.includes("流水线任务尚未开始") ||
          panel.includes("流水线任务正在运行") ||
          (await ctx.stageIds()).length > 0
        );
      },
      "进行中的流水线任务详情应给出“尚未开始/正在运行”说明或直接显示工序",
      30_000,
    );
    const panel = await ctx.textOf('[data-testid="job-details"]');
    ctx.assert(
      !panel.includes("该任务不是流水线任务"),
      `进行中的流水线任务不应显示“该任务不是流水线任务”，实际为“${panel.replace(/\s+/g, " ").trim()}”`,
    );
  });

  await ctx.step("不关闭模态窗，等四道工序自动出现（T6.4）", async () => {
    // T6.3 的缺陷：详情只在打开时读一次，模态窗内不轮询，流水线跑完也不会更新。
    // 这里不关闭、不重开模态窗，靠详情轮询（JOB_DETAILS_POLL_MS）等工序出现。
    await ctx.waitForCondition(
      async () => (await ctx.stageIds()).length === 4,
      "详情应在模态窗打开期间自动出现四道工序（不需要关掉重开）",
      60_000,
    );
    const stages = await ctx.stageIds();
    for (const required of [
      "semantic_classification",
      "relation_build",
      "narrative_update",
      "semantic_index",
    ]) {
      ctx.assert(
        stages.some((stage) => stage.includes(required)),
        `流水线详情缺少工序 ${required}，实际为 ${JSON.stringify(stages)}`,
      );
    }

    // 下游步骤要读流水线写下的模型分类与标签：等模态窗内的任务状态自己更新到终态，
    // 同样不关窗、不重开。
    await ctx.waitForCondition(
      async () => (await ctx.textOf(".job-details .task-status")).trim() === "已完成",
      "模态窗内的流水线任务状态应自动更新为“已完成”",
      90_000,
    );
  });

  await ctx.step("关闭任务中心并重新打开新条目详情", async () => {
    await page.click('[aria-label="关闭任务详情"]');
    await page.click('[aria-label="关闭任务中心"]');
    await page.waitForSelector("#task-center-title", { state: "detached", timeout: 15_000 });
    // 收起收入抽屉，避免它挤压列表区域。
    if ((await page.locator(".library-capture-drawer").count()) > 0) {
      await page.click(".library-capture-toggle");
    }

    // 详情是 `getItem` 的快照：收入时选中的条目读到的是流水线落库之前的行，
    // 而再点同一张卡不会触发重新读取。先看另一条，再回到目标条目。
    const other = ctx.fixture.items.find((item) => item.title !== CAPTURED.title);
    await page
      .locator(".item-card", { hasText: other.title })
      .first()
      .locator(".item-card-open")
      .click();
    await page.waitForSelector('[data-testid="item-detail"]', { timeout: 30_000 });
    await page
      .locator(".item-card", { hasText: CAPTURED.title })
      .first()
      .locator(".item-card-open")
      .click();
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === CAPTURED.title,
      `详情应切换到“${CAPTURED.title}”`,
      30_000,
    );
  });

  await ctx.step("详情出现模型分类与标签", async () => {
    const expected = ctx.expectedFor(CAPTURED.title);
    // 只看元信息行：正文里本来就写着分类关键词，用它判断会假通过。
    await ctx.waitForCondition(
      async () => {
        const meta = await ctx.textOf(".detail-meta");
        const tags = await ctx.tagList();
        return (
          hasToken(meta, expected.category) &&
          expected.tags.every((tag) => tags.includes(`#${tag}`))
        );
      },
      `详情元信息应出现分类“${expected.category}”与标签 ${expected.tags.map((tag) => `#${tag}`).join(" ")}`,
      30_000,
    );
    const meta = await ctx.textOf(".detail-meta");
    const tags = await ctx.tagList();
    ctx.assert(
      hasToken(meta, expected.category),
      `详情元信息应出现分类“${expected.category}”，实际为“${meta.trim()}”`,
    );
    for (const tag of expected.tags) {
      ctx.assert(tags.includes(`#${tag}`), `详情标签应包含 #${tag}，实际为 ${JSON.stringify(tags)}`);
    }
    const title = await ctx.textOf("#detail-title");
    ctx.assert(title.trim() === CAPTURED.title, `详情标题应为“${CAPTURED.title}”，实际为“${title.trim()}”`);
  });

  await ctx.screenshot("pipeline-detail");
}

/// 元信息按换行拼接，逐个 token 精确比较而不是整段包含。
function hasToken(text, token) {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .includes(token);
}
