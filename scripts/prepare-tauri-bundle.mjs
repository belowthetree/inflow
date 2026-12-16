#!/usr/bin/env node
/**
 * 跨平台 Tauri 打包资源准备脚本（Plan §5.7 / §16）。
 *
 * - Windows (`win32`): 转发到 `scripts/prepare-tauri-bundle.ps1`，复用既有的 PE 架构校验、
 *   DirectML 1.15+ 版本检查、`ort-sys` 缓存恢复与 Windows 签名辅助逻辑；
 * - macOS (`darwin`): 编译 `inflow-cli` release 二进制并暂存为
 *   `desktop/src-tauri/binaries/inflow-<target>`，校验并暂存 `libpdfium.dylib` 与
 *   静态 Metal `whisper-cli-<target>`，使用 `file`、`lipo -archs`、`otool -D`/`otool -L`
 *   验证 Mach-O `arm64`（或对应目标架构）且无任何 `/opt/homebrew`、`/usr/local` 等
 *   本机绝对路径动态库泄漏。
 */

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, "..");
const TAURI_DIR = path.join(REPO_ROOT, "desktop", "src-tauri");
const BINARIES_DIR = path.join(TAURI_DIR, "binaries");

const ALLOWED_MACOS_DYLIB_PREFIXES = [
  "/usr/lib/",
  "/System/Library/",
  "@rpath/",
  "@loader_path/",
  "@executable_path/",
];

function printUsage() {
  console.log(`用法: node scripts/prepare-tauri-bundle.mjs [选项]

通用选项:
  -h, --help                  显示本帮助信息

macOS 选项:
  --target <triple>           目标三元组（默认 TAURI_ENV_TARGET_TRIPLE 或当前宿主机）
  --pdfium-dylib <path>       指定真实 libpdfium.dylib 路径
  --whisper-cli <path>        指定真实 whisper-cli 路径
  --skip-cli-build            跳过 cargo build --release -p inflow-cli --bin inflow
  --allow-missing-whisper     缺少 whisper-cli 时生成诊断用覆盖配置（禁止用于正式发布）

Windows 说明:
  在 Windows 上默认转发至 scripts/prepare-tauri-bundle.ps1。`);
}

function runChecked(cmd, args, options = {}) {
  const result = spawnSync(cmd, args, {
    encoding: "utf8",
    ...options,
  });
  if (result.error) {
    throw new Error(`执行 ${cmd} 失败: ${result.error.message}`);
  }
  if (result.status !== 0) {
    const stderr = (result.stderr || "").trim();
    const stdout = (result.stdout || "").trim();
    throw new Error(
      `命令退出码异常 (${result.status}): ${cmd} ${args.join(" ")}${stderr ? `\n${stderr}` : stdout ? `\n${stdout}` : ""}`,
    );
  }
  return result.stdout || "";
}

function sha256Short(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex").slice(0, 12);
}

function formatFileSummary(filePath) {
  const stat = fs.statSync(filePath);
  const mb = (stat.size / (1024 * 1024)).toFixed(2);
  return `${filePath}  (${mb} MB, sha256=${sha256Short(filePath)})`;
}

function expectedMachOArch(targetTriple) {
  if (targetTriple.startsWith("aarch64-") || targetTriple.startsWith("arm64-")) {
    return "arm64";
  }
  if (targetTriple.startsWith("x86_64-")) {
    return "x86_64";
  }
  throw new Error(`[错误] 不支持的 macOS 目标三元组: ${targetTriple}`);
}

