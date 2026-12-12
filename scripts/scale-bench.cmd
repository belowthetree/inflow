@echo off
rem Windows entry point for the inflow scale benchmark (task T0.2).
rem
rem Runs the opt-in `crates\inflow-core\tests\scale_bench.rs` benchmark and writes
rem `target\scale-bench\report.json`: write throughput, chunk/vector index build
rem time, retrieval p50/p95/p99 per filter/limit/mode cell, per-item pipeline
rem stage latencies, database and WAL sizes and `PRAGMA integrity_check`.
rem
rem The wrapper also samples the peak working set (RSS) of the test process with
rem `Get-Process` and patches it into the report
rem (`environment.process.rss_peak_bytes`), because a Rust test cannot read its
rem own peak RSS portably.
rem
rem Usage:
rem   scripts\scale-bench.cmd
rem   set INFOWORLD_SCALE_ITEMS=10000 && scripts\scale-bench.cmd
rem
rem Environment:
rem   INFOWORLD_SCALE_ITEMS           corpus size (default 1000)
rem   INFOWORLD_SCALE_QUERIES         queries per retrieval cell (default 200)
rem   INFOWORLD_SCALE_PIPELINE_ITEMS  items sampled by the pipeline (default: ITEMS)
rem   INFOWORLD_SCALE_OUT             report path (default target\scale-bench\report.json)
rem   INFOWORLD_SCALE_PROFILE         release (default) or debug
rem   INFOWORLD_SCALE_RSS             set 0 to skip the RSS sampling
rem
rem 10k / 100k runs are manual by design (design document section 4.4): they take
rem minutes, and a synchronous vector rebuild refuses more than 200,000 chunks, so
rem it is reported as `write.vector_error` instead of failing the run.
setlocal
pushd "%~dp0.."

rem This checkout keeps the Rust toolchain outside the default PATH.
set "CARGO_HOME=E:\Project\InfoWorld-toolchain\cargo"
set "RUSTUP_HOME=E:\Project\InfoWorld-toolchain\rustup"
set "PATH=%CARGO_HOME%\bin;%PATH%"

if not defined INFOWORLD_SCALE_ITEMS set "INFOWORLD_SCALE_ITEMS=1000"
if not defined INFOWORLD_SCALE_QUERIES set "INFOWORLD_SCALE_QUERIES=200"
if not defined INFOWORLD_SCALE_OUT set "INFOWORLD_SCALE_OUT=target\scale-bench\report.json"
if not defined INFOWORLD_SCALE_PROFILE set "INFOWORLD_SCALE_PROFILE=release"
if not defined INFOWORLD_SCALE_RSS set "INFOWORLD_SCALE_RSS=1"

if /I "%INFOWORLD_SCALE_PROFILE%"=="debug" (
  set "CARGO_ARGS=test -p inflow-core --test scale_bench -- --ignored --nocapture"
  echo [scale-bench] profile: debug ^(unoptimised: latencies are not representative^)
) else (
  set "CARGO_ARGS=test -p inflow-core --test scale_bench --release -- --ignored --nocapture"
  echo [scale-bench] profile: release
)
echo [scale-bench] items=%INFOWORLD_SCALE_ITEMS% queries=%INFOWORLD_SCALE_QUERIES% out=%INFOWORLD_SCALE_OUT%

set "PWSH=powershell"
where pwsh >nul 2>nul
if not errorlevel 1 set "PWSH=pwsh"

if /I "%INFOWORLD_SCALE_RSS%"=="0" goto :run_plain

echo [scale-bench] sampling the peak RSS of the test process...
"%PWSH%" -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference='Stop'; $cargoArgs=($env:CARGO_ARGS).Split(' '); $p=Start-Process -FilePath 'cargo' -ArgumentList $cargoArgs -NoNewWindow -PassThru; $peak=0; while(-not $p.HasExited){ Get-Process -Name 'scale_bench*' -ErrorAction SilentlyContinue | ForEach-Object { if($_.WorkingSet64 -gt $peak){ $peak=$_.WorkingSet64 } }; Start-Sleep -Milliseconds 250 }; $p.WaitForExit(); $code=$p.ExitCode; Write-Host ('[scale-bench] peak test-process RSS: ' + [math]::Round($peak/1MB,1) + ' MB'); if($code -eq 0 -and $peak -gt 0){ $path=$env:INFOWORLD_SCALE_OUT; if(Test-Path -LiteralPath $path){ $report=Get-Content -Raw -LiteralPath $path | ConvertFrom-Json; $report.environment.process.rss_peak_bytes=[int64]$peak; $report.environment.process | Add-Member -NotePropertyName rss_peak_mb -NotePropertyValue ([math]::Round([double]$peak/1MB,1)) -Force; $text=$report | ConvertTo-Json -Depth 32; [System.IO.File]::WriteAllText((Resolve-Path -LiteralPath $path).ProviderPath, $text, (New-Object System.Text.UTF8Encoding($false))) } }; exit $code"
set "EXIT_CODE=%ERRORLEVEL%"
goto :summary

:run_plain
cargo %CARGO_ARGS%
set "EXIT_CODE=%ERRORLEVEL%"

:summary
if not "%EXIT_CODE%"=="0" (
  echo [scale-bench] FAILED with exit code %EXIT_CODE%
  popd
  exit /b %EXIT_CODE%
)
echo [scale-bench] report: %INFOWORLD_SCALE_OUT%
if exist "%INFOWORLD_SCALE_OUT%" for %%F in ("%INFOWORLD_SCALE_OUT%") do echo [scale-bench] report size: %%~zF bytes
popd
exit /b 0
