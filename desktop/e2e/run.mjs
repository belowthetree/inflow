// WebView E2E orchestration (T0.3).
//
//   1. start the scripted OpenAI-compatible provider on an ephemeral port;
//   2. run `crates/inflow-core/examples/e2e_seed.rs` against a temp data directory
//      with that provider (fixture → captures → one worker pass);
//   3. start the Vite dev server (the debug Tauri build loads `devUrl`) unless
//      one already answers on 127.0.0.1:1420;
//   4. start the debug app with `INFOWORLD_DATA_DIR` and
//      `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=…`;
//   5. drive the real WebView over CDP, run the scenarios, screenshot each one;
//   6. write `target/e2e/report.json` and exit non-zero on any assertion,
//      console error or page error.
//
// Every environment override is documented in `desktop/e2e/README.md`; the
// paths in this file are relative to the repository root so the wrapper
// `scripts/e2e-webview.cmd` can be run from anywhere.

import { spawn } from "node:child_process";
import fs from "node:fs";
import fsp from "node:fs/promises";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { classifyText, startFakeProvider } from "./fake-provider.mjs";
import * as startupScenario from "./scenarios/01-startup.mjs";
import * as captureScenario from "./scenarios/02-capture.mjs";
import * as categoriesScenario from "./scenarios/03-categories.mjs";
import * as searchModesScenario from "./scenarios/04-search-modes-and-tags.mjs";
import * as detailContextScenario from "./scenarios/05-detail-context-and-correction.mjs";
import * as autoRefreshScenario from "./scenarios/06-auto-refresh-after-settle.mjs";
import * as secretVaultScenario from "./scenarios/07-secret-vault.mjs";
import * as memorySettingsScenario from "./scenarios/08-memory-settings.mjs";
import * as i18nLocaleSwitchScenario from "./scenarios/09-i18n-locale-switch.mjs";
import * as subscriptionsScenario from "./scenarios/10-subscriptions.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..");
const OUT_DIR = path.join(REPO_ROOT, "target", "e2e");
const SCREENSHOT_DIR = path.join(OUT_DIR, "screenshots");
const REPORT_PATH = path.join(OUT_DIR, "report.json");
const LOCALE_CONFIG_PATH = path.join(OUT_DIR, "locale.json");
const FIXTURE_PATH = path.join(HERE, "fixtures", "seed.json");
const APPLY_SCENARIOS = [
  startupScenario,
  captureScenario,
  categoriesScenario,
  searchModesScenario,
  detailContextScenario,
  autoRefreshScenario,
  secretVaultScenario,
  memorySettingsScenario,
  i18nLocaleSwitchScenario,
  subscriptionsScenario,
];

const CDP_PORT = Number(process.env.INFOWORLD_E2E_CDP_PORT ?? "9333");
const APP_PATH =
  process.env.INFOWORLD_E2E_APP ??
  path.join(REPO_ROOT, "desktop", "src-tauri", "target", "debug", "inflow-desktop.exe");
const DATA_DIR_ENV = process.env.INFOWORLD_DATA_DIR;
const DATA_DIR = DATA_DIR_ENV ? path.resolve(DATA_DIR_ENV) : path.join(OUT_DIR, "data");
const E2E_LANG = process.env.INFOWORLD_LANG?.trim() || "zh-CN";
const KEEP_DATA = process.env.INFOWORLD_E2E_KEEP_DATA === "1";
const SKIP_VITE = process.env.INFOWORLD_E2E_SKIP_VITE === "1";
const SEED_BIN = process.env.INFOWORLD_E2E_SEED_BIN;
const STARTUP_TIMEOUT_MS = Number(process.env.INFOWORLD_E2E_TIMEOUT_MS ?? "120000");

function parseScenarioFilter(argv, envValue) {
  let raw = envValue ?? "";
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--scenario") {
      const next = argv[index + 1];
      if (!next || next.startsWith("-")) {
        throw new Error("--scenario 需要提供场景名称或前缀（如 i18n-locale-switch）");
      }
      raw = next;
      index += 1;
    } else if (arg.startsWith("--scenario=")) {
      raw = arg.slice("--scenario=".length);
    }
  }
  return raw
    .split(",")
    .map((item) => item.trim().toLowerCase())
    .filter(Boolean);
}

function selectScenarios(allScenarios, filterTokens) {
  if (filterTokens.length === 0) {
    return allScenarios;
  }
  const selected = allScenarios.filter((scenario, index) => {
    const prefix = String(index + 1).padStart(2, "0");
    const nameLower = scenario.name.toLowerCase();
    return filterTokens.some(
      (token) =>
        nameLower === token ||
        nameLower.includes(token) ||
        prefix === token ||
        `${prefix}-${nameLower}`.startsWith(token),
    );
  });
  if (selected.length === 0) {
    const available = allScenarios
      .map((scenario, index) => `${String(index + 1).padStart(2, "0")}:${scenario.name}`)
      .join(", ");
    throw new Error(`未找到匹配 --scenario (${filterTokens.join(",")}) 的场景；可选：${available}`);
  }
  return selected;
}