function assertMacosMachO(filePath, label, expectedArch) {
  if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) {
    throw new Error(`[错误] ${label} 文件不存在: ${filePath}`);
  }
  const size = fs.statSync(filePath).size;
  if (size <= 0) {
    throw new Error(`[错误] ${label} 为空文件，拒绝作为发布资产: ${filePath}`);
  }

  const fileOut = runChecked("/usr/bin/file", ["-b", filePath]).trim();
  if (!fileOut.includes("Mach-O")) {
    throw new Error(
      `[错误] ${label} 不是有效的 Mach-O 二进制: ${filePath} (file="${fileOut}")`,
    );
  }

  const archsOut = runChecked("/usr/bin/lipo", ["-archs", filePath]).trim();
  const archs = archsOut.split(/\s+/).filter(Boolean);
  if (!archs.includes(expectedArch)) {
    throw new Error(
      `[错误] ${label} 架构不匹配: 期望包含 ${expectedArch}，实际为 [${archs.join(", ")}] (${filePath})`,
    );
  }

  // `otool -D` returns the dylib's own install name on line 2 (if file is a dylib).
  const installIdLines = runChecked("/usr/bin/otool", ["-D", filePath])
    .split(/\r?\n/)
    .slice(1)
    .map((line) => line.trim())
    .filter(Boolean);
  const ownInstallIds = new Set(installIdLines);

  const otoolLines = runChecked("/usr/bin/otool", ["-L", filePath])
    .split(/\r?\n/)
    .slice(1);
  const forbiddenDeps = [];
  for (const rawLine of otoolLines) {
    const trimmed = rawLine.trim();
    if (!trimmed) {
      continue;
    }
    const match = trimmed.match(/^(.+?)\s+\(compatibility version /);
    const depPath = match ? match[1].trim() : trimmed;
    if (ownInstallIds.has(depPath)) {
      continue;
    }
    const allowed = ALLOWED_MACOS_DYLIB_PREFIXES.some((prefix) =>
      depPath.startsWith(prefix),
    );
    if (!allowed) {
      forbiddenDeps.push(depPath);
    }
  }

  if (forbiddenDeps.length > 0) {
    throw new Error(
      `[错误] ${label} 存在禁止的外部/本机绝对路径动态库依赖 (${filePath}):\n  - ${forbiddenDeps.join("\n  - ")}`,
    );
  }
}

function firstExistingFile(candidates) {
  for (const candidate of candidates) {
    if (!candidate) {
      continue;
    }
    const resolved = path.resolve(candidate);
    if (fs.existsSync(resolved) && fs.statSync(resolved).isFile()) {
      return resolved;
    }
  }
  return null;
}

function copyIfDifferent(source, destination) {
  const srcResolved = fs.realpathSync(source);
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  const dstExists = fs.existsSync(destination);
  if (!dstExists || fs.realpathSync(destination) !== srcResolved) {
    fs.copyFileSync(srcResolved, destination);
  }
  fs.chmodSync(destination, 0o755);
}

function stageBrowserClipper(destinationDir) {
  const srcDir = path.join(REPO_ROOT, "extensions", "browser-clipper");
  const manifestPath = path.join(srcDir, "manifest.json");
  if (!fs.existsSync(manifestPath) || !fs.statSync(manifestPath).isFile()) {
    throw new Error(`[错误] 缺少浏览器扩展清单: ${manifestPath}`);
  }
  fs.rmSync(destinationDir, { recursive: true, force: true });
  fs.mkdirSync(destinationDir, { recursive: true });

  const copyTree = (curSrc, curDst) => {
    for (const entry of fs.readdirSync(curSrc, { withFileTypes: true })) {
      const nextSrc = path.join(curSrc, entry.name);
      const nextDst = path.join(curDst, entry.name);
      if (entry.isDirectory()) {
        fs.mkdirSync(nextDst, { recursive: true });
        copyTree(nextSrc, nextDst);
      } else if (entry.isFile() && !/\.test\.[^/\\]+$/i.test(entry.name)) {
        fs.copyFileSync(nextSrc, nextDst);
      }
    }
  };
  copyTree(srcDir, destinationDir);
  return destinationDir;
}

