param(
    [Parameter(Mandatory = $true)]
    [string]$RootPath,

    # 只探测 1420 端口：0 = 空闲，2 = 本项目 Vite 已在运行，3 = 被其它服务占用。
    [switch]$PortPreflight
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

function Test-InputNotNewer {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][datetime]$ExeWriteTimeUtc,
        [Parameter(Mandatory = $true)][string]$ExcludedTargetDir
    )

    if (-not (Test-Path -LiteralPath $Path)) {
        return $false
    }

    $item = Get-Item -LiteralPath $Path -Force
    if (-not $item.PSIsContainer) {
        return $item.LastWriteTimeUtc -le $ExeWriteTimeUtc
    }

    $pending = New-Object 'System.Collections.Generic.Stack[string]'
    $pending.Push($item.FullName)
    $normalizedTarget = $ExcludedTargetDir.TrimEnd('\')

    while ($pending.Count -gt 0) {
        $directory = $pending.Pop()
        foreach ($entry in Get-ChildItem -LiteralPath $directory -Force) {
            if ($entry.PSIsContainer) {
                $isTarget = [string]::Equals(
                    $entry.FullName.TrimEnd('\'),
                    $normalizedTarget,
                    [System.StringComparison]::OrdinalIgnoreCase
                )
                if (-not $isTarget) {
                    $pending.Push($entry.FullName)
                }
            }
            elseif ($entry.LastWriteTimeUtc -gt $ExeWriteTimeUtc) {
                return $false
            }
        }
    }

    return $true
}

# 端口归属判定以 TCP 监听表为准，只有确实存在监听者时才发 HTTP 请求做页面指纹。
# 不能靠「连接被拒 vs 超时」推断：PowerShell 7（.NET Core）访问本机空闲端口会超时而不是被拒，
# 把超时当成占用会让没有任何服务时的启动也报「端口被占用」。
function Get-ListeningEndpoints {
    param([Parameter(Mandatory = $true)][int]$Port)

    $properties = [System.Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties()
    $listeners = @()
    foreach ($endpoint in $properties.GetActiveTcpListeners()) {
        if ($endpoint.Port -eq $Port) {
            $listeners += $endpoint
        }
    }
    return $listeners
}

function Invoke-HtmlProbe {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [int]$TimeoutMs = 1500
    )

    $result = [pscustomobject]@{
        Responded = $false
        Html      = $null
    }
    $response = $null
    try {
        $request = [System.Net.HttpWebRequest]::Create($Url)
        $request.Method = 'GET'
        $request.Timeout = $TimeoutMs
        $request.ReadWriteTimeout = $TimeoutMs
        $request.AllowAutoRedirect = $false
        $request.Proxy = $null
        $response = $request.GetResponse()
        $result.Responded = $true
        if ([int]$response.StatusCode -eq 200) {
            $reader = New-Object System.IO.StreamReader -ArgumentList $response.GetResponseStream(), [System.Text.Encoding]::UTF8
            try {
                $result.Html = $reader.ReadToEnd()
            }
            finally {
                $reader.Dispose()
            }
        }
    }
    catch {
        # 无响应（连接失败/超时）时 Responded 保持 false，由调用方决定是否重试。
    }
    finally {
        if ($null -ne $response) {
            $response.Close()
        }
    }
    return $result
}

function Get-ViteState {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [Parameter(Mandatory = $true)][int]$Port
    )

    $listeners = $null
    try {
        $listeners = @(Get-ListeningEndpoints -Port $Port)
    }
    catch {
        # 监听表不可用（受限安全软件等）：退回页面指纹，仍能区分「本项目页面」与「无响应」。
        $listeners = $null
    }

    if ($null -ne $listeners -and $listeners.Count -eq 0) {
        return 'Missing'
    }

    # 端口有监听者时重试几次：Vite 在冷启动或重编译时可能短暂不响应，不能一次超时就判成外部占用。
    $attempts = 3
    for ($attempt = 1; $attempt -le $attempts; $attempt++) {
        $probe = Invoke-HtmlProbe -Url $Url
        if ($probe.Responded) {
            if (-not [string]::IsNullOrEmpty($probe.Html) -and
                ($probe.Html.Contains('<title>inflow</title>') -or
                    $probe.Html.Contains('<title>信息流</title>')) -and
                $probe.Html.Contains('/src/main.tsx')) {
                return 'Project'
            }
            return 'Occupied'
        }
        if ($attempt -lt $attempts) {
            Start-Sleep -Milliseconds 400
        }
    }

    if ($null -eq $listeners) {
        # 无法证明端口被占用时不阻断启动；真被占用时 Vite 会以自己的错误退出。
        return 'Missing'
    }
    return 'Occupied'
}

