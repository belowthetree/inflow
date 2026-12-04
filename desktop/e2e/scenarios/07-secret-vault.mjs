// 场景 7：密码保险箱闭环与「新收入默认本地」（M3 T3.7）。
//
// 用真实 WebView 验收三件事：
//   1. 密码模式收入：密码只封存本机，描述作为条目正文参与检索与流水线；列表只显示
//      锁形标记，卡片文本不含明文；
//   2. 详情必须点「显示密码」才出现明文（点击前 DOM 里没有），「复制」给出可见状态，
//      切换条目后明文消失，云策略为「本地处理」且开关禁用（private 不可放宽）；
//   3. 默认本地：不勾选 #capture-cloud 的收入（含密码条目）分类工序为
//      skipped + cloud_policy_denied，fake provider 的分类调用数不增加；只有勾选
//      云端开关的收入才会真的调用模型。这条断言同时证明密码条目的描述没有被外发。
//
// 全程断言页面文本、DOM 源、localStorage 与 console error 里都不出现密钥明文。

export const name = "secret-vault";
export const description =
  "密码模式收入 → 列表锁标且无明文 → 描述可检索 → 点击后才显示明文、复制、切条目后消失、云策略本地且开关禁用；默认本地分类工序 skipped + cloud_policy_denied 且 provider 分类调用数不增加，勾选云端后 succeeded 且 +1";

const SECRET = "Zq7-e2e-secret-needle-9f3a";
const SECRET_TITLE = "E2E 密码条目锚点 A71";
/** 只出现在描述里的独特检索锚点（单词、无分隔符，走 FTS 路径）。 */
const SECRET_ANCHOR = "e2edescanchor7f21";
const SECRET_DESC = `E2E 密码条目描述：唯一检索锚点 ${SECRET_ANCHOR}；本条目不请求云端处理。`;
const LOCAL_TITLE = "E2E 默认本地笔记 B72";
const LOCAL_TEXT = "会议纪要：默认本地笔记，收入时没有勾选允许云端处理。";
const CLOUD_TITLE = "E2E 云端开关笔记 C73";
const CLOUD_TEXT = "学习笔记：勾选云端开关后，分类工序应当真的调用模型。";

const REVEAL = '[data-testid="secret-reveal"]';
const PLAINTEXT = '[data-testid="secret-plaintext"]';
const COPY = '[data-testid="secret-copy"]';
const COPY_STATUS = ".detail-secret-copy-status";
const CLOUD_CURRENT = '[data-testid="cloud-policy-current"]';
const CLOUD_TOGGLE = '[data-testid="cloud-policy-toggle"]';
const SECRET_LOCK = '[aria-label="含密码"]';
const SEARCH_INPUT = "#library-search";
const ITEM_LIST = 'ul[aria-label="条目列表"]';

/** 流水线工序：summary 里的状态、阶段名与「结果 JSON」。 */
function readStages(page) {
  return page.$$eval(".job-stage", (nodes) =>
    nodes.map((node) => ({
      name: (node.querySelector(".job-stage-name")?.textContent ?? "").trim(),
      status: (node.querySelector(".job-stage-status")?.textContent ?? "").trim(),
      statusClass: node.querySelector(".job-stage-status")?.className ?? "",
      result: (node.querySelector(".job-json .job-json-block")?.textContent ?? "").trim(),
    })),
  );
}

/** 页面里出现的所有 localStorage 键值（用于证明密钥没有被写进持久化存储）。 */
function readLocalStorage(page) {
  return page.evaluate(() => {
    const entries = [];
    for (let index = 0; index < localStorage.length; index += 1) {
      const key = localStorage.key(index);
      entries.push({ key, value: key ? localStorage.getItem(key) ?? "" : "" });
    }
    return { length: localStorage.length, entries };
  });
}