function parseMacosArgs(argv) {
  const opts = {
    target: "",
    pdfiumDylib: "",
    whisperCli: "",
    skipCliBuild: false,
    allowMissingWhisper: process.env.IW_ALLOW_MISSING_WHISPER === "1",
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--target") {
      opts.target = argv[++i] || "";
    } else if (arg === "--pdfium-dylib") {
      opts.pdfiumDylib = argv[++i] || "";
    } else if (arg === "--whisper-cli") {
      opts.whisperCli = argv[++i] || "";
    } else if (arg === "--skip-cli-build") {
      opts.skipCliBuild = true;
    } else if (arg === "--allow-missing-whisper") {
      opts.allowMissingWhisper = true;
    } else {
      throw new Error(`[错误] 未知参数: ${arg}`);
    }
  }
  return opts;
}

function runWindows(argv) {
  const ps1Path = path.join(__dirname, "prepare-tauri-bundle.ps1");
  if (!fs.existsSync(ps1Path)) {
    throw new Error(`[错误] 未找到 Windows 打包准备脚本: ${ps1Path}`);
  }
  // Forward known options to prepare-tauri-bundle.ps1 when provided explicitly.
  const psArgs = [
    "-NoProfile",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    ps1Path,
  ];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--target" && argv[i + 1]) {
      psArgs.push("-Target", argv[++i]);
    } else if (arg === "--whisper-cli" && argv[i + 1]) {
      psArgs.push("-WhisperCli", argv[++i]);
    } else if (arg === "--allow-missing-whisper") {
      psArgs.push("-AllowMissingWhisper");
    } else {
      psArgs.push(arg);
    }
  }
  const result = spawnSync("powershell", psArgs, {
    cwd: REPO_ROOT,
    stdio: "inherit",
    env: process.env,
  });
  if (result.error) {
    throw new Error(`[错误] 调用 PowerShell 失败: ${result.error.message}`);
  }
  process.exit(result.status ?? 1);
}

