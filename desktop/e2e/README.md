# `desktop/e2e` — 真实 WebView 端到端骨架（T0.3 / T6.3 / T5.5c）

用 WebView2 远程调试 + Playwright over CDP 驱动**真实 Tauri 桌面应用**，验证：
启动与列表、UI 收入 → 任务中心四道工序 → 详情分类与标签、分类视图计数与过滤、
检索方式（关键词 / 混合 / 语义）与标签过滤、详情的关联跳转 / 所属叙事 / 分类标签
纠错与人工分类锁、任务完成后的列表与分类计数自动刷新，密码保险箱闭环与
「新收入默认本地」（密码收入 → 描述可检索 → 点击后才显示明文 → 分类工序
`cloud_policy_denied`、provider 分类调用数不增加；勾选云端开关后才调用模型），
以及设置页「记忆」分区（三个采集开关的默认值与保存、两步清除行为历史、
条目列表刷新）与 Agent 输入区「允许本次写入」的默认值与发送后复位。

依赖单独放在本目录（`playwright-core` 只连 CDP，不下载浏览器），不改 `desktop/package.json`。

## 前置

1. Node.js ≥ 20.19，`npm install`（本目录，需要网络）。
2. WebView2 运行时（Win11 自带；`HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}`）。
3. 一次 debug 构建：`cd desktop && npm run tauri:dev`（产物
   `desktop/src-tauri/target/debug/inflow-desktop.exe`；debug 构建按 `devUrl` 加载
   `http://127.0.0.1:1420`，所以本骨架会自己拉起 Vite dev server）。
4. Rust 工具链（seed 用 `cargo run -p inflow-core --example e2e_seed`）。

## 运行

```bat
scripts\e2e-webview.cmd
```

它会设置 `INFOWORLD_DATA_DIR=<repo>\target\e2e\data`、默认 `INFOWORLD_LANG=zh-CN`、
`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333 --remote-allow-origins=*`，
然后执行 `node desktop/e2e/run.mjs`（支持透传 `--scenario <name>` 只跑指定场景，如
`scripts\e2e-webview.cmd --scenario i18n-locale-switch` 或 `npm --prefix desktop/e2e run e2e:i18n`）。
也可以直接跑 `node desktop/e2e/run.mjs`（需要 `cargo` 在 PATH 上）。

产物：`target/e2e/report.json` + `target/e2e/screenshots/*.png`。
任一断言失败、`console.error`、`pageerror`、或出现非 favicon 的 404 时退出码非 0；
后续场景依赖前一个场景写入的数据，失败即停止并把后续场景标为未运行。

