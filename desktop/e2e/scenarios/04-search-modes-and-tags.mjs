// 场景 4：检索方式（关键词 / 混合 / 语义）与标签过滤。
//
// 验证 T6.2 新增的语义层入口：检索方式组存在且默认“关键词”，混合检索把列表
// 换成带相关度与命中片段的命中列表，切回关键词后恢复普通条目卡片；标签过滤
// 按 AND 条件收窄条目；叙事视图下这两个控件不渲染。
//
// 断言全部基于真实 DOM：卡片上的标题 / 片段 / 分类 / `#标签`、命中卡片上的
// `相关度 x.xxx`、页头的“N 条匹配 / N 条语义匹配”，以及控件的 role / aria-label
// 与 aria-pressed。

export const name = "search-modes-and-tags";
export const description =
  "检索方式组（关键词/混合/语义）、混合命中的相关度与片段、标签过滤、叙事视图下控件显隐";

const MODE_GROUP = '[role="group"][aria-label="检索方式"]';
const TAG_FILTER = 'input[aria-label="按标签过滤"]';
const ITEM_LIST = 'ul[aria-label="条目列表"]';
const HIT_LIST = 'ul[aria-label="检索命中列表"]';
const SEARCH_INPUT = "#library-search";

/** 命中 seed 标题的真实关键词；夹具里只有一条标题含它。 */
const KEYWORD = "买菜";
/** seed 里两条“生活记录”条目共享的模型标签。 */
const TAG = "生活";

