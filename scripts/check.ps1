<#
.SYNOPSIS
    inflow Rust workspace gate: rustfmt, clippy (-D warnings) and cargo test.

.DESCRIPTION
    Resolves the Rust toolchain exactly like run.bat does (PATH first, then
    INFOWORLD_TOOLCHAIN, then ..\InfoWorld-toolchain next to the repository),
    then runs the three checks every milestone must pass
    (docs/README.md, documentation update rules).

.PARAMETER Fix
    Apply rustfmt instead of only checking formatting.

.PARAMETER SkipTests
    Run the static checks only.

.PARAMETER Package
    Restrict every step to these crates (default: the whole workspace).

.EXAMPLE
    .\scripts\check.ps1

.EXAMPLE
    .\scripts\check.ps1 -Package inflow-domain

.EXAMPLE
    .\scripts\check.ps1 -Fix -SkipTests
#>
[CmdletBinding()]
param(
    [switch]$Fix,
    [switch]$SkipTests,
    [string[]]$Package = @()
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot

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
        if (-not (Test-Path $exe)) { continue }
        $env:CARGO_HOME = Join-Path $dir "cargo"
        $env:RUSTUP_HOME = Join-Path $dir "rustup"
        $env:PATH = (Join-Path $dir "cargo\bin") + ";" + $env:PATH
        $command = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($command) {
            Write-Host "[env] 使用独立 Rust 工具链: $dir" -ForegroundColor DarkGray
            return $command.Source
        }
    }
    return $null
}

$cargoPath = Resolve-Cargo
if (-not $cargoPath) {
    Write-Host "[错误] 未找到 Rust/Cargo。" -ForegroundColor Red
    Write-Host "  安装 Rust: https://rustup.rs"
    Write-Host "  或把独立工具链放到: $(Split-Path -Parent $repoRoot)\InfoWorld-toolchain"
    Write-Host "  或设置 INFOWORLD_TOOLCHAIN 指向包含 cargo\bin\cargo.exe 的目录。"
    exit 1
}

Push-Location $repoRoot
$failures = New-Object System.Collections.Generic.List[string]

function Invoke-CargoStep {
    param(
        [string]$Label,
        [string[]]$Arguments
    )
    Write-Host ""
    Write-Host "==> $Label" -ForegroundColor Cyan
    Write-Host ("    cargo " + ($Arguments -join " ")) -ForegroundColor DarkGray
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) {
        $script:failures.Add($Label)
        Write-Host "    [失败] $Label (exit $LASTEXITCODE)" -ForegroundColor Red
    }
    else {
        Write-Host "    [通过] $Label" -ForegroundColor Green
    }
}

try {
    $scope = if ($Package.Count -gt 0) {
        foreach ($name in $Package) { "-p"; $name }
    }
    else {
        @("--workspace")
    }

    $fmtArguments = @("fmt", "--all")
    if (-not $Fix) { $fmtArguments += "--check" }
    Invoke-CargoStep -Label "rustfmt" -Arguments $fmtArguments

    Invoke-CargoStep -Label "clippy" -Arguments (@("clippy") + $scope + @("--all-targets", "--", "-D", "warnings"))

    if (-not $SkipTests) {
        Invoke-CargoStep -Label "cargo test" -Arguments (@("test") + $scope)
    }
    else {
        Write-Host ""
        Write-Host "==> cargo test （已跳过）" -ForegroundColor Yellow
    }
}
finally {
    Pop-Location
}

Write-Host ""
if ($failures.Count -gt 0) {
    Write-Host ("检查失败: " + ($failures -join ", ")) -ForegroundColor Red
    exit 1
}

Write-Host "检查通过。" -ForegroundColor Green
exit 0
