// 场景 8：记忆设置分区与「允许本次写入」（M5 T5.5c）。
//
// 用真实 WebView 验收 T5.5a / T5.5b 的三件事：
//   1. 设置页「记忆」分区的三个采集开关：全新数据目录下 `demand-collection` 默认
//      勾选（T5.1b），另两个默认不勾；只看改动字段的保存按钮、保存后的
//      `settingsRevision` 递增，以及关掉面板再打开后仍是保存后的值；
//   2. 清除行为历史的两步一次性确认：`memory-clear-history` → 确认步骤 →
//      `memory-clear-result` 的三个计数，且条目列表被重新读取（已点开的正文详情
//      被重置，是 `loadEntries` 真实跑过的可观察证据）；
//   3. Agent 输入区「允许本次写入」默认不勾选、勾选后发送即复位，本轮正常结束。
//
// 一次性令牌不落 DOM / localStorage / console：令牌本身不可见，所以断言
// 「localStorage 键数不变」「页面里没有属性值含 token 字样」「URL 不含 token」。
//
// 场景自洽：只依赖 seed（`e2e_seed` 会写入一条用户记忆条目）与前面场景写过的
// 条目；设置与条目状态先读取再断言，不假设初值（只有「全新数据目录」这一前提
// 对三个开关的默认值成立）。

export const name = "memory-settings";
export const description =
  "设置页记忆分区三个开关的默认值与保存（设置版本递增、重开后仍是保存值）、清除行为历史两步一次性确认与三个计数、条目列表刷新，Agent「允许本次写入」默认不勾选且发送后复位；页面文本 / DOM 属性 / localStorage / console error 不含一次性令牌";

const SETTINGS_OPEN = 'button[aria-label="设置"]';
const SETTINGS_CLOSE = 'button[aria-label="关闭设置"]';
const SETTINGS_DIALOG = ".settings-dialog";
const MEMORY_TAB = "#settings-tab-memory";
const MEMORY_PANEL = "#settings-panel-memory";
const DEMAND = '[data-testid="memory-demand-collection"]';
const STORE_TEXT = '[data-testid="memory-store-query-text"]';
const SESSION_PREFS = '[data-testid="memory-session-preferences"]';
const SAVE = '[data-testid="memory-settings-save"]';
const SAVED = '[data-testid="memory-settings-saved"]';
const REVISION = '[data-testid="memory-settings-revision"]';
const DEFAULTS_BADGE = '[data-testid="memory-settings-defaults-badge"]';
const CLEAR = '[data-testid="memory-clear-history"]';
const CLEAR_CONFIRM = '[data-testid="memory-clear-history-confirm"]';
const CLEAR_RESULT = '[data-testid="memory-clear-result"]';
const ENTRY_LIST = '[data-testid="memory-entry-list"]';
const ENTRY = '[data-testid="memory-entry"]';
const ENTRY_CONTENT = '[data-testid="memory-entry-content"]';
const AGENT_TAB = "#workspace-tab-agent";
const ALLOW_WRITES = '[data-testid="agent-allow-writes"]';
const WRITE_GRANT_NOTE = ".agent-write-grant small";
const QUESTION = "#agent-question";
const SEND = ".agent-send-button";
const ANSWER = ".agent-message-agent .agent-message-content";

/** 页面里出现的所有 localStorage 键值（令牌不得落到持久化存储）。 */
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

/**
 * 所有元素属性值里含 `token` 字样的项。
 *
 * 令牌不可见，只能反证：申请确认（令牌只在组件 ref 里）与清除之后都不允许
 * 有属性值把它带进 DOM 源。
 */
function tokenAttributeValues(page) {
  return page.evaluate(() =>
    [...document.querySelectorAll("*")].flatMap((element) =>
      [...element.attributes]
        .filter((attribute) => String(attribute.value).toLowerCase().includes("token"))
        .map((attribute) => `${element.tagName.toLowerCase()}[${attribute.name}]=${attribute.value}`),
    ),
  );
}