export async function run(ctx) {
  const { page } = ctx;
  const keywordItem = ctx.fixture.items.find((item) => item.title.includes(KEYWORD));
  ctx.assert(keywordItem, `夹具里应有标题含“${KEYWORD}”的条目`);
  const tagTitles = ctx.fixture.items
    .filter((item) => ctx.expectedFor(item.title).tags.includes(TAG))
    .map((item) => item.title);
  ctx.assert(tagTitles.length >= 2, `夹具里应至少两条条目带标签“${TAG}”，实际 ${JSON.stringify(tagTitles)}`);
  const totalBefore = ctx.fixture.items.length + 1; // seed + 场景 2 收入的一条

  await ctx.step("切到全部条目并确认检索方式组", async () => {
    // 场景 3 选中了某个分类；切到“全部条目”清掉分类过滤，回到完整列表。
    await page.click("#library-view-tab-all");
    await page.waitForSelector(".library-page", { timeout: 30_000 });
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).length === totalBefore,
      `“全部条目”下应有 ${totalBefore} 条，实际 ${JSON.stringify(await ctx.itemTitles())}`,
      30_000,
    );

    await page.waitForSelector(MODE_GROUP, { timeout: 15_000 });
    const role = await page.locator(MODE_GROUP).getAttribute("role");
    ctx.assert(role === "group", `检索方式应有 role="group"，实际为 ${JSON.stringify(role)}`);

    const buttons = await page.$$eval(`${MODE_GROUP} button`, (nodes) =>
      nodes.map((node) => ({
        label: (node.textContent ?? "").trim(),
        pressed: node.getAttribute("aria-pressed"),
      })),
    );
    ctx.assert(
      buttons.length === 3,
      `检索方式应有 3 个按钮，实际 ${buttons.length} 个：${JSON.stringify(buttons)}`,
    );
    const labels = buttons.map((button) => button.label);
    ctx.assert(
      labels.join("/") === "关键词/混合/语义",
      `检索方式按钮应依次为“关键词/混合/语义”，实际为 ${JSON.stringify(labels)}`,
    );
    ctx.assert(
      buttons[0].pressed === "true" && buttons[1].pressed === "false" && buttons[2].pressed === "false",
      `默认应只按下“关键词”（aria-pressed="true"），实际为 ${JSON.stringify(buttons.map((b) => `${b.label}=${b.pressed}`))}`,
    );
  });

  await ctx.step(`输入“${KEYWORD}”，列表收窄且页头显示匹配数`, async () => {
    await page.fill(SEARCH_INPUT, KEYWORD);
    await ctx.waitForCondition(
      async () =>
        (await ctx.textOf(".library-total")).includes("1 条匹配") &&
        (await ctx.itemTitles()).length === 1,
      `输入“${KEYWORD}”后应只剩 1 条并显示“1 条匹配”，实际页头为“${(await ctx.textOf(".library-total")).trim()}”`,
      30_000,
    );

    const cards = await ctx.itemCards();
    ctx.assert(cards.length === 1, `关键词结果应只有 1 张卡片，实际 ${cards.length} 张`);
    ctx.assert(
      cards[0].title === keywordItem.title,
      `关键词结果应为“${keywordItem.title}”，实际为“${cards[0].title}”`,
    );
    const withKeyword = cards.filter(
      (card) => card.title.includes(KEYWORD) || card.snippet.includes(KEYWORD),
    );
    ctx.assert(
      withKeyword.length === cards.length,
      `每张卡片的标题或片段都应含“${KEYWORD}”，实际为 ${JSON.stringify(cards.map((card) => ({ title: card.title, snippet: card.snippet })))}`,
    );
    ctx.assert(
      cards.length < totalBefore,
      `关键词过滤后条数应从 ${totalBefore} 减少，实际 ${cards.length}`,
    );
  });

  await ctx.step("切到混合检索：命中列表带相关度与片段", async () => {
    await page.locator(".library-mode-button", { hasText: "混合" }).click();
    await ctx.waitForCondition(
      async () =>
        (await page.locator(`${MODE_GROUP} button[aria-pressed="true"]`).innerText()).trim() === "混合",
      "“混合”按钮应进入按下态（aria-pressed=\"true\"）",
      15_000,
    );
    await ctx.waitForCondition(
      async () => /\d+ 条语义匹配/.test(await ctx.textOf(".library-total")),
      `页头应显示“N 条语义匹配”，实际为“${(await ctx.textOf(".library-total")).trim()}”`,
      30_000,
    );
    await page.waitForSelector(HIT_LIST, { timeout: 30_000 });

    const cards = await ctx.itemCards();
    ctx.assert(cards.length > 0, "混合检索应至少命中一条条目，实际命中列表为空");
    const scored = cards.filter((card) => /相关度\s*\d+\.\d{3}/.test(card.score));
    ctx.assert(
      scored.length === cards.length,
      `每条命中都应显示“相关度 x.xxx”，实际为 ${JSON.stringify(cards.map((card) => card.score))}`,
    );
    const withKeyword = cards.filter(
      (card) => card.title.includes(KEYWORD) || card.snippet.includes(KEYWORD),
    );
    ctx.assert(
      withKeyword.length > 0,
      `命中应来自关键词“${KEYWORD}”的条目，实际为 ${JSON.stringify(cards.map((card) => card.title))}`,
    );

    // 向量通道降级时界面必须明确告知；默认 local_hashing 通道可用，所以不出现
    // 降级提示不是失败。
    const degraded = page.locator(".library-degraded-note");
    if ((await degraded.count()) > 0) {
      const role = await degraded.getAttribute("role");
      const text = (await degraded.innerText()).trim();
      ctx.assert(role === "status", `降级提示应有 role="status"，实际为 ${JSON.stringify(role)}`);
      ctx.assert(text.includes("降级"), `降级提示应说明“降级”，实际为“${text}”`);
    }
  });

  // 命中列表的证据单独留一张：相关度、片段与标签同屏。
  await ctx.screenshot("hybrid-hits");

  await ctx.step("切到语义再切回关键词：命中列表消失", async () => {
    await page.locator(".library-mode-button", { hasText: "语义" }).click();
    await ctx.waitForCondition(
      async () =>
        (await page.locator(`${MODE_GROUP} button[aria-pressed="true"]`).innerText()).trim() === "语义",
      "“语义”按钮应进入按下态（aria-pressed=\"true\"）",
      15_000,
    );
    await ctx.waitForCondition(
      async () => /\d+ 条语义匹配/.test(await ctx.textOf(".library-total")),
      `语义检索下页头应显示“N 条语义匹配”，实际为“${(await ctx.textOf(".library-total")).trim()}”`,
      30_000,
    );

    await page.locator(".library-mode-button", { hasText: "关键词" }).click();
    await ctx.waitForCondition(
      async () =>
        (await page.locator(HIT_LIST).count()) === 0 &&
        (await page.locator(ITEM_LIST).count()) === 1,
      "切回关键词后应恢复普通条目列表、命中列表消失",
      30_000,
    );
    const total = (await ctx.textOf(".library-total")).trim();
    ctx.assert(
      total.includes("1 条匹配"),
      `切回关键词后页头应显示“1 条匹配”，实际为“${total}”`,
    );
    const scores = await page.locator(".item-card-score").count();
    ctx.assert(scores === 0, `普通条目卡片不应带相关度，实际有 ${scores} 处`);
  });

  await ctx.step("清空关键词后按标签过滤", async () => {
    await page.fill(SEARCH_INPUT, "");
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).length === totalBefore,
      `清空关键词后应恢复 ${totalBefore} 条`,
      30_000,
    );

    await page.fill(TAG_FILTER, TAG);
    await page.press(TAG_FILTER, "Enter");
    await ctx.waitForCondition(
      async () => {
        const cards = await ctx.itemCards();
        return (
          cards.length === tagTitles.length &&
          cards.every((card) => card.tags.includes(`#${TAG}`))
        );
      },
      `标签过滤后应只剩 ${tagTitles.length} 条且每条都带“#${TAG}”，实际为 ${JSON.stringify((await ctx.itemCards()).map((card) => ({ title: card.title, tags: card.tags })))}`,
      30_000,
    );
    const filtered = await ctx.itemCards();
    ctx.assert(
      filtered.map((card) => card.title).sort().join(",") === [...tagTitles].sort().join(","),
      `标签过滤结果应为 ${JSON.stringify(tagTitles)}，实际为 ${JSON.stringify(filtered.map((card) => card.title))}`,
    );

    await page.fill(TAG_FILTER, "");
    await page.press(TAG_FILTER, "Enter");
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).length === totalBefore,
      `清空标签后应恢复 ${totalBefore} 条`,
      30_000,
    );
  });

  await ctx.step("叙事视图不渲染检索方式与标签输入，切回后恢复", async () => {
    await page.click("#library-view-tab-narratives");
    await page.waitForSelector(".library-narrative-layout", { timeout: 30_000 });
    ctx.assert(
      (await page.locator(MODE_GROUP).count()) === 0,
      "叙事视图不应渲染检索方式组，实际仍然存在",
    );
    ctx.assert(
      (await page.locator(TAG_FILTER).count()) === 0,
      "叙事视图不应渲染标签输入，实际仍然存在",
    );

    await page.click("#library-view-tab-all");
    await page.waitForSelector(MODE_GROUP, { timeout: 15_000 });
    ctx.assert(
      (await page.locator(TAG_FILTER).count()) === 1,
      "切回全部条目后标签输入应重新出现",
    );
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).length === totalBefore,
      `切回“全部条目”后应恢复 ${totalBefore} 条`,
      30_000,
    );
  });

  await ctx.screenshot("search-modes-and-tags");
}