export async function run(ctx) {
  const { page } = ctx;

  // 场景自洽：只依赖 seed 与前面场景已写入的条目，不依赖它们的计数。
  ctx.assert(
    ctx.fixture.items.length > 1,
    `夹具应至少两条 seed 条目（用于“切换条目”），实际 ${ctx.fixture.items.length}`,
  );
  const otherTitle = ctx.fixture.items[0].title;

  const baselineStats = await ctx.providerStats();
  ctx.assert(
    Array.isArray(baselineStats.classifications),
    `fake provider /healthz 应返回 stats.classifications 数组，实际为 ${JSON.stringify(baselineStats)}`,
  );
  const baselineStorage = await readLocalStorage(page);

  const drawerOpen = async () => (await page.locator(".library-capture-drawer").count()) > 0;
  const openDrawer = async () => {
    if (!(await drawerOpen())) {
      await page.click(".library-capture-toggle");
    }
    await page.waitForSelector("#capture-text", { timeout: 15_000 });
  };
  const closeDrawer = async () => {
    if (await drawerOpen()) {
      await page.click(".library-capture-toggle");
      await page
        .waitForSelector(".library-capture-drawer", { state: "detached", timeout: 15_000 })
        .catch(() => {});
    }
  };
  const waitForDetailTitle = async (title) => {
    await ctx.waitForCondition(
      async () => (await ctx.textOf("#detail-title")).trim() === title,
      `详情标题应为“${title}”`,
      30_000,
    );
  };

  /**
   * 打开某条目的任务详情，点选「流水线处理」，等四道工序与任务终态。
   *
   * 任务中心只按条目聚合任务，所以先按标题找到卡片，再在模态窗里显式点选流水线
   * 任务（最近一条可能是嵌入任务）。
   */
  const openPipelineDetails = async (title) => {
    await page.click('[aria-label="任务中心"]');
    await page.waitForSelector("#task-center-title", { timeout: 15_000 });
    // 默认筛选“进行中”；任务完成后要切到“全部”才看得到。
    await page.locator(".task-filter", { hasText: "全部" }).click();
    await ctx.waitForCondition(
      async () => (await ctx.taskRowTitles()).includes(title),
      `任务中心应出现“${title}”的任务卡，实际为 ${JSON.stringify(await ctx.taskRowTitles())}`,
      90_000,
    );
    const row = page.locator(".task-row", { hasText: title }).first();
    await row.locator("button", { hasText: "详情" }).click();
    await page.waitForSelector('[data-testid="task-details-backdrop"]', { timeout: 15_000 });
    await page.waitForSelector('[data-testid="job-details"]', { timeout: 30_000 });

    const pipelineButton = page.locator(".task-details-job", { hasText: "流水线处理" }).first();
    await ctx.waitForCondition(
      async () => (await pipelineButton.count()) > 0,
      `“${title}”的详情左侧应列出“流水线处理”任务`,
      30_000,
    );
    await pipelineButton.click();

    await ctx.waitForCondition(
      async () => (await readStages(page)).length === 4,
      `“${title}”的任务详情应出现四道工序，实际为 ${JSON.stringify(await readStages(page))}`,
      90_000,
    );
    // 工序记录可能先于任务终态落库：等任务自己变成“已完成”，拿到的 status 才是终态。
    await ctx.waitForCondition(
      async () => (await ctx.textOf(".job-details .task-status")).trim() === "已完成",
      `“${title}”的流水线任务应完成`,
      90_000,
    );
    return readStages(page);
  };

  const closeTaskCenter = async () => {
    if ((await page.locator('[data-testid="task-details-backdrop"]').count()) > 0) {
      await page.click('[aria-label="关闭任务详情"]');
      await page.waitForSelector('[data-testid="task-details-backdrop"]', {
        state: "detached",
        timeout: 15_000,
      });
    }
    await page.click('[aria-label="关闭任务中心"]');
    await page.waitForSelector("#task-center-title", { state: "detached", timeout: 15_000 });
  };

  /** 四道工序都出现，并返回分类工序（`semantic_classification`）的摘要。 */
  const requireStages = (stages, title) => {
    for (const required of [
      "semantic_classification",
      "relation_build",
      "narrative_update",
      "semantic_index",
    ]) {
      ctx.assert(
        stages.some((stage) => stage.name.includes(required)),
        `“${title}”的流水线缺少工序 ${required}，实际为 ${JSON.stringify(stages.map((stage) => stage.name))}`,
      );
    }
    const classification = stages.find((stage) => stage.name.includes("semantic_classification"));
    ctx.assert(
      classification,
      `“${title}”的流水线缺少 semantic_classification 工序，实际为 ${JSON.stringify(stages)}`,
    );
    return classification;
  };

  await ctx.step("记下 fake provider 分类计数与 localStorage 基线", async () => {
    ctx.assert(
      Number.isInteger(baselineStats.classifications.length),
      `stats.classifications.length 应是整数，实际为 ${JSON.stringify(baselineStats.classifications.length)}`,
    );
    ctx.assert(
      Number.isInteger(baselineStorage.length),
      `localStorage.length 应是整数，实际为 ${JSON.stringify(baselineStorage.length)}`,
    );
    process.stdout.write(
      `[e2e] 基线：分类调用 ${baselineStats.classifications.length} 次，localStorage ${baselineStorage.length} 个键\n`,
    );
  });

  await ctx.step("切到密码模式：描述/密码输入与「不渲染云端开关」", async () => {
    await openDrawer();
    // 普通模式先确认云端开关存在（默认不勾选），切到密码模式后它必须消失。
    await page.waitForSelector("#capture-cloud", { timeout: 15_000 });
    const normalChecked = await page.locator("#capture-cloud").isChecked();
    ctx.assert(
      normalChecked === false,
      `普通模式的云端开关默认应不勾选，实际 checked=${normalChecked}`,
    );

    await page.click('[data-testid="capture-mode-secret"]');
    await ctx.waitForCondition(
      async () =>
        (await page.locator('[data-testid="capture-mode-secret"]').getAttribute("aria-pressed")) ===
        "true",
      "「密码」按钮应进入按下态（aria-pressed=\"true\"）",
      15_000,
    );
    ctx.assert(
      (await page.locator('[data-testid="capture-mode-text"]').getAttribute("aria-pressed")) ===
        "false",
      "切到密码模式后「普通」按钮应退出按下态",
    );

    const cloudBoxes = await page.locator("#capture-cloud").count();
    ctx.assert(
      cloudBoxes === 0,
      `密码模式不应渲染 #capture-cloud（private + local_only 固定），实际存在 ${cloudBoxes} 个`,
    );

    const secretType = await page.locator("#capture-secret").getAttribute("type");
    ctx.assert(secretType === "password", `#capture-secret 应是 type=password，实际为 ${secretType}`);
    const autoComplete = await page.locator("#capture-secret").getAttribute("autocomplete");
    ctx.assert(
      autoComplete === "new-password",
      `#capture-secret 的 autoComplete 应为 new-password，实际为 ${autoComplete}`,
    );
    const descLabel = (await page.locator('label[for="capture-text"]').textContent()) ?? "";
    ctx.assert(
      descLabel.trim() === "描述",
      `密码模式下 #capture-text 的 label 应为“描述”，实际为“${descLabel.trim()}”`,
    );
    const secretLabel = (await page.locator('label[for="capture-secret"]').textContent()) ?? "";
    ctx.assert(
      secretLabel.trim() === "密码",
      `#capture-secret 的 label 应为“密码”，实际为“${secretLabel.trim()}”`,
    );
  });

  await ctx.step("收入密码条目（不勾云端）并确认提交后清空明文输入", async () => {
    await page.fill("#capture-text", SECRET_DESC);
    await page.fill("#capture-title", SECRET_TITLE);
    await page.fill("#capture-secret", SECRET);
    // 提交前再确认一次：密码模式没有任何云端开关可勾选。
    ctx.assert(
      (await page.locator("#capture-cloud").count()) === 0,
      "提交密码条目时不应存在 #capture-cloud（否则无法证明默认不请求云端）",
    );
    await page.click(".capture-card button[type=submit]");
    await ctx.waitForText(".capture-meta", "已收入", 30_000);

    const remaining = await page.inputValue("#capture-secret");
    ctx.assert(remaining === "", `收入成功后密钥输入应立即清空，实际仍为 ${JSON.stringify(remaining)}`);
    const bodyText = await page.locator("body").innerText();
    ctx.assert(!bodyText.includes(SECRET), "收入后的页面文本不应出现密钥明文");
  });

  await ctx.step("列表出现密码条目与锁标，卡片不含密钥", async () => {
    await closeDrawer();
    await page.waitForSelector(ITEM_LIST, { timeout: 30_000 });
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).includes(SECRET_TITLE),
      `收入后列表应出现“${SECRET_TITLE}”，实际为 ${JSON.stringify(await ctx.itemTitles())}`,
      30_000,
    );

    const card = page.locator(".item-card", { hasText: SECRET_TITLE }).first();
    const locks = await card.locator(SECRET_LOCK).count();
    ctx.assert(locks === 1, `“${SECRET_TITLE}”的卡片应有 1 个含密码锁标，实际 ${locks} 个`);

    const cardText = await card.innerText();
    ctx.assert(!cardText.includes(SECRET), `条目卡片不应出现密钥明文，实际为“${cardText}”`);
    const snippet = (await card.locator(".item-card-snippet").innerText()).trim();
    ctx.assert(
      snippet.includes(SECRET_ANCHOR),
      `卡片摘要应来自描述（含锚点 ${SECRET_ANCHOR}），实际为“${snippet}”`,
    );

    // 收入命令自动选中新条目：详情此时已渲染，但明文必须还没出现。
    await waitForDetailTitle(SECRET_TITLE);
    const plaintextCount = await page.locator(PLAINTEXT).count();
    ctx.assert(
      plaintextCount === 0,
      `未点「显示密码」前 DOM 不应有 ${PLAINTEXT}，实际存在 ${plaintextCount} 个`,
    );
    const html = await page.content();
    ctx.assert(!html.includes(SECRET), "未点「显示密码」前页面 DOM 源里不应出现密钥明文");
  });

  await ctx.step(`用描述里的独特词“${SECRET_ANCHOR}”检索命中该条目`, async () => {
    await page.fill(SEARCH_INPUT, SECRET_ANCHOR);
    await ctx.waitForCondition(
      async () =>
        (await ctx.textOf(".library-total")).includes("1 条匹配") &&
        (await ctx.itemTitles()).length === 1,
      `按描述检索应只剩 1 条并显示“1 条匹配”，实际页头为“${(await ctx.textOf(".library-total")).trim()}”，标题为 ${JSON.stringify(await ctx.itemTitles())}`,
      30_000,
    );
    ctx.assert(
      (await ctx.itemTitles())[0] === SECRET_TITLE,
      `描述检索的结果应为“${SECRET_TITLE}”，实际为 ${JSON.stringify(await ctx.itemTitles())}`,
    );
  });

  await ctx.step("打开详情：点「显示密码」后明文才出现，「复制」给出可见状态", async () => {
    const card = page.locator(".item-card", { hasText: SECRET_TITLE }).first();
    await card.locator(".item-card-open").click();
    await waitForDetailTitle(SECRET_TITLE);

    const content = (await ctx.textOf(".detail-content")).trim();
    ctx.assert(
      content.includes(SECRET_ANCHOR),
      `详情正文应是描述（含锚点 ${SECRET_ANCHOR}），实际为“${content}”`,
    );
    ctx.assert(
      (await page.locator(PLAINTEXT).count()) === 0,
      "打开详情时明文不应出现（必须点击后才出现）",
    );

    await page.click(REVEAL);
    await ctx.waitForCondition(
      async () => (await ctx.textOf(PLAINTEXT)) === SECRET,
      `点「显示密码」后 ${PLAINTEXT} 的文本应等于密钥`,
      15_000,
    );
    const revealed = await ctx.textOf(PLAINTEXT);
    ctx.assert(revealed === SECRET, `显示的密码应为密钥本身，实际为 ${JSON.stringify(revealed)}`);

    await page.click(COPY);
    await ctx.waitForCondition(
      async () => {
        const status = (await ctx.textOf(COPY_STATUS)).trim();
        return status.includes("已复制到剪贴板") || status.includes("无法访问剪贴板");
      },
      "点「复制」后应给出可见状态（已复制到剪贴板 / 无法访问剪贴板）",
      15_000,
    );
    const copyStatus = (await ctx.textOf(COPY_STATUS)).trim();
    ctx.assert(
      copyStatus.includes("已复制到剪贴板") || copyStatus.includes("无法访问剪贴板"),
      `复制状态文案不符合契约，实际为“${copyStatus}”`,
    );
    // 真实运行时看不出走了哪条分支时，这行 stdout 是唯一证据（WebView 剪贴板可能不可用）。
    process.stdout.write(`[e2e] 复制状态：${copyStatus}\n`);
  });

  await ctx.step("云策略显示「本地处理」且开关禁用（private 不可放宽）", async () => {
    const current = (await ctx.textOf(CLOUD_CURRENT)).trim();
    ctx.assert(current === "本地处理", `密码条目的云策略应为“本地处理”，实际为“${current}”`);
    const disabled = await page.locator(CLOUD_TOGGLE).isDisabled();
    ctx.assert(disabled === true, "密码条目的云策略开关应禁用（private 条目只能在本地处理）");
    const note = (await ctx.textOf(".detail-cloud-note")).trim();
    ctx.assert(
      note === "私密条目只能在本地处理",
      `密码条目应给出“私密条目只能在本地处理”的说明，实际为“${note}”`,
    );
  });

  await ctx.step("切换到别的条目再回来：明文已消失", async () => {
    // 清掉关键词过滤，回到完整列表才能点其他条目。
    await page.fill(SEARCH_INPUT, "");
    await ctx.waitForCondition(
      async () => (await ctx.itemTitles()).length > 1,
      `清空搜索后列表应恢复多条，实际为 ${JSON.stringify(await ctx.itemTitles())}`,
      30_000,
    );

    await page
      .locator(".item-card", { hasText: otherTitle })
      .first()
      .locator(".item-card-open")
      .click();
    await waitForDetailTitle(otherTitle);
    ctx.assert(
      (await page.locator(PLAINTEXT).count()) === 0,
      "切到别的条目后不应再有任何明文节点",
    );

    await page
      .locator(".item-card", { hasText: SECRET_TITLE })
      .first()
      .locator(".item-card-open")
      .click();
    await waitForDetailTitle(SECRET_TITLE);
    const plaintextCount = await page.locator(PLAINTEXT).count();
    ctx.assert(
      plaintextCount === 0,
      `切回密码条目后明文应已消失，实际仍有 ${plaintextCount} 个 ${PLAINTEXT}`,
    );
    const html = await page.content();
    ctx.assert(!html.includes(SECRET), "切换条目回来后页面 DOM 源里不应出现密钥明文");
  });

  await ctx.step("任务详情：四道工序、分类工序 skipped + cloud_policy_denied、分类调用数不变", async () => {
    const stages = await openPipelineDetails(SECRET_TITLE);
    const classification = requireStages(stages, SECRET_TITLE);
    ctx.assert(
      classification.status === "skipped",
      `密码条目的分类工序应为 skipped，实际为 ${classification.status}（${classification.result}）`,
    );
    ctx.assert(
      classification.statusClass.includes("job-stage-status-skipped"),
      `分类工序应带 .job-stage-status-skipped，实际 class 为“${classification.statusClass}”`,
    );
    ctx.assert(
      classification.result.includes("cloud_policy_denied"),
      `分类工序结果 JSON 应含 cloud_policy_denied，实际为“${classification.result}”`,
    );

    const afterSecret = await ctx.providerStats();
    ctx.assert(
      afterSecret.classifications.length === baselineStats.classifications.length,
      `密码条目收入后分类调用数不应增加（基线 ${baselineStats.classifications.length}，实际 ${afterSecret.classifications.length}）：描述没有被外发`,
    );
    process.stdout.write(
      `[e2e] 密码条目流水线后分类调用：${afterSecret.classifications.length} 次（基线 ${baselineStats.classifications.length}）\n`,
    );

    await closeTaskCenter();
  });

  await ctx.step("默认本地：普通模式不勾云端收入 → 分类工序 skipped 且分类调用数不变", async () => {
    const beforeLocal = await ctx.providerStats();
    await openDrawer();
    await page.waitForSelector("#capture-cloud", { timeout: 15_000 });
    const checked = await page.locator("#capture-cloud").isChecked();
    ctx.assert(checked === false, `普通模式云端开关默认应不勾选，实际 checked=${checked}`);
    await page.fill("#capture-text", LOCAL_TEXT);
    await page.fill("#capture-title", LOCAL_TITLE);
    await page.click(".capture-card button[type=submit]");
    await ctx.waitForText(".capture-meta", "已收入", 30_000);
    await closeDrawer();

    const stages = await openPipelineDetails(LOCAL_TITLE);
    const classification = requireStages(stages, LOCAL_TITLE);
    ctx.assert(
      classification.status === "skipped",
      `不勾云端的笔记分类工序应为 skipped，实际为 ${classification.status}（${classification.result}）`,
    );
    ctx.assert(
      classification.result.includes("cloud_policy_denied"),
      `不勾云端的笔记分类工序结果应含 cloud_policy_denied，实际为“${classification.result}”`,
    );
    const afterLocal = await ctx.providerStats();
    ctx.assert(
      afterLocal.classifications.length === beforeLocal.classifications.length,
      `默认本地收入后分类调用数不应增加（收入前 ${beforeLocal.classifications.length}，实际 ${afterLocal.classifications.length}）`,
    );
    process.stdout.write(
      `[e2e] 默认本地笔记后分类调用：${afterLocal.classifications.length} 次（收入前 ${beforeLocal.classifications.length}）\n`,
    );
    await closeTaskCenter();
  });

  await ctx.step("勾选云端开关收入 → 分类工序 succeeded 且分类调用数 +1", async () => {
    const beforeCloud = await ctx.providerStats();
    await openDrawer();
    await page.fill("#capture-text", CLOUD_TEXT);
    await page.fill("#capture-title", CLOUD_TITLE);
    await page.check("#capture-cloud");
    const checked = await page.locator("#capture-cloud").isChecked();
    ctx.assert(checked === true, `勾选后云端开关应为选中，实际 checked=${checked}`);
    await page.click(".capture-card button[type=submit]");
    await ctx.waitForText(".capture-meta", "已收入", 30_000);
    await closeDrawer();

    const stages = await openPipelineDetails(CLOUD_TITLE);
    const classification = requireStages(stages, CLOUD_TITLE);
    ctx.assert(
      classification.status === "succeeded",
      `勾选云端的笔记分类工序应为 succeeded，实际为 ${classification.status}（${classification.result}）`,
    );
    ctx.assert(
      !classification.result.includes("cloud_policy_denied"),
      `勾选云端的分类工序不应被 cloud_policy_denied，实际为“${classification.result}”`,
    );

    const afterCloud = await ctx.providerStats();
    ctx.assert(
      afterCloud.classifications.length === beforeCloud.classifications.length + 1,
      `勾选云端收入后分类调用数应 +1（收入前 ${beforeCloud.classifications.length}，实际 ${afterCloud.classifications.length}）`,
    );
    process.stdout.write(
      `[e2e] 勾选云端笔记后分类调用：${afterCloud.classifications.length} 次（收入前 ${beforeCloud.classifications.length}）\n`,
    );
    await closeTaskCenter();
  });

  await ctx.step("全程未泄漏密钥：页面文本 / DOM / localStorage / console 错误", async () => {
    const bodyText = await page.locator("body").innerText();
    ctx.assert(!bodyText.includes(SECRET), "页面文本不应出现密钥明文");

    const html = await page.content();
    ctx.assert(!html.includes(SECRET), "页面 DOM 源（含属性）不应出现密钥明文");

    const storage = await readLocalStorage(page);
    ctx.assert(
      storage.length === baselineStorage.length,
      `localStorage 键数应从基线 ${baselineStorage.length} 保持不变，实际为 ${storage.length}`,
    );
    ctx.assert(
      !JSON.stringify(storage.entries).includes(SECRET),
      `localStorage 不应出现密钥明文，实际为 ${JSON.stringify(storage.entries)}`,
    );

    const consoleText = ctx.consoleErrorTexts().join("\n");
    ctx.assert(!consoleText.includes(SECRET), "console error / pageerror 不应出现密钥明文");
  });

  await ctx.screenshot("secret-vault");
}
