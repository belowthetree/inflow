<#
.SYNOPSIS
    Stages the real native inputs required by the Tauri Windows bundle.

.DESCRIPTION
    Implements plan §16.2/§16.3 without fabricating missing resources:

      * builds the `inflow` CLI/MCP binary (crate `inflow-cli`) in release mode
        and copies it to `desktop/src-tauri/binaries/inflow-<target>.exe`;
      * copies a real `pdfium.dll` (default: the x64 DLL from the repository
        pypdfium2 virtualenv) to `desktop/src-tauri/binaries/pdfium.dll`;
      * copies the DirectML runtime (`DirectML.dll`, version 1.15+) that the
        Windows ONNX Runtime build was linked against, so the installed app can
        use the GPU execution provider (the Windows inbox copy is older and is
        never used implicitly);
      * copies a real `whisper-cli.exe` when one is available (parameter,
        `INFOWORLD_WHISPER_CLI`, an already staged file, or PATH).

    `externalBin` requires the `-<target-triple>` suffix; Tauri strips it again
    when installing. `whisper-cli` is an optional runtime capability, not a
    build placeholder: when no real executable exists the script fails with an
    actionable message. `IW_ALLOW_MISSING_WHISPER=1` (or `-AllowMissingWhisper`)
    is the explicit, documented escape hatch for building a diagnostic
    installer without ASR; it also writes the config overlay that removes the
    absent sidecar from `externalBin`, and that installer must not be shipped
    as the release build.

    The script is wired into `bundle.beforeBuildCommand`, so a plain
    `npm run tauri build` always stages the binary from the current sources.

.PARAMETER Target
    Target triple. Defaults to `TAURI_ENV_TARGET_TRIPLE` (set by Tauri hooks),
    else `rustc --print host-tuple`. Cross-compilation is not supported.

.PARAMETER PdfiumDll
    Explicit real `pdfium.dll` path. Defaults to `IW_PDFIUM_DLL`, then the
    already staged file, then the repository pypdfium2 virtualenv.

.PARAMETER WhisperCli
    Explicit real `whisper-cli.exe` path. Defaults to
    `INFOWORLD_WHISPER_CLI`, the already staged sidecar, then PATH.

.PARAMETER DirectMlDll
    Explicit real `DirectML.dll` path (version 1.15 or newer). Defaults to
    `IW_DIRECTML_DLL`, the already staged file, then the ONNX Runtime build
    cache written by the `ort` build script (`ORT_CACHE_DIR` or
    `%LOCALAPPDATA%\ort.pyke.io`).
    The Windows inbox copy (1.8 in current Windows 11 builds) is too old for
    the DirectML execution provider and is never picked implicitly.

.PARAMETER AllowMissingWhisper
    Build diagnostics without the whisper-cli sidecar. Equivalent to setting
    `IW_ALLOW_MISSING_WHISPER=1`. The resulting installer has no ASR.

.PARAMETER AllowMissingDirectMl
    Build diagnostics without the DirectML runtime. Equivalent to setting
    `IW_ALLOW_MISSING_DIRECTML=1`. The resulting installer has no GPU
    acceleration and falls back to CPU.

.EXAMPLE
    .\scripts\prepare-tauri-bundle.ps1

.EXAMPLE
    $env:IW_ALLOW_MISSING_WHISPER = "1"
    cd desktop
    npm run tauri build -- --config src-tauri\target\tauri-bundle-without-whisper.json