function Get-PortOwnerText {
    param([Parameter(Mandatory = $true)][int]$Port)

    $listeners = @()
    try {
        $listeners = @(Get-ListeningEndpoints -Port $Port)
    }
    catch {
        $listeners = @()
    }
    $addresses = ($listeners | ForEach-Object { $_.ToString() }) -join '、'
    if ([string]::IsNullOrEmpty($addresses)) {
        $addresses = '监听地址未知'
    }

    try {
        $netstat = Join-Path $env:SystemRoot 'System32\netstat.exe'
        if (Test-Path -LiteralPath $netstat) {
            $pattern = '^\s*TCP\s+\S+:' + $Port + '\s+\S+\s+LISTENING\s+(\d+)\s*$'
            foreach ($line in @(& $netstat -ano -p tcp 2>$null)) {
                $match = [regex]::Match([string]$line, $pattern)
                if (-not $match.Success) {
                    continue
                }
                $ownerPid = 0
                if (-not [int]::TryParse($match.Groups[1].Value, [ref]$ownerPid)) {
                    continue
                }
                $owner = Get-Process -Id $ownerPid -ErrorAction SilentlyContinue
                if ($null -ne $owner) {
                    return ('{0}；PID {1}（{2}）' -f $addresses, $ownerPid, $owner.ProcessName)
                }
                return ('{0}；PID {1}' -f $addresses, $ownerPid)
            }
        }
    }
    catch {
        # 诊断信息取不到时只报告监听地址。
    }
    return $addresses
}

function Stop-OwnedProcessTree {
    param([System.Diagnostics.Process]$Process)

    if ($null -eq $Process) {
        return
    }
    try {
        if (-not $Process.HasExited) {
            & "$env:SystemRoot\System32\taskkill.exe" /PID $Process.Id /T /F 2>&1 | Out-Null
        }
    }
    catch {
        # Cleanup is best-effort and never targets a pre-existing Vite process.
    }
}

$root = [System.IO.Path]::GetFullPath($RootPath)
$desktopDir = Join-Path $root 'desktop'
$srcTauriDir = Join-Path $desktopDir 'src-tauri'

$vitePort = 1420
$viteUrl = 'http://127.0.0.1:1420/'

# run.bat dev / browser 需要自行启动 Vite，先给出可执行的占用诊断，而不是让 Vite 打印端口错误。
if ($PortPreflight) {
    $state = Get-ViteState -Url $viteUrl -Port $vitePort
    if ($state -eq 'Missing') {
        Write-Host '[端口] 127.0.0.1:1420 空闲。'
        exit 0
    }

    $owner = Get-PortOwnerText -Port $vitePort
    if ($state -eq 'Project') {
        Write-Host ('[端口] 本项目的信息流 Vite 已在运行：{0}' -f $owner)
        Write-Host '[端口] dev / browser 需要自行启动 Vite，请先结束该服务后重试。'
        exit 2
    }

    Write-Host ('[端口] 127.0.0.1:1420 已被其它服务占用：{0}' -f $owner)
    Write-Host '[端口] 请先结束该进程后重试；启动器不会关闭外部进程。'
    exit 3
}

# Build-affecting overrides make an existing exe's equivalence uncertain.
$buildOverrideNames = @(
    'RUSTFLAGS',
    'CARGO_ENCODED_RUSTFLAGS',
    'CARGO_BUILD_RUSTFLAGS',
    'CARGO_BUILD_TARGET',
    'RUSTC',
    'RUSTC_WRAPPER',
    'CARGO_BUILD_RUSTC',
    'CARGO_BUILD_RUSTC_WRAPPER'
)
foreach ($name in $buildOverrideNames) {
    $value = [System.Environment]::GetEnvironmentVariable($name)
    if (-not [string]::IsNullOrEmpty($value)) {
        exit 10
    }
}
foreach ($variable in Get-ChildItem Env:) {
    if ($variable.Name.StartsWith('CARGO_PROFILE_DEV_', [System.StringComparison]::OrdinalIgnoreCase) -and
        -not [string]::IsNullOrEmpty($variable.Value)) {
        exit 10
    }
}

# A non-empty TAURI_CONFIG must be handled by the Tauri CLI.
if (-not [string]::IsNullOrEmpty($env:TAURI_CONFIG)) {
    exit 10
}

