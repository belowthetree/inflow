<#
.SYNOPSIS
    把 release 产物打成免安装便携包（目录 + zip）。

.DESCRIPTION
    输入来自 `desktop/src-tauri/target/release`：主程序、CLI/MCP sidecar、
    `whisper-cli.exe`、`pdfium.dll` 与 `DirectML.dll`。产物落在
    `desktop/src-tauri/target/release/bundle/portable/`：

      inflow-win64/                       解压即用的目录
      inflow_<version>_x64_portable.zip  同内容的压缩包

    只读取构建产物，不改源码。文件被正在运行的信息流实例占用时明确失败，
    不会删除或覆盖源码目录里的任何文件。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$RootPath
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$root = [System.IO.Path]::GetFullPath($RootPath)
$release = Join-Path $root 'desktop\src-tauri\target\release'
$configPath = Join-Path $root 'desktop\src-tauri\tauri.conf.json'

if (-not (Test-Path -LiteralPath $configPath -PathType Leaf)) {
    throw "未找到 Tauri 配置：$configPath"
}

$config = Get-Content -LiteralPath $configPath -Raw -Encoding UTF8 | ConvertFrom-Json
$version = $config.version
if ([string]::IsNullOrWhiteSpace($version)) {
    throw "无法从 $configPath 读取版本号。"
}

$files = @(
    'inflow-desktop.exe',
    'inflow.exe',
    'whisper-cli.exe',
    'pdfium.dll',
    'DirectML.dll'
)
foreach ($name in $files) {
    $path = Join-Path $release $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "缺少构建产物：$path。请先运行 run.bat build 或 build.bat installer。"
    }
}

$portableDir = Join-Path $release 'bundle\portable'
$stage = Join-Path $portableDir 'inflow-win64'
$zip = Join-Path $portableDir ("inflow_{0}_x64_portable.zip" -f $version)

try {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
}
catch {
    throw "无法清理旧的便携包产物（可能有正在运行的信息流实例占用文件）：$($_.Exception.Message)"
}

New-Item -ItemType Directory -Path $stage -Force | Out-Null
foreach ($name in $files) {
    Copy-Item -LiteralPath (Join-Path $release $name) -Destination (Join-Path $stage $name) -Force
}

$extSource = Join-Path $root 'extensions\browser-clipper'
$extManifest = Join-Path $extSource 'manifest.json'
if (Test-Path -LiteralPath $extManifest -PathType Leaf) {
    $extStage = Join-Path $stage 'browser-clipper'
    New-Item -ItemType Directory -Path $extStage -Force | Out-Null
    Get-ChildItem -LiteralPath $extSource -Recurse | Where-Object {
        (-not $_.PSIsContainer) -and ($_.Name -notlike '*.test.*')
    } | ForEach-Object {
        $rel = $_.FullName.Substring($extSource.Length).TrimStart('\', '/')
        $dest = Join-Path $extStage $rel
        $destParent = Split-Path -Parent $dest
        if (-not (Test-Path -LiteralPath $destParent -PathType Container)) {
            New-Item -ItemType Directory -Path $destParent -Force | Out-Null
        }
        Copy-Item -LiteralPath $_.FullName -Destination $dest -Force
    }
}

$readme = @"
inflow $version Portable (Windows x64)

Run: Double-click inflow-desktop.exe
Data folder: %USERPROFILE%\.infoworld by default (override with INFOWORLD_DATA_DIR)
Speech: Open Settings → Data & Engine → Parsing to download a whisper model when needed
Notes: Keep this entire folder together. inflow.exe, whisper-cli.exe, pdfium.dll, and DirectML.dll are required runtime files. This build is unsigned, so Windows may warn about an unknown publisher.

---

信息流 $version 便携版（Windows x64）

运行：双击 inflow-desktop.exe
数据目录：默认 %USERPROFILE%\.infoworld（可用 INFOWORLD_DATA_DIR 覆盖）
语音：开始使用时在「设置 → 数据与引擎 → 解析引擎」下载 whisper 模型
说明：本目录必须整体保留，inflow.exe / whisper-cli.exe / pdfium.dll / DirectML.dll 均为运行时依赖；未做代码签名，Windows 可能提示未知发布者。
"@
[System.IO.File]::WriteAllText((Join-Path $stage 'README.txt'), $readme, (New-Object System.Text.UTF8Encoding($false)))
[System.IO.File]::WriteAllText((Join-Path $stage '.portable'), "inflow-portable`n", (New-Object System.Text.UTF8Encoding($false)))

$stageItems = @(Get-ChildItem -LiteralPath $stage -Force | Select-Object -ExpandProperty FullName)
Compress-Archive -LiteralPath $stageItems -DestinationPath $zip -CompressionLevel Optimal

$zipInfo = Get-Item -LiteralPath $zip
Write-Host ('[便携包] 目录: {0}' -f $stage)
Write-Host ('[便携包] 压缩: {0} ({1:N2} MB)' -f $zip, ($zipInfo.Length / 1MB))
exit 0