#>
[CmdletBinding()]
param(
    [string]$Target = "",
    [string]$PdfiumDll = "",
    [string]$WhisperCli = "",
    [string]$DirectMlDll = "",
    [switch]$AllowMissingWhisper,
    [switch]$AllowMissingDirectMl
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$tauriDir = Join-Path $repoRoot "desktop\src-tauri"
$bundleDir = Join-Path $tauriDir "binaries"
$portablePdfium = Join-Path $repoRoot ".venv\Lib\site-packages\pypdfium2_raw\pdfium.dll"
$pdfiumLicense = Join-Path $repoRoot ".venv\Lib\site-packages\pypdfium2-5.15.2.dist-info\licenses\BUILD_LICENSES\pdfium.txt"

function Resolve-Cargo {
    $command = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($command) { return $command.Source }

    $candidates = @()
    if ($env:INFOWORLD_TOOLCHAIN) { $candidates += $env:INFOWORLD_TOOLCHAIN }
    $candidates += (Join-Path (Split-Path -Parent $repoRoot) "InfoWorld-toolchain")

    foreach ($dir in $candidates) {
        if (-not $dir) { continue }
        $exe = Join-Path $dir "cargo\bin\cargo.exe"
        if (-not (Test-Path -LiteralPath $exe)) { continue }
        $env:CARGO_HOME = Join-Path $dir "cargo"
        $env:RUSTUP_HOME = Join-Path $dir "rustup"
        $env:PATH = (Join-Path $dir "cargo\bin") + ";" + $env:PATH
        $command = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($command) {
            Write-Host "[环境] 使用独立 Rust 工具链: $dir" -ForegroundColor DarkGray
            return $command.Source
        }
    }
    return $null
}

function Get-PeMachine([string]$Path) {
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $reader = New-Object System.IO.BinaryReader($stream)
        $stream.Position = 0x3C
        $peOffset = $reader.ReadInt32()
        $stream.Position = $peOffset + 4
        return [int]$reader.ReadUInt16()
    }
    finally {
        $stream.Dispose()
    }
}

function Assert-TargetArchitecture([string]$Path, [string]$Label) {
    $expected = switch ($Target) {
        "x86_64-pc-windows-msvc" { 0x8664 }
        "i686-pc-windows-msvc" { 0x014c }
        "aarch64-pc-windows-msvc" { 0xAA64 }
        default { $null }
    }
    if ($null -eq $expected) {
        throw "[错误] 未知的 Windows 目标架构: $Target"
    }
    $actual = Get-PeMachine $Path
    if ($actual -ne $expected) {
        throw ("[错误] $Label 架构不匹配: 期望 0x{0:X4}，实际 0x{1:X4}" -f $expected, $actual)
    }
}

function Get-Sha256Hex([string]$Path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $bytes = $sha.ComputeHash($stream)
    }
    finally {
        $stream.Dispose()
        $sha.Dispose()
    }
    return ([System.BitConverter]::ToString($bytes)).Replace("-", "").ToLowerInvariant()
}

function Get-FileSummary([string]$Path) {
    $item = Get-Item -LiteralPath $Path
    $hash = Get-Sha256Hex $Path
    return "{0}  {1} bytes  sha256={2}" -f $item.Name, $item.Length, $hash
}