const report = {
  startedAt: new Date().toISOString(),
  finishedAt: null,
  ok: false,
  lang: E2E_LANG,
  localeConfigPath: LOCALE_CONFIG_PATH,
  cdpPort: CDP_PORT,
  cdpEndpoint: `http://127.0.0.1:${CDP_PORT}`,
  appPath: APP_PATH,
  dataDir: DATA_DIR,
  vite: { started: false, reused: false, url: "http://127.0.0.1:1420/" },
  seed: null,
  scenarios: [],
  consoleErrors: [],
  warnings: [],
  failure: null,
};

function log(message) {
  process.stdout.write(`[e2e] ${message}\n`);
}

function describe(error) {
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

/// Spawn a command and collect its output; resolves even on a non-zero exit.
function run(command, args, options = {}) {
  return new Promise((resolvePromise) => {
    const child = spawn(command, args, {
      cwd: options.cwd ?? REPO_ROOT,
      env: options.env ?? process.env,
      windowsHide: true,
      shell: false,
    });
    let stdout = "";
    let stderr = "";
    child.stdout?.on("data", (chunk) => {
      stdout = (stdout + chunk.toString("utf8")).slice(-40_000);
    });
    child.stderr?.on("data", (chunk) => {
      stderr = (stderr + chunk.toString("utf8")).slice(-40_000);
    });
    child.on("error", (error) => {
      resolvePromise({ code: -1, stdout, stderr: `${stderr}\n${describe(error)}`, error });
    });
    child.on("exit", (code) => resolvePromise({ code: code ?? -1, stdout, stderr }));
  });
}

/// `npm` is a `.cmd` shim on Windows and cannot be spawned without a shell.
function spawnNpm(args, options = {}) {
  if (process.platform === "win32") {
    const command = `npm ${args.join(" ")}`;
    return spawn("cmd.exe", ["/d", "/s", "/c", command], {
      ...options,
      windowsHide: true,
    });
  }
  return spawn("npm", args, { ...options, windowsHide: true });
}

function waitForExit(child, timeoutMs) {
  return new Promise((resolvePromise) => {
    let settled = false;
    const finish = () => {
      if (!settled) {
        settled = true;
        resolvePromise(true);
      }
    };
    child.once("exit", finish);
    setTimeout(() => {
      if (!settled) {
        settled = true;
        resolvePromise(false);
      }
    }, timeoutMs);
  });
}

async function killTree(child, { graceful = false } = {}) {
  if (!child) {
    return;
  }
  const pid = child.pid;
  // 先释放我们这一端的管道：WebView2 / npm 会派生子进程，即使直接子进程退出，
  // 孙进程仍持有写端，Node 的事件循环会因此永远等不到 EOF。
  child.stdout?.destroy();
  child.stderr?.destroy();
  if (process.platform === "win32" && pid) {
    if (graceful) {
      // 不带 /F 的 taskkill 发 WM_CLOSE：应用走 Tauri 的 Exit 分支，
      // core.shutdown() 释放 `jobs.worker` 锁，下一次 E2E 才能立刻启动。
      await run("taskkill", ["/PID", String(pid), "/T"]);
      const exited = child.exitCode !== null || child.signalCode !== null
        ? true
        : await waitForExit(child, 8000);
      if (exited) {
        child.unref?.();
        return;
      }
    }
    // /T /F 同时结束 npm → node、应用 → WebView2 的整棵进程树。
    await run("taskkill", ["/PID", String(pid), "/T", "/F"]);
  } else if (child.exitCode === null && child.signalCode === null) {
    child.kill();
  }
  if (child.exitCode === null && child.signalCode === null) {
    await waitForExit(child, 3000);
  }
  child.unref?.();
}

// ---------------------------------------------------------------------------
// Ports and HTTP
// ---------------------------------------------------------------------------

/// Direct HTTP GET (never through the DSH proxy): CDP and Vite are loopback.
function getJson(url, timeoutMs = 2000) {
  return new Promise((resolvePromise) => {
    const request = http.get(url, { timeout: timeoutMs, agent: false }, (response) => {
      const chunks = [];
      response.on("data", (chunk) => chunks.push(chunk));
      response.on("end", () => {
        const body = Buffer.concat(chunks).toString("utf8");
        resolvePromise({ status: response.statusCode ?? 0, body });
      });
    });
    request.on("timeout", () => {
      request.destroy(new Error("timeout"));
    });
    request.on("error", (error) => resolvePromise({ status: 0, body: "", error }));
  });
}

async function waitForHttpJson(url, timeoutMs, predicate = () => true) {
  const deadline = Date.now() + timeoutMs;
  let last = "";
  while (Date.now() < deadline) {
    const response = await getJson(url, 1500);
    if (response.status === 200) {
      try {
        const parsed = JSON.parse(response.body);
        if (predicate(parsed)) {
          return parsed;
        }
        last = "unexpected payload";
      } catch {
        last = "non-JSON payload";
      }
    } else if (response.error) {
      last = describe(response.error);
    } else {
      last = `HTTP ${response.status}`;
    }
    await sleep(300);
  }
  throw new Error(`等待 ${url} 超时（最后一次：${last}）`);
}

function sleep(ms) {
  return new Promise((resolvePromise) => setTimeout(resolvePromise, ms));
}

async function portIsFree(port) {
  return new Promise((resolvePromise) => {
    const server = net.createServer();
    server.once("error", () => resolvePromise(false));
    server.once("listening", () => server.close(() => resolvePromise(true)));
    server.listen(port, "127.0.0.1");
  });
}

// ---------------------------------------------------------------------------
// Steps 1–4: provider, seed, Vite, app
// ---------------------------------------------------------------------------

async function prepareDirectories() {
  // 产物目录每次重建：旧的失败截图/报告不能混进本次证据。
  await fsp.rm(SCREENSHOT_DIR, { recursive: true, force: true });
  await fsp.mkdir(SCREENSHOT_DIR, { recursive: true });
  if (SEED_BIN && !fs.existsSync(SEED_BIN)) {
    throw new Error(`INFOWORLD_E2E_SEED_BIN 指向的文件不存在：${SEED_BIN}`);
  }
  if (!fs.existsSync(FIXTURE_PATH)) {
    throw new Error(`缺少夹具：${FIXTURE_PATH}`);
  }
  const insideOutput = path.relative(OUT_DIR, DATA_DIR);
  if (!KEEP_DATA) {
    if (insideOutput.startsWith("..") || path.isAbsolute(insideOutput)) {
      report.warnings.push(
        `INFOWORLD_DATA_DIR=${DATA_DIR} 不在 target/e2e 下，保留现有内容（不清空）`,
      );
    } else {
      await fsp.rm(DATA_DIR, { recursive: true, force: true });
      // WebView2 profile 与数据目录同寿命：上一次被强杀后残留的 profile 会让
      // 下一次启动恢复旧会话，等于把不确定状态带进 E2E。
      await fsp.rm(path.join(OUT_DIR, "webview2"), { recursive: true, force: true });
      await fsp.rm(LOCALE_CONFIG_PATH, { force: true });
      await fsp.rm(`${LOCALE_CONFIG_PATH}.tmp`, { force: true });
      await fsp.rm(`${LOCALE_CONFIG_PATH}.bak`, { force: true });
    }
  }
  await fsp.mkdir(DATA_DIR, { recursive: true });
}

async function readFixture() {
  const raw = await fsp.readFile(FIXTURE_PATH, "utf8");
  const fixture = JSON.parse(raw);
  assert(Array.isArray(fixture.items) && fixture.items.length > 0, "夹具必须包含非空 items");
  for (const item of fixture.items) {
    assert(
      typeof item.title === "string" && item.title.trim() && typeof item.text === "string" && item.text.trim(),
      "夹具条目的 title 与 text 都必须是非空字符串",
    );
  }
  return fixture;
}

/// Run the Rust seeder; returns the parsed one-line summary.
async function runSeed(providerBaseUrl, childEnv) {
  const args = [
    "--data-dir",
    DATA_DIR,
    "--provider-base-url",
    providerBaseUrl,
    "--fixture",
    FIXTURE_PATH,
  ];
  log(`运行 seed：${SEED_BIN ? SEED_BIN : "cargo run -p inflow-core --example e2e_seed"} ${args.join(" ")}`);
  const result = SEED_BIN
    ? await run(SEED_BIN, args, { env: childEnv })
    : await run(
        "cargo",
        ["run", "--quiet", "-p", "inflow-core", "--example", "e2e_seed", "--", ...args],
        { env: childEnv },
      );

  if (result.code !== 0) {
    throw new Error(
      `seed 失败（exit ${result.code}）\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`,
    );
  }
  const lines = result.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (!lines[index].startsWith("{")) {
      continue;
    }
    try {
      return JSON.parse(lines[index]);
    } catch {
      // 继续向上找：cargo 的其他输出可能也以 "{" 开头。
    }
  }
  throw new Error(`seed 没有输出 JSON 摘要\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`);
}