## 环境变量

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `INFOWORLD_DATA_DIR` | `target/e2e/data` | 数据目录；在 `target/e2e` 下时每次运行前重建 |
| `INFOWORLD_LANG` | `zh-CN` | 锁定 `e2e_seed` 与桌面端系统语言探测基准（`scripts\e2e-webview.cmd` 默认注入 `zh-CN`）；场景 `09` (`i18n-locale-switch`) 会据此动态计算初始/目标语言预期，对无法明确解析为 `zh-CN` 或 `en` 的取值（如 `system` 或不支持的标签）会在启动应用前快速失败 |
| `INFOWORLD_LOCALE_CONFIG` | `target/e2e/locale.json` | 由 `run.mjs` 自动设置，将 `<app_config_dir>/locale.json` 隔离到 `target/e2e/`，避免读写本机用户配置 |
| `INFOWORLD_E2E_SCENARIO` | 无 | 逗号分隔的场景名或编号前缀过滤（等价于 `--scenario`） |
| `INFOWORLD_E2E_CDP_PORT` | `9333` | CDP 端口，必须与 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` 一致 |
| `INFOWORLD_E2E_APP` | `desktop/src-tauri/target/debug/inflow-desktop.exe` | debug 应用路径 |
| `INFOWORLD_E2E_SEED_BIN` | 无 | 已编译的 `e2e_seed`，给了就跳过 `cargo run` |
| `INFOWORLD_E2E_KEEP_DATA` | 无 | `1` = 保留数据目录与 WebView2 profile |
| `INFOWORLD_E2E_SKIP_VITE` | 无 | `1` = 不启动 Vite（应用已内嵌前端资源时） |
| `INFOWORLD_E2E_TIMEOUT_MS` | `120000` | 等待 CDP 端口的上限 |

## 组成

- `fixtures/seed.json` — 六条笔记（工作 / 学习 / 生活 × 2），标题与正文带确定性关键词。
- `fake-provider.mjs` — OpenAI 兼容 chat completions（含 SSE）：按 prompt 内容返回
  分类 JSON 与叙事 JSON；导出 `classifyText` 给 `run.mjs` 与场景 6 计算期望值，保证
  期望与模型回答不会各写一份。`GET /healthz` 暴露调用计数，便于诊断；场景 7 通过
  `ctx.providerStats()` 读它，用分类调用数证明「默认本地」的条目没有外发。
- `crates/inflow-core/examples/e2e_seed.rs` — 通过 `IwCore::open` 打开数据目录、配 provider、
  `capture_text` 写入夹具、`process_jobs(usize::MAX)`，并校验每条都跑完四道工序，
  最后打印一行 JSON 摘要（条目数 / 分类数 / 叙事数 / 每条的分类与标签）。记忆分区
  只有查看 / 反馈入口，所以它还经 `memory_upsert` 写一条候选偏好（列表显示「检索偏好」）
  并排空它触发的重建任务，供场景 08 断言条目列表与「清除行为历史」的保留计数。
- `run.mjs` — 编排：fake provider → seed → Vite → 应用 → CDP → 场景 → 报告 → 清理。
- `scenarios/*.mjs` — 十个场景，断言文本、角色与计数，每步记录耗时。

## 场景与覆盖范围

| # | 场景 | 覆盖 |
| --- | --- | --- |
| 01 | `startup-and-list` | 真实 Tauri 桥接（不是 Mock）、分类侧栏计数等于 seed、条目列表与页头总数 |
| 02 | `capture-pipeline-detail` | UI 收入一条笔记 → 任务中心四道工序 → 详情出现模型分类与标签 |
| 03 | `categories` | 分类计数（含 UI 收入后）、“全部分类”总数、选择分类后的列表与过滤条件 |
| 04 | `search-modes-and-tags` | 检索方式组（`role=group`、默认“关键词”）、混合命中的相关度与片段、语义 ↔ 关键词切换、标签 AND 过滤、叙事视图下控件不渲染 |
| 05 | `detail-context-and-correction` | 关联信息与关联跳转、所属叙事与用途、分类/标签内联纠错与 `role=status` 提示、人工分类锁（流水线重跑不覆盖）、分类计数随纠错刷新 |
| 06 | `auto-refresh-after-settle` | 收入笔记后不切换视图：卡片分类/标签从规则结果自动变成模型结果（T6.0），分类侧栏模型分类计数 +1、规则分类消失 |
| 07 | `secret-vault` | 密码模式收入（不渲染 `#capture-cloud`）→ 列表锁标且卡片无明文 → 描述关键词可检索 → 详情点击「显示密码」后 DOM 才出现明文、复制给出可见状态、切条目后明文消失、云策略「本地处理」+ 开关禁用 → 分类工序 `skipped` + `cloud_policy_denied` 且 `stats.classifications` 不增加；默认本地（普通收入不勾云端）同样 skipped，勾选云端后 `succeeded` 且分类调用数 +1 |
| 08 | `memory-settings` | 设置 →「记忆」分区：三个开关存在、全新数据目录下 `memory-demand-collection` 勾选（T5.1b）而 `memory-store-query-text` / `memory-session-preferences` 不勾、「默认设置」徽标在；关掉采集 → `memory-settings-save` 可用 → 保存 → `memory-settings-saved` + 版本 +1 → 关掉再打开仍是保存值；`memory-clear-history` → 两步确认 → `memory-clear-result` 三个计数 + 条目列表重读（已点开的正文被重置、正文只在 `memory-entry-content` 里）；Agent `agent-allow-writes` 默认不勾、勾选后发送即复位、本轮正常结束；页面文本 / DOM 属性 / `localStorage` 键数 / console error 里没有一次性令牌 |
| 09 | `i18n-locale-switch` | 面向当前 Search-First 四窗口桌面 UI：按 `INFOWORLD_LANG`（`zh-CN` 或 `en`，不支持的值启动前快速失败）动态设定冷启动 `system` 基线并严格断言全部 4 个窗口（`main` / `floating` / `quick-search` / `capture-overlay`）均已挂载且同步 → 冷启动只读不写 `localStorage["inflow.locale"]` 与隔离 `locale.json` → 首次引导第 1 页与目标语言双向切换并校验 4 窗口同步 → 初始主界面与本地信息库浏览基线 → 设置「常规」切换界面与 AI 语言为目标语言、核验 `locale.json` 落盘与 4 窗口同步 → 切换后主界面与浏览视图校验（英文下额外断言无中文残留） → 重开设置核验持久化并「恢复默认」回到 `system` |
| 10 | `subscriptions` | 外部订阅机制 Phase 1–4 实机闭环：设置 → 订阅中心 → 新增并同步本地回环 RSS 2.0 → 新增网页变更监控（CSS `#status` + `li.ads` 广告排除）抓取基线并切换 V2 重同步 → 新增本地只读 Maildir（含无后缀非 ASCII 文件「邮件」，断言无密码输入框）→ 创建并立即运行 AI 定期订阅简报（验证命中 `fake-provider` LLM）→ 打开简报详情核验来源清单并点击邮件来源跳转到邮件信封头视图 → 在「全部条目」打开网页监控详情核验 V2 新内容、`Change Summary` Diff 且无广告残留 |

顺序有依赖：02 收入一条、04/05/06 都建立在前面场景的库状态上；场景 07
只依赖 seed 与已写入的条目，不假设任何计数（每次运行自己收入密码 / 默认本地 /
云端三条），所以可单独阅读；场景 08 只依赖 seed（含一条记忆条目）与设置分区自己
写入的值，三个开关先读后断言。任一场景失败即停止，后续场景标记为未运行
（`report.json` 里只有已跑的场景）。

断言只读真实 DOM：卡片标题 / 片段 / 分类 / `#标签` / `相关度 x.xxx`、详情元信息与
`#detail-title`、`role` 与 `aria-*`、任务中心状态与计数、密码区与云策略的
`data-testid`。每个失败都会带上实际值。

## 场景辅助（`ctx`）

`run.mjs` 的 `makeHarness` 提供：`step` / `screenshot` / `assert` / `textOf` /
`waitForCondition` / `waitForText`，以及读真实 DOM 的
`categoryCounts()`、`itemTitles()`、`itemCategories()`、`itemCards()`（标题 / 片段 /
分类 / `#标签` / 相关度）、`tagList()`（详情里的 `#标签`）、`stageIds()`、
`taskRowTitles()`、`taskCounts()`（任务中心状态统计），外加 `fixture`、
`expectedCategories`、`expectedCategoriesAfterCapture` 与 `expectedFor(title)`
（fake provider 会给该条目的分类与标签）。

另外两个只读辅助：`providerStats()` 用 `fetch` 读 fake provider 的
`GET <baseUrl 去掉 /v1>/healthz`，返回 `{ requests, classifications, narratives,
other, errors }`；`consoleErrorTexts()` 返回本次运行已收集的 console error /
pageerror 文本（场景 7 用它断言密钥没有进日志）。

## 已知限制

- 只跑 debug（devUrl）构建；打包后的 release 用内嵌资源，需 `INFOWORLD_E2E_SKIP_VITE=1`，
  尚未纳入本骨架的验收。
- Vite dev server 不提供 `/favicon.ico`，Chromium 会记一条无 URL 的 404；本骨架把
  favicon 请求代理成 204，并在只剩 favicon 404 时把它记为 warning 而不是失败。
- 应用被强杀会在数据库留下 `jobs.worker` 锁直到租约过期；本骨架每次重建数据目录，
  并以 WM_CLOSE 优雅关闭应用释放锁。
- 场景 6 的收入命令本身会把视图切到“全部条目”（`useLibrary.captureText` 的既有行为），
  所以“不切换视图”指的是收入之后不再做视图切换。分类侧栏只在该视图之外渲染，
  因此计数断言在最后一步切到分类视图读取；视图切换本身不会重读分类
  （`useLibraryCollections` 只在文件页启停时读取），读到的是任务完成时
  `onSettled → collections.refresh()` 写下的数据。
- 场景 6 需要读到“收入后、流水线完成前”的规则分类结果。列表只会在下一轮任务轮询
  （面板关闭时 4 秒）后自动重读，所以这个窗口足够宽；若未来轮询变快、窗口被压到
  一两个 tick 内，该步会带着实际值失败而不是假通过。
- 混合 / 语义检索依赖核心的向量通道。默认 `local_hashing` 通道可用；若核心报告降级，
  场景 4 断言 `.library-degraded-note` 的 `role="status"` 与“降级”文案，不把降级当失败。
- 任务详情模态窗对进行中的任务按 `JOB_DETAILS_POLL_MS`（1.5 秒）静默重读详情
  （T6.4）：流水线任务还排队/刚运行时打开，右侧先显示“尚未开始/正在运行”的说明，
  工序记录落库后同一模态窗内自动出现，不需要关掉重开；终态任务不再轮询。
  场景 2 因此改成收入后立即打开详情，并在不关窗的前提下等四道工序出现。
- 场景 7 的「复制」只要求出现可见状态：WebView2 的剪贴板可能不可用，此时组件显示
  「无法访问剪贴板，请手动选择并复制。」（`role=alert`），场景按
  「已复制到剪贴板 / 无法访问剪贴板」两条都接受，并把实际走到的分支打到 stdout
  （`[e2e] 复制状态：…`）。30 秒自动隐藏的时序不单独等待，只断言「切条目后明文消失」。
- 场景 7 的密码条目在详情里点「显示密码」后明文只存在于 `.detail-secret-value`；
  场景分别断言了点击前的 `page.content()`、切换条目后的页面文本与 DOM 源、以及
  `localStorage` 与 console error 里都没有密钥串。
- 场景 8 的一次性确认令牌不可见，只能反证：申请确认与清除之后都断言
  「`localStorage` 键数从基线不变」「所有元素属性值不含 `token` 字样」「URL 与
  页面文本不含 `token`」。桌面没有独立的行为事件命令，事件由核心在检索 / 提问时
  自行记录，所以 `memory-clear-result` 的 `clearedEvents` 随前面场景的有效操作数
  变化（本次运行 44），场景只断言它是非负整数并把三个计数打到 stdout；
  `clearedDerivedDemands` 恒为 0（没有需求投影），`keptEntries` 必须等于清除前的
  条目列表条数。
- 场景 8 的 Agent 轮次用 fake provider 的固定回答（非流式 `llm` 路径即可完成），
  不校验回答内容，只要求本轮结束、无错误块、复选框已复位；写授权的真实写入路径
  （模型发起 `memory_upsert` / `info_capture` 工具调用）仍不在 E2E 覆盖内。
- `run.mjs` 还设置了 `INFOWORLD_DISABLE_SINGLE_INSTANCE=1`、`INFOWORLD_DISABLE_CONTEXT_MENU=1`、`INFOWORLD_DISABLE_AUTOSTART=1`、`INFOWORLD_DISABLE_BROWSER_BRIDGE=1`、`INFOWORLD_DISABLE_SELECTION_CAPTURE=1` 与 `INFOWORLD_LOCALE_CONFIG=target/e2e/locale.json`，保证 E2E 不会干扰本机已运行桌面实例或覆盖用户系统集成配置。
- 既有场景 `01–08` 编写于 Search-First 主工作台重构之前，选择器仍引用早期 `.app-shell` / `#workspace-tab-*`（`connectPage` 已兼容 `.search-app-shell, .app-shell` 并过滤全部三个辅助浮窗，场景 `09` 已基于当前 Search-First 架构实机验收通过，`01–08` 待后续按需同步迁移）。
- 未覆盖：原生文件对话框、安装包/签名、Agent 真实模型与工具调用、设置页其余分区、
  布局与主题。