export async function run(ctx) {
  const { page } = ctx;

  const baselineStorage = await readLocalStorage(page);
  ctx.assert(
    Number.isInteger(baselineStorage.length),
    `localStorage.length 应是整数，实际为 ${JSON.stringify(baselineStorage.length)}`,
  );

  const openMemorySection = async () => {
    await page.click(SETTINGS_OPEN);
    await page.waitForSelector(SETTINGS_DIALOG, { timeout: 15_000 });
    await page.click(MEMORY_TAB);
    await page.waitForSelector(MEMORY_PANEL, { timeout: 15_000 });
    // 面板先渲染「正在读取记忆设置…」，开关要等真实读取完成后才出现。
    await page.waitForSelector(DEMAND, { timeout: 30_000 });
  };
  const closeSettings = async () => {
    await page.click(SETTINGS_CLOSE);
    await page.waitForSelector(SETTINGS_DIALOG, { state: "detached", timeout: 15_000 });
  };
  /** `memory-settings-revision` 显示的设置版本号（“设置版本 N[· 尚未保存过]”）。 */
  const settingsRevision = async () => {
    const text = (await ctx.textOf(REVISION)).trim();
    const matched = text.match(/设置版本\s*(\d+)/);
    ctx.assert(
      matched,
      `${REVISION} 应显示“设置版本 N”，实际为“${text}”`,
    );
    return Number(matched[1]);
  };
  const checkedState = async (selector) => page.locator(selector).isChecked();

  await ctx.step("记下 localStorage 基线（令牌不得新增键）", async () => {
    process.stdout.write(`[e2e] localStorage 基线：${baselineStorage.length} 个键\n`);
  });

  await ctx.step("打开设置 → 记忆分区：三个开关与「默认设置」徽标", async () => {
    await openMemorySection();
    for (const [label, selector] of [
      ["行为采集", DEMAND],
      ["保存查询文本", STORE_TEXT],
      ["会话后候选偏好", SESSION_PREFS],
    ]) {
      const count = await page.locator(selector).count();
      ctx.assert(count === 1, `记忆分区应有“${label}”开关 ${selector}，实际存在 ${count} 个`);
    }

    // 全新数据目录：T5.1b 之后行为采集默认开启，另外两个仍是关闭。
    const demand = await checkedState(DEMAND);
    ctx.assert(demand === true, `全新数据目录下“行为采集”应默认勾选，实际 checked=${demand}`);
    const storeText = await checkedState(STORE_TEXT);
    ctx.assert(storeText === false, `“保存查询文本”默认应不勾选，实际 checked=${storeText}`);
    const sessionPrefs = await checkedState(SESSION_PREFS);
    ctx.assert(
      sessionPrefs === false,
      `“会话后候选偏好”默认应不勾选，实际 checked=${sessionPrefs}`,
    );

    const defaultsBadges = await page.locator(DEFAULTS_BADGE).count();
    ctx.assert(
      defaultsBadges === 1,
      `全新数据目录应显示「默认设置」徽标 ${DEFAULTS_BADGE}，实际 ${defaultsBadges} 个`,
    );
    const saveDisabled = await page.locator(SAVE).isDisabled();
    ctx.assert(saveDisabled === true, "三个开关都没改时保存按钮应禁用");

    const revision = await settingsRevision();
    process.stdout.write(`[e2e] 记忆设置初始版本：${revision}\n`);
  });

  await ctx.step("关掉“行为采集”→ 保存按钮可用 → 保存 → 版本递增", async () => {
    const revisionBefore = await settingsRevision();
    await page.uncheck(DEMAND);
    await ctx.waitForCondition(
      async () => page.locator(SAVE).isEnabled(),
      "关掉“行为采集”后保存按钮应变为可用",
      15_000,
    );

    await page.click(SAVE);
    await ctx.waitForCondition(
      async () => (await ctx.textOf(SAVED)).includes("记忆设置已保存"),
      `保存后应出现“记忆设置已保存”提示（${SAVED}）`,
      30_000,
    );
    const revisionAfter = await settingsRevision();
    ctx.assert(
      revisionAfter === revisionBefore + 1,
      `保存后设置版本应递增 1（保存前 ${revisionBefore}，实际 ${revisionAfter}）`,
    );
    const savedText = (await ctx.textOf(SAVED)).trim();
    ctx.assert(
      savedText.includes(`版本 ${revisionAfter}`),
      `保存提示应带上新版本 ${revisionAfter}，实际为“${savedText}”`,
    );
    ctx.assert(
      (await page.locator(DEFAULTS_BADGE).count()) === 0,
      "保存过设置后不应再显示「默认设置」徽标",
    );

    const afterSaveStorage = await readLocalStorage(page);
    ctx.assert(
      afterSaveStorage.length === baselineStorage.length,
      `保存记忆设置后 localStorage 键数应保持 ${baselineStorage.length}，实际 ${afterSaveStorage.length}`,
    );
    process.stdout.write(`[e2e] 记忆设置版本：${revisionBefore} → ${revisionAfter}\n`);
  });

  await ctx.step("关掉设置面板再打开：开关仍是保存后的值", async () => {
    await closeSettings();
    await openMemorySection();

    const demand = await checkedState(DEMAND);
    ctx.assert(demand === false, `重开设置后“行为采集”应保持关闭，实际 checked=${demand}`);
    const storeText = await checkedState(STORE_TEXT);
    ctx.assert(storeText === false, `重开设置后“保存查询文本”应仍不勾选，实际 checked=${storeText}`);
    const sessionPrefs = await checkedState(SESSION_PREFS);
    ctx.assert(
      sessionPrefs === false,
      `重开设置后“会话后候选偏好”应仍不勾选，实际 checked=${sessionPrefs}`,
    );

    const revision = await settingsRevision();
    ctx.assert(
      revision >= 2,
      `重开设置后设置版本应是保存后的值（≥ 2），实际 ${revision}`,
    );
  });

  await ctx.step("清除行为历史：两步一次性确认 → 三个计数 → 条目列表刷新", async () => {
    const listCount = await page.locator(ENTRY_LIST).count();
    ctx.assert(listCount === 1, `记忆条目列表 ${ENTRY_LIST} 应存在，实际 ${listCount} 个`);
    const entryCount = await page.locator(ENTRY).count();
    ctx.assert(entryCount >= 1, `条目列表应含 seed 写入的用户条目，实际 ${entryCount} 条`);

    // 列表只是展示投影：正文（带 E2E 标记的标题与正文）不能出现在列表项里。
    const listText = (await ctx.textOf(ENTRY_LIST)).trim();
    ctx.assert(
      !listText.includes("E2E"),
      `条目列表不应出现正文或标题原文，实际为“${listText}”`,
    );

    // 点开条目读取正文（memory_read）：正文此时才出现在 memory-entry-content。
    await page.click(`${ENTRY} .memory-entry-button`);
    await ctx.waitForCondition(
      async () => (await ctx.textOf(ENTRY_CONTENT)).includes("E2E"),
      `点开条目后 ${ENTRY_CONTENT} 应出现正文`,
      30_000,
    );
    const content = (await ctx.textOf(ENTRY_CONTENT)).trim();
    ctx.assert(content.length > 0, "条目正文不应为空");

    await page.click(CLEAR);
    await page.waitForSelector(CLEAR_CONFIRM, { timeout: 15_000 });
    const clearButtons = await page.locator(CLEAR).count();
    ctx.assert(
      clearButtons === 0,
      `申请确认后应隐藏“清除行为历史”按钮、只显示确认步骤，实际仍有 ${clearButtons} 个`,
    );
    const tokenAttrs = await tokenAttributeValues(page);
    ctx.assert(
      tokenAttrs.length === 0,
      `申请确认后 DOM 属性值不应含 token 字样，实际为 ${JSON.stringify(tokenAttrs)}`,
    );

    await page.click(CLEAR_CONFIRM);
    await ctx.waitForCondition(
      async () => (await ctx.textOf(CLEAR_RESULT)).includes("已清除"),
      `确认清除后应出现结果 ${CLEAR_RESULT}`,
      30_000,
    );
    const resultText = (await ctx.textOf(CLEAR_RESULT)).trim();
    const counts = resultText.match(
      /已清除\s*(\d+)\s*条行为事件与\s*(\d+)\s*条派生需求，保留了\s*(\d+)\s*条用户条目/,
    );
    ctx.assert(counts, `清除结果应含三个计数，实际为“${resultText}”`);
    const clearedEvents = Number(counts[1]);
    const clearedDemands = Number(counts[2]);
    const keptEntries = Number(counts[3]);
    process.stdout.write(
      `[e2e] 清除行为历史：事件 ${clearedEvents} / 派生需求 ${clearedDemands} / 保留条目 ${keptEntries}\n`,
    );
    ctx.assert(
      Number.isInteger(clearedEvents) && clearedEvents >= 0,
      `clearedEvents 应是非负整数，实际 ${clearedEvents}`,
    );
    ctx.assert(
      clearedDemands === 0,
      `本次运行没有派生需求投影，clearedDerivedDemands 应为 0，实际 ${clearedDemands}`,
    );
    ctx.assert(
      keptEntries === entryCount,
      `保留的用户条目应等于清除前的列表条数（${entryCount}），实际 ${keptEntries}`,
    );

    // 列表被重新读取：已点开的正文详情被 loadEntries 重置，条数与保留数一致。
    await ctx.waitForCondition(
      async () => (await page.locator(ENTRY_CONTENT).count()) === 0,
      "清除后条目列表应重新读取（已点开的正文详情应被重置）",
      30_000,
    );
    await ctx.waitForCondition(
      async () => (await page.locator(ENTRY).count()) === keptEntries,
      `清除后条目列表应仍有 ${keptEntries} 条用户条目`,
      30_000,
    );
    const clearedState = await ctx.textOf(ENTRY_LIST);
    ctx.assert(
      clearedState.trim().length > 0,
      `清除后条目列表不应为空（保留 ${keptEntries} 条用户条目）`,
    );

    const afterClearStorage = await readLocalStorage(page);
    ctx.assert(
      afterClearStorage.length === baselineStorage.length,
      `清除后 localStorage 键数应保持 ${baselineStorage.length}，实际 ${afterClearStorage.length}`,
    );
  });

  await ctx.step("Agent 面板：「允许本次写入」默认不勾选，发送后复位", async () => {
    // 设置是模态窗：先关掉它才能切到 Agent 页签。
    await closeSettings();
    await page.click(AGENT_TAB);
    await page.waitForSelector(ALLOW_WRITES, { timeout: 15_000 });

    const allowWrites = await checkedState(ALLOW_WRITES);
    ctx.assert(allowWrites === false, `“允许本次写入”默认应不勾选，实际 checked=${allowWrites}`);
    const disabled = await page.locator(ALLOW_WRITES).isDisabled();
    ctx.assert(disabled === false, "空闲时“允许本次写入”不应禁用");
    const note = (await ctx.textOf(WRITE_GRANT_NOTE)).trim();
    ctx.assert(
      note.includes("高风险操作仍需逐次确认"),
      `写授权说明应写明高风险仍需逐次确认，实际为“${note}”`,
    );

    await page.fill(QUESTION, "总结我的信息库");
    await page.check(ALLOW_WRITES);
    const checkedBeforeSend = await checkedState(ALLOW_WRITES);
    ctx.assert(checkedBeforeSend === true, "勾选后“允许本次写入”应为选中状态");

    await page.click(SEND);
    // useAgentStream.ask 在发请求前就把复选框复位：这次授权只作用于本次提问。
    await ctx.waitForCondition(
      async () => (await checkedState(ALLOW_WRITES)) === false,
      `发送后“允许本次写入”应复位为未勾选`,
      15_000,
    );

    await ctx.waitForCondition(
      async () =>
        // 流式期间只有「停止生成」按钮；它消失即本轮结束。发送按钮不能用作判据：
        // 提问后草稿被清空，`disabled={pending || !draft.trim()}` 让它保持禁用。
        (await ctx.textOf(ANSWER)).trim().length > 0 &&
        (await page.locator(".agent-stop-button").count()) === 0 &&
        (await page.locator(".agent-stream-cursor").count()) === 0,
      "Agent 本轮应正常结束（回答非空、停止按钮消失）",
      120_000,
    );
    const answer = (await ctx.textOf(ANSWER)).trim();
    ctx.assert(answer.length > 0, "Agent 回答不应为空");
    const errors = await page.locator(".agent-error").count();
    ctx.assert(errors === 0, `Agent 本轮不应出现错误块，实际 ${errors} 个`);
    const busy = await page.getAttribute(".agent-messages", "aria-busy");
    ctx.assert(busy === "false", `Agent 结束后 aria-busy 应为 false，实际“${busy}”`);
    process.stdout.write(`[e2e] Agent 回答（前 80 字）：${answer.slice(0, 80)}\n`);

    ctx.assert(
      ctx.consoleErrorTexts().length === 0,
      `本次运行不应有 console error / pageerror，实际为 ${JSON.stringify(ctx.consoleErrorTexts())}`,
    );
  });

  await ctx.step("收尾：重新开启“行为采集”并保存", async () => {
    await page.click(SETTINGS_OPEN);
    await page.waitForSelector(SETTINGS_DIALOG, { timeout: 15_000 });
    await page.click(MEMORY_TAB);
    await page.waitForSelector(DEMAND, { timeout: 30_000 });

    const revisionBefore = await settingsRevision();
    const demand = await checkedState(DEMAND);
    ctx.assert(demand === false, `收尾前“行为采集”应仍是保存后的关闭状态，实际 checked=${demand}`);
    await page.check(DEMAND);
    await ctx.waitForCondition(
      async () => page.locator(SAVE).isEnabled(),
      "重新开启“行为采集”后保存按钮应变为可用",
      15_000,
    );
    await page.click(SAVE);
    await ctx.waitForCondition(
      async () => (await ctx.textOf(SAVED)).includes("记忆设置已保存"),
      `收尾保存后应出现“记忆设置已保存”提示（${SAVED}）`,
      30_000,
    );
    const revisionAfter = await settingsRevision();
    ctx.assert(
      revisionAfter > revisionBefore,
      `收尾保存后设置版本应递增（收尾前 ${revisionBefore}，实际 ${revisionAfter}）`,
    );
    const demandAfter = await checkedState(DEMAND);
    ctx.assert(demandAfter === true, `收尾保存后“行为采集”应为勾选，实际 checked=${demandAfter}`);
    process.stdout.write(`[e2e] 收尾记忆设置版本：${revisionBefore} → ${revisionAfter}\n`);
  });

  await ctx.step("全程未泄漏一次性令牌：页面文本 / DOM 属性 / localStorage / console", async () => {
    const bodyText = (await page.locator("body").innerText()).toLowerCase();
    ctx.assert(!bodyText.includes("token"), "页面文本不应出现 token 字样");

    const attributes = await tokenAttributeValues(page);
    ctx.assert(
      attributes.length === 0,
      `DOM 源不应有属性值含 token，实际为 ${JSON.stringify(attributes.slice(0, 5))}`,
    );

    const url = String(page.url()).toLowerCase();
    ctx.assert(!url.includes("token"), `页面 URL 不应带 token，实际为“${url}”`);

    const storage = await readLocalStorage(page);
    ctx.assert(
      storage.length === baselineStorage.length,
      `localStorage 键数应从基线 ${baselineStorage.length} 保持不变，实际 ${storage.length}`,
    );
    ctx.assert(
      !JSON.stringify(storage.entries).toLowerCase().includes("token"),
      `localStorage 不应出现 token，实际为 ${JSON.stringify(storage.entries)}`,
    );

    const consoleText = ctx.consoleErrorTexts().join("\n").toLowerCase();
    ctx.assert(!consoleText.includes("token"), "console error / pageerror 不应出现 token");
  });

  await ctx.screenshot("memory-settings");
}