async function ensureVite(childEnv) {
  if (SKIP_VITE) {
    log("跳过 Vite（INFOWORLD_E2E_SKIP_VITE=1）：假定应用使用内嵌前端资源");
    return null;
  }
  const ready = await getJson("http://127.0.0.1:1420/", 1500);
  if (ready.status === 200) {
    report.vite.reused = true;
    log("复用已在 127.0.0.1:1420 上的 Vite dev server");
    return null;
  }

  const desktopDir = path.join(REPO_ROOT, "desktop");
  const child = spawnNpm(["run", "dev"], { cwd: desktopDir, env: childEnv, stdio: ["ignore", "pipe", "pipe"] });
  report.vite.started = true;
  let output = "";
  child.stdout?.on("data", (chunk) => {
    output = (output + chunk.toString("utf8")).slice(-8000);
  });
  child.stderr?.on("data", (chunk) => {
    output = (output + chunk.toString("utf8")).slice(-8000);
  });
  child.on("exit", (code) => {
    output += `\n[vite exited ${code}]`;
  });

  // Vite serves HTML, not JSON: poll the entry document directly.
  const deadline = Date.now() + 90_000;
  while (Date.now() < deadline) {
    const response = await getJson("http://127.0.0.1:1420/", 1500);
    if (response.status === 200 && response.body.includes('id="root"')) {
      log("Vite dev server 已就绪");
      return child;
    }
    await sleep(300);
  }
  await killTree(child);
  throw new Error(`Vite dev server 未就绪\n${output}`);
}

