<#
.SYNOPSIS
    Stages the real native inputs required by the Tauri Windows bundle.

.DESCRIPTION
    Implements plan §16.2/§16.3 without fabricating missing resources:

      * builds the `infoworld` CLI/MCP binary (crate `iw-cli`) in release mode
        and copies it to `desktop/src-tauri/binaries/infoworld-<target>.exe`;
      * copies a real `pdfium.dll` (default: the x64 DLL from the repository
        pypdfium2 virtualenv) to `desktop/src-tauri/binaries/pdfium.dll`;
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

.PARAMETER AllowMissingWhisper
    Build diagnostics without the whisper-cli sidecar. Equivalent to setting
    `IW_ALLOW_MISSING_WHISPER=1`. The resulting installer has no ASR.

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
    [switch]$AllowMissingWhisper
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

Write-Host "[1/4] 构建 release CLI/MCP 二进制 (iw-cli -> infoworld) ..." -ForegroundColor Cyan
Push-Location $repoRoot
try {
    & $cargoPath build --release --package iw-cli --bin infoworld
    if ($LASTEXITCODE -ne 0) {
        throw "[错误] iw-cli release 构建失败 (exit $LASTEXITCODE)。"
    }
}
finally {
    Pop-Location
}

$cliSource = Join-Path $repoRoot "target\release\infoworld.exe"
if (-not (Test-Path -LiteralPath $cliSource -PathType Leaf)) {
    throw "[错误] 未找到 release 产物: $cliSource"
}
Assert-TargetArchitecture $cliSource "infoworld.exe"
New-Item -ItemType Directory -Path $bundleDir -Force | Out-Null
$cliStaged = Join-Path $bundleDir "infoworld-$Target.exe"
Copy-Item -LiteralPath $cliSource -Destination $cliStaged -Force

Write-Host "[2/4] 准备 pdfium.dll ..." -ForegroundColor Cyan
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

Write-Host "[3/4] 准备 whisper-cli sidecar ..." -ForegroundColor Cyan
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
    Copy-Item -LiteralPath $whisperSource -Destination $whisperStaged -Force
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
    $overlayJson = '{ "bundle": { "externalBin": ["binaries/infoworld"] } }'
    [System.IO.File]::WriteAllText($overlayPath, $overlayJson, (New-Object System.Text.UTF8Encoding($false)))
    Write-Warning $message
    Write-Warning "已生成不含 ASR sidecar 的诊断用配置: $overlayPath（该安装包不能作为发布版）。"
}

$pdfiumLicenseNote = if (Test-Path -LiteralPath $pdfiumLicense) { $pdfiumLicense } else { "未找到许可证文本" }

Write-Host "[4/4] 打包资源清单" -ForegroundColor Cyan
Write-Host "    $(Get-FileSummary $cliStaged)"
Write-Host "    $(Get-FileSummary $pdfiumStaged)"
Write-Host "    pdfium 来源: $pdfiumSource"
Write-Host "    pdfium 许可证: Chromium PDFium / BSD-3-Clause; pypdfium2 wrapper BSD-3-Clause + Apache-2.0"
Write-Host "    许可证文本: $pdfiumLicenseNote"
Write-Host "    目标三元组: $Target"
Write-Host "[完成] Tauri 打包资源已准备。" -ForegroundColor Green
exit 0