function First-ExistingFile([string[]]$Candidates) {
    foreach ($candidate in $Candidates) {
        if (-not $candidate) { continue }
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

function Find-DirectMlDll {
    $candidates = @()
    if ($DirectMlDll) { $candidates += $DirectMlDll }
    if ($env:IW_DIRECTML_DLL) { $candidates += $env:IW_DIRECTML_DLL }
    $candidates += (Join-Path $bundleDir "DirectML.dll")

    $cacheRoots = @()
    if ($env:ORT_CACHE_DIR) { $cacheRoots += $env:ORT_CACHE_DIR }
    if ($env:LOCALAPPDATA) { $cacheRoots += (Join-Path $env:LOCALAPPDATA "ort.pyke.io") }

    foreach ($cacheRoot in ($cacheRoots | Select-Object -Unique)) {
        $ortCache = Join-Path $cacheRoot "dfbin\$Target"
        if (Test-Path -LiteralPath $ortCache -PathType Container) {
            Get-ChildItem -LiteralPath $ortCache -Directory -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -notlike "tmp.*" } |
                Sort-Object LastWriteTime -Descending |
                ForEach-Object { $candidates += (Join-Path $_.FullName "DirectML.dll") }
        }
    }

    $candidates += (Join-Path $repoRoot "target\release\DirectML.dll")
    $candidates += (Join-Path $tauriDir "target\release\DirectML.dll")
    return First-ExistingFile $candidates
}

$cargoPath = Resolve-Cargo
if (-not $cargoPath) {
    throw "[错误] 未找到 Rust/Cargo；先按 README 配置工具链或设置 INFOWORLD_TOOLCHAIN。"
}

if (-not $Target) {
    if ($env:TAURI_ENV_TARGET_TRIPLE) {
        $Target = $env:TAURI_ENV_TARGET_TRIPLE
    }
    else {
        $Target = (& rustc --print host-tuple).Trim()
    }
}
$hostTuple = (& rustc --print host-tuple).Trim()
if ($Target -ne $hostTuple) {
    throw "[错误] 只支持本机目标构建：host=$hostTuple，target=$Target。"
}

$allowMissing = $AllowMissingWhisper -or ($env:IW_ALLOW_MISSING_WHISPER -eq "1")
$allowMissingDirectMl = $AllowMissingDirectMl -or ($env:IW_ALLOW_MISSING_DIRECTML -eq "1")

if (-not $allowMissingDirectMl -and -not (Find-DirectMlDll)) {
    $ortSysBuildPattern = Join-Path $repoRoot "target\release\build\ort-sys-*"
    if (Test-Path -Path $ortSysBuildPattern -PathType Container) {
        Write-Host "[预检] 检测到 Cargo 缓存了 ort-sys 构建产物但 DirectML.dll 缺失，正在清理 ort-sys 缓存以触发重新下载 ..." -ForegroundColor Yellow
        Push-Location $repoRoot
        try {
            & $cargoPath clean --release --package ort-sys
            if ($LASTEXITCODE -ne 0) {
                throw "[错误] 清理 ort-sys release 缓存失败 (exit $LASTEXITCODE)。"
            }
        }
        finally {
            Pop-Location
        }
    }
}

Write-Host "[1/5] 构建 release CLI/MCP 二进制 (inflow-cli -> inflow) ..." -ForegroundColor Cyan
Push-Location $repoRoot
try {
    & $cargoPath build --release --package inflow-cli --bin inflow
    if ($LASTEXITCODE -ne 0) {
        throw "[错误] inflow-cli release 构建失败 (exit $LASTEXITCODE)。"
    }
}
finally {
    Pop-Location
}

$cliSource = Join-Path $repoRoot "target\release\inflow.exe"
if (-not (Test-Path -LiteralPath $cliSource -PathType Leaf)) {
    throw "[错误] 未找到 release 产物: $cliSource"
}
Assert-TargetArchitecture $cliSource "inflow.exe"
New-Item -ItemType Directory -Path $bundleDir -Force | Out-Null
$cliStaged = Join-Path $bundleDir "inflow-$Target.exe"
Copy-Item -LiteralPath $cliSource -Destination $cliStaged -Force

Write-Host "[2/5] 准备 pdfium.dll ..." -ForegroundColor Cyan
$pdfiumCandidates = @()
if ($PdfiumDll) { $pdfiumCandidates += $PdfiumDll }
if ($env:IW_PDFIUM_DLL) { $pdfiumCandidates += $env:IW_PDFIUM_DLL }
$pdfiumCandidates += $portablePdfium
$pdfiumCandidates += (Join-Path $bundleDir "pdfium.dll")
$pdfiumSource = First-ExistingFile $pdfiumCandidates
if (-not $pdfiumSource) {
    throw "[错误] 未找到真实 pdfium.dll；不会创建空文件。请用 -PdfiumDll 或 IW_PDFIUM_DLL 指定真实 x64 DLL。"
}
Assert-TargetArchitecture $pdfiumSource "pdfium.dll"
$pdfiumStaged = Join-Path $bundleDir "pdfium.dll"
$stagedDirectory = (Resolve-Path -LiteralPath $bundleDir).Path
$sourcePath = (Resolve-Path -LiteralPath $pdfiumSource).Path
if ($sourcePath -ne (Join-Path $stagedDirectory "pdfium.dll")) {
    Copy-Item -LiteralPath $pdfiumSource -Destination $pdfiumStaged -Force
}

Write-Host "[3/5] 准备 DirectML.dll ..." -ForegroundColor Cyan
$directMlSource = Find-DirectMlDll
if (-not $directMlSource -and -not $allowMissingDirectMl) {
    Write-Host "    [恢复] 仍未找到 DirectML.dll，尝试清理 ort-sys 并运行 cargo check 以恢复 ONNX Runtime 缓存 ..." -ForegroundColor Yellow
    Push-Location $repoRoot
    try {
        & $cargoPath clean --release --package ort-sys
        if ($LASTEXITCODE -ne 0) {
            throw "[错误] 清理 ort-sys release 缓存失败 (exit $LASTEXITCODE)。"
        }
        & $cargoPath check --release --package inflow-rag
        if ($LASTEXITCODE -ne 0) {
            throw "[错误] inflow-rag release check 失败 (exit $LASTEXITCODE)。"
        }
    }
    finally {
        Pop-Location
    }
    $directMlSource = Find-DirectMlDll
}
$directMlStaged = Join-Path $bundleDir "DirectML.dll"
if ($directMlSource) {
    Assert-TargetArchitecture $directMlSource "DirectML.dll"
    $directMlVersion = (Get-Item -LiteralPath $directMlSource).VersionInfo.FileVersionRaw
    if ($null -eq $directMlVersion -or $directMlVersion -lt [version]"1.15") {
        throw "[错误] DirectML.dll 版本过旧（$directMlVersion）：ONNX Runtime 1.31 的 DirectML EP 需要 1.15+；不会用 Windows 自带的 1.8 版本冒充 GPU 支持。"
    }
    $stagedDirectory = (Resolve-Path -LiteralPath $bundleDir).Path
    $sourcePath = (Resolve-Path -LiteralPath $directMlSource).Path
    if ($sourcePath -ne (Join-Path $stagedDirectory "DirectML.dll")) {
        Copy-Item -LiteralPath $directMlSource -Destination $directMlStaged -Force
    }
    Write-Host "    [就绪] $(Get-FileSummary $directMlStaged)  version=$directMlVersion" -ForegroundColor Green
}
else {
    $message = "DirectML.dll 缺失：GPU 向量推理需要 ONNX Runtime 构建缓存里的 DirectML 1.15+，" +
        "请先在有 ort DirectML 依赖的机器上完成一次 Windows 构建（缓存位于 ORT_CACHE_DIR 或 %LOCALAPPDATA%\ort.pyke.io），" +
        "或用 -DirectMlDll / IW_DIRECTML_DLL 指向真实文件。"
    if (-not $allowMissingDirectMl) {
        throw "[错误] $message"
    }
    Write-Warning $message
    Write-Warning "已跳过 DirectML.dll；该安装包只能使用 CPU 向量推理。"
}

Write-Host "[4/5] 准备 whisper-cli sidecar ..." -ForegroundColor Cyan
$whisperCandidates = @()
if ($WhisperCli) { $whisperCandidates += $WhisperCli }
if ($env:INFOWORLD_WHISPER_CLI) { $whisperCandidates += $env:INFOWORLD_WHISPER_CLI }
$whisperCandidates += (Join-Path $bundleDir "whisper-cli-$Target.exe")
$pathWhisper = Get-Command "whisper-cli" -CommandType Application -ErrorAction SilentlyContinue |
    Select-Object -First 1
if ($pathWhisper) { $whisperCandidates += $pathWhisper.Source }
$whisperSource = First-ExistingFile $whisperCandidates
$whisperStaged = Join-Path $bundleDir "whisper-cli-$Target.exe"
if ($whisperSource) {
    Assert-TargetArchitecture $whisperSource "whisper-cli.exe"
    $stagedDirectory = (Resolve-Path -LiteralPath $bundleDir).Path
    $sourcePath = (Resolve-Path -LiteralPath $whisperSource).Path
    if ($sourcePath -ne (Join-Path $stagedDirectory "whisper-cli-$Target.exe")) {
        Copy-Item -LiteralPath $whisperSource -Destination $whisperStaged -Force
    }
    Write-Host "    [就绪] $(Get-FileSummary $whisperStaged)" -ForegroundColor Green
}
else {
    $message = "whisper-cli.exe 缺失：本机没有真实 whisper.cpp CLI，不会创建空文件占位。" +
        " 请构建 whisper.cpp 后把真实 whisper-cli.exe 放到 desktop\src-tauri\binaries\whisper-cli-$Target.exe，" +
        "或用 -WhisperCli / INFOWORLD_WHISPER_CLI 指向真实文件。"
    if (-not $allowMissing) {
        throw "[错误] $message"
    }
    $overlayDir = Join-Path $tauriDir "target"
    New-Item -ItemType Directory -Path $overlayDir -Force | Out-Null
    $overlayPath = Join-Path $overlayDir "tauri-bundle-without-whisper.json"
    $overlayJson = '{ "bundle": { "externalBin": ["binaries/inflow"] } }'
    [System.IO.File]::WriteAllText($overlayPath, $overlayJson, (New-Object System.Text.UTF8Encoding($false)))
    Write-Warning $message
    Write-Warning "已生成不含 ASR sidecar 的诊断用配置: $overlayPath（该安装包不能作为发布版）。"
}

$extSource = Join-Path $repoRoot 'extensions\browser-clipper'
$extManifest = Join-Path $extSource 'manifest.json'
if (-not (Test-Path -LiteralPath $extManifest -PathType Leaf)) {
    throw "缺少浏览器扩展清单：$extManifest。"
}
$extStaged = Join-Path $bundleDir 'browser-clipper'
if (Test-Path -LiteralPath $extStaged) {
    Remove-Item -LiteralPath $extStaged -Recurse -Force
}
New-Item -ItemType Directory -Path $extStaged -Force | Out-Null
Get-ChildItem -LiteralPath $extSource -Recurse | Where-Object {
    (-not $_.PSIsContainer) -and ($_.Name -notlike '*.test.*')
} | ForEach-Object {
    $rel = $_.FullName.Substring($extSource.Length).TrimStart('\', '/')
    $dest = Join-Path $extStaged $rel
    $destParent = Split-Path -Parent $dest
    if (-not (Test-Path -LiteralPath $destParent -PathType Container)) {
        New-Item -ItemType Directory -Path $destParent -Force | Out-Null
    }
    Copy-Item -LiteralPath $_.FullName -Destination $dest -Force
}
Write-Host "    [就绪] 浏览器扩展目录: $extStaged" -ForegroundColor Green

$pdfiumLicenseNote = if (Test-Path -LiteralPath $pdfiumLicense) { $pdfiumLicense } else { "未找到许可证文本" }

Write-Host "[5/5] 打包资源清单" -ForegroundColor Cyan
Write-Host "    $(Get-FileSummary $cliStaged)"
Write-Host "    $(Get-FileSummary $pdfiumStaged)"
Write-Host "    扩展目录: $extStaged"
if (Test-Path -LiteralPath $directMlStaged -PathType Leaf) {
    Write-Host "    $(Get-FileSummary $directMlStaged)"
    Write-Host "    DirectML 来源: $directMlSource"
    Write-Host "    DirectML 许可证: MIT（Microsoft DirectML）"
}
Write-Host "    pdfium 来源: $pdfiumSource"
Write-Host "    pdfium 许可证: Chromium PDFium / BSD-3-Clause; pypdfium2 wrapper BSD-3-Clause + Apache-2.0"
Write-Host "    许可证文本: $pdfiumLicenseNote"
Write-Host "    目标三元组: $Target"
Write-Host "[完成] Tauri 打包资源已准备。" -ForegroundColor Green
exit 0