async function startApp(childEnv) {
  if (!fs.existsSync(APP_PATH)) {
    throw new Error(
      `找不到 debug 应用：${APP_PATH}\n先运行 "cd desktop && npm run tauri:dev" 生成一次 debug 构建，或用 INFOWORLD_E2E_APP 指定可执行文件`,
    );
  }
  if (!(await portIsFree(CDP_PORT))) {
    throw new Error(
      `端口 ${CDP_PORT} 已被占用（可能是另一个开了远程调试的应用）。关闭它，或设置 INFOWORLD_E2E_CDP_PORT`,
    );
  }
  log(`启动应用：${APP_PATH}`);
  const child = spawn(APP_PATH, [], {
    cwd: REPO_ROOT,
    env: childEnv,
    windowsHide: false,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  child.stdout?.on("data", (chunk) => {
    output = (output + chunk.toString("utf8")).slice(-8000);
  });
  child.stderr?.on("data", (chunk) => {
    output = (output + chunk.toString("utf8")).slice(-8000);
  });
  child.on("exit", (code) => {
    output += `\n[app exited ${code}]`;
  });

  try {
    const version = await waitForHttpJson(
      `http://127.0.0.1:${CDP_PORT}/json/version`,
      STARTUP_TIMEOUT_MS,
      (payload) => typeof payload?.webSocketDebuggerUrl === "string",
    );
    report.appVersion = version.Browser ?? null;
    log(`CDP 已就绪：${version.Browser ?? "unknown"} @ ${version.webSocketDebuggerUrl}`);
  } catch (error) {
    await killTree(child);
    throw new Error(
      `${describe(error)}\n应用输出：\n${output}\n` +
        "WebView2 远程调试可能不可用：确认已安装 WebView2 运行时、没有其它实例占用同一 profile，并检查 WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
    );
  }
  return { child, output: () => output };
}

// ---------------------------------------------------------------------------
// CDP page + harness helpers
// ---------------------------------------------------------------------------

const ATTACHED_PAGES = new WeakSet();
const PAGE_404S = new WeakMap();
const ALL_404S = new Set();

/// Dev-server noise that is not an application error.
///
/// Vite never serves `/favicon.ico` (the shell has no icon link), so Chromium
/// logs "Failed to load resource: 404" without the URL. The run therefore
/// tracks every 404 response cross-page: a resource error is ignored only while
/// *every* observed 404 is the favicon; any tracked non-favicon 404 keeps the
/// message fatal. The ignored message is still recorded as a warning.
function isFaviconNoise(text, failedUrls) {
  return (
    text.includes("Failed to load resource") &&
    failedUrls.every((url) => /\/favicon\.ico$/i.test(url))
  );
}

function attachDiagnostics(page) {
  if (ATTACHED_PAGES.has(page)) {
    return;
  }
  ATTACHED_PAGES.add(page);
  const failed = new Set();
  PAGE_404S.set(page, failed);
  page.on("response", (response) => {
    if (response.status() === 404) {
      failed.add(response.url());
      ALL_404S.add(response.url());
    }
  });
  page.on("console", (message) => {
    if (message.type() !== "error") {
      return;
    }
    const text = message.text();
    if (isFaviconNoise(text, [...ALL_404S])) {
      report.warnings.push(`忽略资源 404（dev server 无 favicon）：${page.url()} · ${text}`);
      return;
    }
    report.consoleErrors.push({ kind: "console", text, url: page.url() });
  });
  page.on("pageerror", (error) => {
    report.consoleErrors.push({ kind: "pageerror", text: describe(error), url: page.url() });
  });
  // 后续的 favicon 请求直接给 204，避免每次重载都多一条 404。
  void page.route("**/favicon.ico", (route) => route.fulfill({ status: 204, body: "" })).catch(() => {});
}

async function connectPage(chromium) {
  const browser = await chromium.connectOverCDP(report.cdpEndpoint, { timeout: 30_000 });
  for (const page of browser.contexts().flatMap((context) => context.pages())) {
    attachDiagnostics(page);
  }

  const deadline = Date.now() + 90_000;
  while (Date.now() < deadline) {
    const pages = browser
      .contexts()
      .flatMap((context) => context.pages())
      .filter(
        (page) =>
          !/\/(?:floating|quick-search|capture-overlay)\.html(?:[?#]|$)/i.test(page.url()),
      );
    for (const page of pages) {
      attachDiagnostics(page);
      try {
        await page.waitForSelector(".search-app-shell, .app-shell", { timeout: 4000 });
        return { browser, page };
      } catch {
        const diagnosis = await page
          .evaluate(() => ({
            url: location.href,
            readyState: document.readyState,
            rootChildren: document.getElementById("root")?.childElementCount ?? -1,
            bodyText: (document.body?.innerText ?? "").slice(0, 200),
          }))
          .catch((inner) => ({ error: describe(inner) }));
        report.pageDiagnostics = report.pageDiagnostics ?? [];
        if (report.pageDiagnostics.length < 10) {
          report.pageDiagnostics.push(diagnosis);
        }
      }
    }
    await sleep(500);
  }
  await browser.close().catch(() => {});
  throw new Error(
    `CDP 已连接但找不到应用主页面；页面诊断：${JSON.stringify(report.pageDiagnostics ?? [])}；` +
      `页面错误：${JSON.stringify(report.consoleErrors)}`,
  );
}

function makeHarness(page, state) {
  const steps = [];
  const screenshots = [];
  const step = async (name, fn) => {
    const started = Date.now();
    log(`▸ ${name}`);
    try {
      await fn();
      steps.push({ name, ok: true, durationMs: Date.now() - started });
    } catch (error) {
      steps.push({ name, ok: false, error: describe(error), durationMs: Date.now() - started });
      throw error;
    }
  };

  const screenshot = async (label) => {
    const scenarioIndex = String(state.scenarioIndex + 1).padStart(2, "0");
    const file = path.join(SCREENSHOT_DIR, `${scenarioIndex}-${state.scenarioName}-${label}.png`);
    await page.screenshot({ path: file });
    screenshots.push(path.relative(REPO_ROOT, file).split(path.sep).join("/"));
    log(`  截图 ${path.relative(REPO_ROOT, file)}`);
  };

  const textOf = async (selector) => {
    const locator = page.locator(selector).first();
    if ((await locator.count()) === 0) {
      return "";
    }
    return locator.innerText();
  };

  const waitForCondition = async (predicate, message, timeoutMs = 30_000) => {
    const deadline = Date.now() + timeoutMs;
    let last = null;
    while (Date.now() < deadline) {
      try {
        if (await predicate()) {
          return;
        }
      } catch (error) {
        last = error;
      }
      await sleep(250);
    }
    throw new Error(`${message}（等待 ${timeoutMs}ms 超时${last ? `：${describe(last)}` : ""}）`);
  };

  const categoryCounts = () =>
    page.$$eval(".library-category-button", (nodes) =>
      nodes
        .map((node) => ({
          name: (node.querySelector(".library-category-name")?.textContent ?? "").trim(),
          count: Number((node.querySelector(".library-category-count")?.textContent ?? "").trim()),
        }))
        .filter((entry) => entry.name && entry.name !== "全部分类" && Number.isFinite(entry.count)),
    );

  const itemTitles = () => page.$$eval(".item-card-title", (nodes) => nodes.map((node) => node.textContent.trim()));
  const itemCategories = () =>
    page.$$eval(".item-card-category", (nodes) => nodes.map((node) => node.textContent.trim()));
  const tagList = () => page.$$eval(".tag-list li", (nodes) => nodes.map((node) => node.textContent.trim()));
  const stageIds = () => page.$$eval(".job-stage-name", (nodes) => nodes.map((node) => node.textContent.trim()));
  const taskRowTitles = () => page.$$eval(".task-row h3", (nodes) => nodes.map((node) => node.textContent.trim()));
  /// 条目卡片（关键词列表与语义命中列表共用同一套 class）：标题、片段、分类、
  /// `#标签` 与相关度，用于断言列表真实渲染的结果而不是只看条数。
  const itemCards = () =>
    page.$$eval(".item-card", (nodes) =>
      nodes.map((node) => ({
        title: (node.querySelector(".item-card-title")?.textContent ?? "").trim(),
        snippet: (node.querySelector(".item-card-snippet")?.textContent ?? "").trim(),
        category: (node.querySelector(".item-card-category")?.textContent ?? "").trim(),
        tags: [...node.querySelectorAll(".item-card-tags span")].map((span) =>
          (span.textContent ?? "").trim(),
        ),
        score: (node.querySelector(".item-card-score")?.textContent ?? "").trim(),
      })),
    );
  /// 任务中心的状态统计（“排队 / 进行中 / 待重试 / 失败 / 完成” → 数字）。
  const taskCounts = () =>
    page.$$eval(".task-counts > span", (nodes) => {
      const counts = {};
      for (const node of nodes) {
        const label = (node.firstChild?.textContent ?? "").trim();
        const value = Number((node.querySelector("strong")?.textContent ?? "").trim());
        if (label && Number.isFinite(value)) {
          counts[label] = value;
        }
      }
      return counts;
    });

  /// fake provider 的调用统计（`GET /healthz`，baseUrl 去掉末尾 `/v1`）。
  ///
  /// 场景用它证明「默认本地」的条目没有把正文发给分类模型：分类工序被
  /// `cloud_policy_denied` 跳过时 `stats.classifications.length` 不应增加，
  /// 只有显式允许云端处理的收入才会 +1。
  const providerStats = async () => {
    const root = String(state.providerBaseUrl ?? "").replace(/\/v1\/?$/, "");
    assert(root, "场景缺少 fake provider 地址（run.mjs 未把 providerBaseUrl 放进 state）");
    const url = `${root}/healthz`;
    let response;
    try {
      response = await fetch(url, { signal: AbortSignal.timeout(5000) });
    } catch (error) {
      throw new Error(`读取 ${url} 失败：${describe(error)}`);
    }
    assert(response.ok, `GET ${url} 应返回 2xx，实际 HTTP ${response.status}`);
    const payload = await response.json();
    assert(
      payload?.ok === true && payload.stats,
      `GET ${url} 应返回 { ok: true, stats }，实际为 ${JSON.stringify(payload)}`,
    );
    return payload.stats;
  };

  /// 本次运行收集到的 console error / pageerror 文本（只读快照，不改变既有判定）。
  const consoleErrorTexts = () => report.consoleErrors.map((entry) => entry.text);

  return {
    page,
    allPages: state.allPages,
    lang: state.lang,
    localeConfigPath: state.localeConfigPath,
    fixture: state.fixture,
    expectedCategories: state.expectedCategories,
    expectedCategoriesAfterCapture: state.expectedCategoriesAfterCapture,
    expectedFor: (title) => {
      const expected = state.expectedByTitle.get(title);
      if (!expected) {
        throw new Error(`测试期望里没有条目“${title}”`);
      }
      return expected;
    },
    steps,
    screenshots,
    step,
    screenshot,
    assert,
    textOf,
    waitForCondition,
    waitForText: (selector, text, timeoutMs) =>
      waitForCondition(
        async () => (await textOf(selector)).includes(text),
        `应在 ${selector} 中看到“${text}”`,
        timeoutMs,
      ),
    categoryCounts,
    itemTitles,
    itemCategories,
    itemCards,
    tagList,
    stageIds,
    taskRowTitles,
    taskCounts,
    providerStats,
    consoleErrorTexts,
  };
}

// ---------------------------------------------------------------------------
// Expectations
// ---------------------------------------------------------------------------

function buildExpectations(fixture, captured) {
  const expectedByTitle = new Map();
  const seedCounts = new Map();
  const allCounts = new Map();
  const add = (counts, item) => {
    const classified = classifyText(`${item.title}\n${item.text}`);
    counts.set(classified.category, (counts.get(classified.category) ?? 0) + 1);
    return classified;
  };
  for (const item of fixture.items) {
    const classified = add(seedCounts, item);
    add(allCounts, item);
    expectedByTitle.set(item.title, { category: classified.category, tags: classified.tags });
  }
  const capturedClassified = add(allCounts, captured);
  expectedByTitle.set(captured.title, {
    category: capturedClassified.category,
    tags: capturedClassified.tags,
  });

  const toList = (counts) =>
    [...counts.entries()]
      .map(([name, count]) => ({ name, count }))
      .sort((left, right) => right.count - left.count || left.name.localeCompare(right.name));

  return {
    expectedByTitle,
    seedCategories: toList(seedCounts),
    allCategories: toList(allCounts),
  };
}

function verifySeed(seed, fixture, expectations) {
  assert(
    seed.items === fixture.items.length,
    `seed 摘要 items=${seed.items}，应为 ${fixture.items.length}`,
  );
  assert(
    seed.categories === expectations.seedCategories.length,
    `seed 摘要 categories=${seed.categories}，应为 ${expectations.seedCategories.length}`,
  );
  assert(
    seed.narratives >= expectations.seedCategories.length,
    `seed 摘要 narratives=${seed.narratives}，至少应为分类数 ${expectations.seedCategories.length}`,
  );
  const byId = new Map((seed.classifications ?? []).map((entry) => [entry.title, entry]));
  assert(
    byId.size === fixture.items.length,
    `seed 摘要应只含 ${fixture.items.length} 条夹具条目，实际 ${byId.size} 条`,
  );
  // 场景 08 的记忆分区只有查看 / 反馈入口，条目列表必须有 seed 写入的那一条，
  // 否则「清除行为历史」的保留计数与列表刷新都无从断言。
  assert(
    seed.memoryEntries === 1,
    `seed 摘要 memoryEntries=${seed.memoryEntries}，应为 1（记忆条目夹具）`,
  );
  for (const item of fixture.items) {
    const expected = expectations.expectedByTitle.get(item.title);
    const actual = byId.get(item.title);
    assert(actual, `seed 摘要缺少条目“${item.title}”`);
    assert(
      actual.category === expected.category,
      `“${item.title}” 的分类应为 ${expected.category}，seed 写入 ${actual.category}`,
    );
    assert(
      JSON.stringify([...(actual.tags ?? [])].sort()) === JSON.stringify([...expected.tags].sort()),
      `“${item.title}” 的标签应为 ${JSON.stringify(expected.tags)}，seed 写入 ${JSON.stringify(actual.tags)}`,
    );
  }
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function main() {
  const scenarioFilter = parseScenarioFilter(
    process.argv.slice(2),
    process.env.INFOWORLD_E2E_SCENARIO,
  );
  const scenariosToRun = selectScenarios(APPLY_SCENARIOS, scenarioFilter);
  for (const scenario of scenariosToRun) {
    if (typeof scenario.validateConfig === "function") {
      scenario.validateConfig({ lang: E2E_LANG });
    }
  }
  await prepareDirectories();
  const fixture = await readFixture();
  const expectations = buildExpectations(fixture, {
    title: captureScenario.CAPTURED.title,
    text: captureScenario.CAPTURED.text,
  });

  const provider = await startFakeProvider();
  log(`fake provider 监听 ${provider.baseUrl}`);

  const baseEnv = {
    ...process.env,
    INFOWORLD_LANG: E2E_LANG,
    NO_PROXY: "127.0.0.1,localhost,::1",
    no_proxy: "127.0.0.1,localhost,::1",
  };

  let viteChild = null;
  let app = null;
  let browser = null;

  try {
    report.seed = await runSeed(provider.baseUrl, baseEnv);
    verifySeed(report.seed, fixture, expectations);
    log(
      `seed 完成：${report.seed.items} 条 / ${report.seed.categories} 个分类 / ` +
        `${report.seed.narratives} 条叙事 / ${report.seed.processedJobs} 个任务`,
    );

    viteChild = await ensureVite(baseEnv);

    const appEnv = {
      ...baseEnv,
      INFOWORLD_DATA_DIR: DATA_DIR,
      INFOWORLD_LANG: E2E_LANG,
      INFOWORLD_LOCALE_CONFIG: LOCALE_CONFIG_PATH,
      INFOWORLD_DISABLE_SINGLE_INSTANCE: "1",
      INFOWORLD_DISABLE_CONTEXT_MENU: "1",
      INFOWORLD_DISABLE_AUTOSTART: "1",
      INFOWORLD_DISABLE_BROWSER_BRIDGE: "1",
      INFOWORLD_DISABLE_SELECTION_CAPTURE: "1",
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT} --remote-allow-origins=*`,
      WEBVIEW2_USER_DATA_FOLDER: path.join(OUT_DIR, "webview2"),
    };
    app = await startApp(appEnv);

    const { chromium } = await import("playwright-core");
    const connected = await connectPage(chromium);
    browser = connected.browser;
    const page = connected.page;
    log(`已连接页面：${page.url()}`);

    // 所有 WebView2 页面（主窗口 + 悬浮球 + 快搜 + 采集提示）的 error 都算失败；
    // favicon 404 这类 dev server 噪点记 warning，由 attachDiagnostics 过滤。
    for (const otherPage of browser.contexts().flatMap((context) => context.pages())) {
      attachDiagnostics(otherPage);
    }

    for (const scenario of scenariosToRun) {
      const state = {
        scenarioIndex: report.scenarios.length,
        scenarioName: scenario.name,
        allPages: () => browser.contexts().flatMap((context) => context.pages()),
        lang: E2E_LANG,
        localeConfigPath: LOCALE_CONFIG_PATH,
        fixture,
        expectedByTitle: expectations.expectedByTitle,
        expectedCategories: expectations.seedCategories,
        expectedCategoriesAfterCapture: expectations.allCategories,
        providerBaseUrl: provider.baseUrl,
      };
      const harness = makeHarness(page, state);
      const entry = {
        name: scenario.name,
        description: scenario.description,
        ok: false,
        steps: [],
        screenshots: [],
        error: null,
      };
      log(`— 场景 ${state.scenarioIndex + 1}/${scenariosToRun.length}：${scenario.name}`);
      try {
        await scenario.run(harness);
        entry.ok = true;
      } catch (error) {
        entry.error = describe(error);
        log(`  ✗ ${entry.error}`);
        // 失败现场：截图 + 去掉标签的可见文本，省得靠猜 DOM 状态。
        const failureShot = path.join(SCREENSHOT_DIR, `${String(state.scenarioIndex + 1).padStart(2, "0")}-${scenario.name}-failure.png`);
        await page.screenshot({ path: failureShot }).catch(() => {});
        entry.failureScreenshot = path.relative(REPO_ROOT, failureShot).split(path.sep).join("/");
        entry.domText = await page
          .locator("body")
          .innerText()
          .then((text) => text.slice(0, 4000))
          .catch((dumpError) => `dom dump failed: ${describe(dumpError)}`);
        report.scenarios.push(entry);
        // 后续场景依赖前一个场景写入的数据，失败即停止。
        break;
      } finally {
        entry.steps = harness.steps;
        entry.screenshots = harness.screenshots;
        if (!report.scenarios.includes(entry)) {
          report.scenarios.push(entry);
        }
      }
    }
  } finally {
    if (browser) {
      await browser.close().catch(() => {});
    }
    if (app) {
      await killTree(app.child, { graceful: true });
    }
    if (viteChild) {
      await killTree(viteChild);
    }
    await provider.close().catch(() => {});
  }

  const failed = report.scenarios.filter((scenario) => !scenario.ok);
  report.ok = failed.length === 0 && report.consoleErrors.length === 0;
  if (failed.length > 0) {
    report.failure = `${failed.length} 个场景失败：${failed.map((scenario) => scenario.name).join(", ")}`;
  } else if (report.consoleErrors.length > 0) {
    report.failure = `出现 ${report.consoleErrors.length} 条 console error / pageerror`;
  }
  report.finishedAt = new Date().toISOString();
  report.http404 = [...ALL_404S];
  await fsp.writeFile(REPORT_PATH, `${JSON.stringify(report, null, 2)}\n`, "utf8");
  log(`报告：${path.relative(REPO_ROOT, REPORT_PATH)}`);

  if (!report.ok) {
    log(`✗ ${report.failure}`);
    if (report.seed) {
      log(`seed 摘要：${JSON.stringify(report.seed.classifications ?? [])}`);
    }
    await exitWhenFlushed(1);
    return;
  }
  log(`✓ ${report.scenarios.length} 个场景通过`);
  await exitWhenFlushed(0);
}

/// 结束进程时先冲刷 stdout，再给残留句柄（WebView2 / npm 管道）一次机会退出。
async function exitWhenFlushed(code) {
  await new Promise((resolve) => process.stdout.write("", resolve));
  process.exitCode = code;
  const guard = setTimeout(() => process.exit(code), 500);
  guard.unref();
}

process.on("unhandledRejection", (reason) => {
  log(`✗ 未处理的 Promise 拒绝：${describe(reason)}`);
  process.exitCode = 1;
});

await main().catch(async (error) => {
  report.failure = describe(error);
  report.finishedAt = new Date().toISOString();
  await fsp.mkdir(OUT_DIR, { recursive: true });
  await fsp.writeFile(REPORT_PATH, `${JSON.stringify(report, null, 2)}\n`, "utf8").catch(() => {});
  log(`✗ ${describe(error)}`);
  log(`报告：${path.relative(REPO_ROOT, REPORT_PATH)}`);
  await exitWhenFlushed(1);
});