function runMacos(argv) {
  const opts = parseMacosArgs(argv);
  const explicitTarget =
    opts.target ||
    process.env.TAURI_ENV_TARGET_TRIPLE ||
    process.env.IW_TARGET_TRIPLE ||
    "";
  const target =
    explicitTarget ||
    (process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin");
  const expectedArch = expectedMachOArch(target);

  fs.mkdirSync(BINARIES_DIR, { recursive: true });

  console.log("[1/4] 编译并暂存 inflow CLI/MCP sidecar ...");
  if (!opts.skipCliBuild) {
    const cliBuildEnv = {
      ...process.env,
      MACOSX_DEPLOYMENT_TARGET: process.env.MACOSX_DEPLOYMENT_TARGET || "14.0",
    };
    const cargoArgs = ["build", "--release"];
    if (explicitTarget) {
      cargoArgs.push("--target", explicitTarget);
    }
    cargoArgs.push("-p", "inflow-cli", "--bin", "inflow");
    const buildRes = spawnSync("cargo", cargoArgs, {
      cwd: REPO_ROOT,
      stdio: "inherit",
      env: cliBuildEnv,
    });
    if (buildRes.error || buildRes.status !== 0) {
      throw new Error(
        `[错误] cargo ${cargoArgs.join(" ")} 失败 (exit=${buildRes.status ?? "unknown"})`,
      );
    }
  }
  const targetCliSource = path.join(
    REPO_ROOT,
    "target",
    target,
    "release",
    "inflow",
  );
  const defaultCliSource = path.join(REPO_ROOT, "target", "release", "inflow");
  const cliSource =
    explicitTarget && !opts.skipCliBuild
      ? targetCliSource
      : firstExistingFile([targetCliSource, defaultCliSource]) ||
        defaultCliSource;
  const cliStaged = path.join(BINARIES_DIR, `inflow-${target}`);
  if (!fs.existsSync(cliSource)) {
    throw new Error(`[错误] 未找到 release 产物: ${cliSource}`);
  }
  assertMacosMachO(cliSource, "inflow CLI", expectedArch);
  copyIfDifferent(cliSource, cliStaged);

  console.log("[2/4] 校验并暂存 libpdfium.dylib ...");
  const pdfiumSource = firstExistingFile([
    opts.pdfiumDylib,
    process.env.IW_PDFIUM_DLL,
    path.join(BINARIES_DIR, "libpdfium.dylib"),
  ]);
  if (!pdfiumSource) {
    throw new Error(
      `[错误] 未找到真实 libpdfium.dylib；不会创建空文件占位。请放到 desktop/src-tauri/binaries/libpdfium.dylib，或通过 --pdfium-dylib / IW_PDFIUM_DLL 指定。`,
    );
  }
  assertMacosMachO(pdfiumSource, "libpdfium.dylib", expectedArch);
  const pdfiumStaged = path.join(BINARIES_DIR, "libpdfium.dylib");
  copyIfDifferent(pdfiumSource, pdfiumStaged);

  console.log("[3/4] 校验并暂存 whisper-cli sidecar ...");
  const whisperStaged = path.join(BINARIES_DIR, `whisper-cli-${target}`);
  const whisperSource = firstExistingFile([
    opts.whisperCli,
    process.env.INFOWORLD_WHISPER_CLI,
    whisperStaged,
  ]);
  if (whisperSource) {
    assertMacosMachO(whisperSource, "whisper-cli", expectedArch);
    copyIfDifferent(whisperSource, whisperStaged);
    console.log(`    [就绪] ${formatFileSummary(whisperStaged)}`);
  } else if (opts.allowMissingWhisper) {
    const overlayDir = path.join(TAURI_DIR, "target");
    fs.mkdirSync(overlayDir, { recursive: true });
    const overlayPath = path.join(overlayDir, "tauri-bundle-without-whisper.json");
    fs.writeFileSync(
      overlayPath,
      JSON.stringify({ bundle: { externalBin: ["binaries/inflow"] } }, null, 2) +
        "\n",
      "utf8",
    );
    console.warn(
      `[警告] whisper-cli 缺失，已生成诊断用覆盖配置（不能用于发布）: ${overlayPath}`,
    );
  } else {
    throw new Error(
      `[错误] whisper-cli 缺失：本机未找到静态自包含的 whisper-cli-${target}。\n` +
        `请使用 whisper.cpp 源码开启 Metal 静态编译（-DBUILD_SHARED_LIBS=OFF -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_ACCELERATE=ON），\n` +
        `并将产物放到 desktop/src-tauri/binaries/whisper-cli-${target} 或通过 INFOWORLD_WHISPER_CLI 指定。`,
    );
  }

  console.log("[4/4] macOS 打包资源清单");
  const extStaged = stageBrowserClipper(path.join(BINARIES_DIR, "browser-clipper"));
  console.log(`    ${formatFileSummary(cliStaged)}`);
  console.log(`    ${formatFileSummary(pdfiumStaged)}`);
  console.log(`    扩展目录: ${extStaged}`);
  if (fs.existsSync(whisperStaged)) {
    console.log(`    ${formatFileSummary(whisperStaged)}`);
  }
  console.log(`    pdfium 许可证: Chromium PDFium / BSD-3-Clause; pypdfium2 wrapper BSD-3-Clause + Apache-2.0`);
  console.log(`    目标三元组: ${target} (arch=${expectedArch})`);
  console.log("[完成] macOS Tauri 打包资源已通过 Mach-O 与 otool -L 校验。");
}

function main() {
  const argv = process.argv.slice(2);
  if (argv.includes("-h") || argv.includes("--help")) {
    printUsage();
    process.exit(0);
  }

  if (process.platform === "win32") {
    runWindows(argv);
    return;
  }
  if (process.platform === "darwin") {
    runMacos(argv);
    return;
  }
  throw new Error(
    `[错误] 当前平台 ${process.platform} 暂不支持打包；仅支持 Windows 与 macOS。`,
  );
}

try {
  main();
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exit(1);
}