if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $targetDir = Join-Path $srcTauriDir 'target'
}
elseif ([System.IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) {
    $targetDir = [System.IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
}
else {
    $targetDir = [System.IO.Path]::GetFullPath((Join-Path $srcTauriDir $env:CARGO_TARGET_DIR))
}

$exePath = Join-Path $targetDir 'debug\inflow-desktop.exe'
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    exit 10
}

$exeWriteTimeUtc = (Get-Item -LiteralPath $exePath -Force).LastWriteTimeUtc
$inputPaths = @(
    (Join-Path $root 'Cargo.toml'),
    (Join-Path $root 'Cargo.lock'),
    (Join-Path $root 'rust-toolchain.toml'),
    (Join-Path $root 'crates'),
    $srcTauriDir
)
$optionalCargoConfigs = @(
    (Join-Path $root '.cargo'),
    (Join-Path $desktopDir '.cargo')
)
foreach ($optionalCargoConfig in $optionalCargoConfigs) {
    if (Test-Path -LiteralPath $optionalCargoConfig) {
        $inputPaths += $optionalCargoConfig
    }
}

foreach ($inputPath in $inputPaths) {
    if (-not (Test-InputNotNewer -Path $inputPath -ExeWriteTimeUtc $exeWriteTimeUtc -ExcludedTargetDir $targetDir)) {
        exit 10
    }
}

$viteProcess = $null
$appProcess = $null
$startedVite = $false
$exitCode = 1

try {
    $viteState = Get-ViteState -Url $viteUrl -Port $vitePort
    if ($viteState -eq 'Occupied') {
        throw ('端口 1420 已被非本项目的服务占用：{0}。启动器不会关闭已有进程，请先结束该进程后重试。' -f (Get-PortOwnerText -Port $vitePort))
    }

    if ($viteState -eq 'Missing') {
        Write-Host '[启动] 正在启动 Vite 开发服务（最长等待 60 秒）...'
        $viteProcess = Start-Process -FilePath $env:ComSpec `
            -ArgumentList @('/d', '/s', '/c', 'npm run dev') `
            -WorkingDirectory $desktopDir -NoNewWindow -PassThru
        $startedVite = $true

        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        while ($true) {
            Start-Sleep -Milliseconds 250
            $viteState = Get-ViteState -Url $viteUrl -Port $vitePort
            if ($viteState -eq 'Project') {
                break
            }
            # 刚监听的瞬间页面可能还没就绪：继续等，真正的失败由 Vite 退出或 60 秒超时暴露。
            if ($viteProcess.HasExited) {
                throw 'Vite 开发服务提前退出，请查看上方 npm 输出（端口被抢占时 Vite 会以 strictPort 失败退出）。'
            }
            if ($watch.Elapsed -ge [TimeSpan]::FromSeconds(60)) {
                throw ('等待 Vite 就绪超过 60 秒；端口监听者：{0}' -f (Get-PortOwnerText -Port $vitePort))
            }
        }
        $watch.Stop()
        Write-Host '[就绪] 本次启动的 Vite 服务已就绪。'
    }
    else {
        Write-Host '[环境] 复用已运行的信息流 Vite 服务；退出应用不会关闭它。'
    }

    Write-Host '[快速] 使用已编译核心；源码更新会自动重新编译。'
    Write-Host '[运行] 启动 debug 桌面应用，不经过 Cargo。'
    # 复用当前控制台，让 debug 构建的 panic / 日志直接出现在 run.bat 窗口里。
    $appProcess = Start-Process -FilePath $exePath -WorkingDirectory $srcTauriDir -NoNewWindow -PassThru
    $appProcess.WaitForExit()
    $exitCode = $appProcess.ExitCode
    if ($exitCode -eq 2) {
        Write-Host '[提示] 信息流已在后台运行（请检查右下角系统托盘），本次启动已取消。'
    }
    elseif ($exitCode -ne 0) {
        Write-Host ('[错误] 桌面应用异常退出，退出码 {0}；请检查上方应用输出。' -f $exitCode)
    }
}
catch {
    Write-Host "[错误] $($_.Exception.Message)"
    $exitCode = 1
}
finally {
    if ($startedVite) {
        Write-Host '[清理] 正在关闭本次启动的 Vite 进程树。'
    }
    Stop-OwnedProcessTree -Process $appProcess
    Stop-OwnedProcessTree -Process $viteProcess
}

exit $exitCode
