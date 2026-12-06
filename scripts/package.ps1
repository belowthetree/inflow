<#
.SYNOPSIS
    InfoWorld 打包入口（由根目录 build.bat 调用）。

.DESCRIPTION
    full       构建 NSIS + MSI 安装包，再生成便携 zip（默认）
    installer  只构建 NSIS + MSI 安装包
    portable   不重新编译，只用现有 release 产物重打便携 zip
    help       显示帮助

    安装包构建始终复用仓库根 `run.bat build`（唯一构建实现：前端构建 +
    prepare-tauri-bundle.ps1 + cargo release + tauri bundle）。便携包由
    `scripts/package-portable.ps1` 组装。构建产物只落在
    `desktop/src-tauri/target/release/bundle/`，不改源码。
#>
[CmdletBinding()]
param(
    [string]$Mode = 'full'
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$root = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$bundleDir = Join-Path $root 'desktop\src-tauri\target\release\bundle'
$runBat = Join-Path $root 'run.bat'
$portableScript = Join-Path $PSScriptRoot 'package-portable.ps1'

function Show-Usage {
    Write-Host '用法: build.bat [full / installer / portable / help]'
    Write-Host '  full       构建 NSIS + MSI 安装包，并生成便携 zip（默认）'
    Write-Host '  installer  只构建 NSIS + MSI 安装包'
    Write-Host '  portable   不重新编译，只用现有 release 产物重打便携 zip'
    Write-Host '  help       显示本帮助'
    Write-Host ''
    Write-Host '环境变量 NO_OPEN=1 可禁止完成后自动打开产物目录。'
}

function Build-Installers {
    Write-Host '[1/2] 构建安装包（NSIS + MSI）...' -ForegroundColor Cyan
    & $runBat build
    if ($LASTEXITCODE -ne 0) {
        throw "安装包构建失败（run.bat build 退出码 $LASTEXITCODE）。"
    }
}

function Build-Portable {
    Write-Host '[2/2] 生成便携包 ...' -ForegroundColor Cyan
    & $portableScript -RootPath $root
    if ($LASTEXITCODE -ne 0) {
        throw "便携包生成失败（package-portable.ps1 退出码 $LASTEXITCODE）。"
    }
}

function Show-Summary([bool]$IncludePortable) {
    Write-Host ''
    Write-Host '[完成] 产物：' -ForegroundColor Green
    foreach ($pattern in @('nsis\*.exe', 'msi\*.msi')) {
        Get-ChildItem -Path (Join-Path $bundleDir $pattern) -File -ErrorAction SilentlyContinue |
            ForEach-Object { Write-Host ('  {0}  ({1:N2} MB)' -f $_.FullName, ($_.Length / 1MB)) }
    }
    if ($IncludePortable) {
        Get-ChildItem -Path (Join-Path $bundleDir 'portable\*.zip') -File -ErrorAction SilentlyContinue |
            ForEach-Object { Write-Host ('  {0}  ({1:N2} MB)' -f $_.FullName, ($_.Length / 1MB)) }
    }
    Write-Host ('  目录: {0}' -f $bundleDir)
    if ($env:NO_OPEN -ne '1' -and (Test-Path -LiteralPath $bundleDir)) {
        Start-Process -FilePath 'explorer.exe' -ArgumentList $bundleDir
    }
}

try {
    switch ($Mode.ToLowerInvariant()) {
        'help' {
            Show-Usage
            exit 0
        }
        '-h' {
            Show-Usage
            exit 0
        }
        '--help' {
            Show-Usage
            exit 0
        }
        'installer' {
            Build-Installers
            Show-Summary -IncludePortable $false
        }
        'portable' {
            Build-Portable
            Show-Summary -IncludePortable $true
        }
        'full' {
            Build-Installers
            Build-Portable
            Show-Summary -IncludePortable $true
        }
        default {
            Write-Host "[错误] 未知模式: $Mode" -ForegroundColor Red
            Show-Usage
            exit 2
        }
    }
}
catch {
    Write-Host ''
    Write-Host "[错误] $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}

exit 0
