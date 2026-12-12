@echo off
rem Quality-eval runner for M0 T0.1 (docs/semantic-layer-and-validation-design.md section 4.1).
rem
rem Resolves the private Rust toolchain (PATH first, then INFOWORLD_TOOLCHAIN,
rem then ..\InfoWorld-toolchain next to this repository), enables the opt-in
rem runner, forwards an optional provider mode and prints where the report went.
rem
rem Usage:
rem   scripts\quality-eval.cmd                  scripted loopback server, 3 repetitions
rem   scripts\quality-eval.cmd --repeats 1      fewer repetitions
rem   scripts\quality-eval.cmd --model          use the INFOWORLD_QUALITY_* provider env
rem
rem Real-model example (set these before calling the script):
rem   set INFOWORLD_QUALITY_PROVIDER=my-provider
rem   set INFOWORLD_QUALITY_BASE_URL=https://example.test/v1
rem   set INFOWORLD_QUALITY_MODEL=some-model
rem   set INFOWORLD_QUALITY_API_KEY_ENV=MY_PROVIDER_API_KEY
rem   scripts\quality-eval.cmd --model
setlocal EnableExtensions

rem Capture the script location before any SHIFT: `shift` also moves %0, so a
rem later %~dp0 would resolve against an argument value instead of this file.
set "SCRIPT_DIR=%~dp0"
for %%I in ("%SCRIPT_DIR%..") do set "REPO_ROOT=%%~fI"
for %%I in ("%SCRIPT_DIR%..\..") do set "TOOLCHAIN_ROOT=%%~fI\InfoWorld-toolchain"

set "REPEATS="
set "FORCE_MODEL="
set "SHOW_USAGE="

:parse
if "%~1"=="" goto parsed
if /i "%~1"=="--repeats" goto parse_repeats
if /i "%~1"=="--model" goto parse_model
if /i "%~1"=="--help" goto parse_help
echo [error] unknown argument: %~1
exit /b 2

:parse_repeats
set "REPEATS=%~2"
shift
shift
goto parse

:parse_model
set "FORCE_MODEL=1"
shift
goto parse

:parse_help
set "SHOW_USAGE=1"
shift
goto parse

:parsed
if defined SHOW_USAGE goto show_usage

rem --- toolchain ------------------------------------------------------------
set "TOOLCHAIN="
where cargo >nul 2>nul
if not errorlevel 1 goto have_toolchain
if defined INFOWORLD_TOOLCHAIN if exist "%INFOWORLD_TOOLCHAIN%\cargo\bin\cargo.exe" set "TOOLCHAIN=%INFOWORLD_TOOLCHAIN%"
if not defined TOOLCHAIN goto detect_toolchain
goto have_private_toolchain

:detect_toolchain
if exist "%TOOLCHAIN_ROOT%\cargo\bin\cargo.exe" set "TOOLCHAIN=%TOOLCHAIN_ROOT%"
if defined TOOLCHAIN goto have_private_toolchain
echo [error] cargo was not found on PATH and no private toolchain was detected.
echo         Install Rust from https://rustup.rs, set INFOWORLD_TOOLCHAIN, or place
echo         the toolchain at "%TOOLCHAIN_ROOT%".
exit /b 1

:have_private_toolchain
set "CARGO_HOME=%TOOLCHAIN%\cargo"
set "RUSTUP_HOME=%TOOLCHAIN%\rustup"
set "PATH=%TOOLCHAIN%\cargo\bin;%PATH%"
echo [env] using the private Rust toolchain: %TOOLCHAIN%

:have_toolchain
rem --- run ------------------------------------------------------------------
set "INFOWORLD_QUALITY_EVAL=1"
if defined REPEATS set "INFOWORLD_QUALITY_REPEATS=%REPEATS%"
if defined FORCE_MODEL goto run
set "INFOWORLD_QUALITY_PROVIDER=scripted"

:run
pushd "%REPO_ROOT%"
cargo test -p inflow-core --test quality_eval -- --ignored --nocapture
set "STATUS=%errorlevel%"
popd
if not "%STATUS%"=="0" goto failed
echo [ok] report: target\quality-eval\report.json and target\quality-eval\report.md
exit /b 0

:failed
echo [error] quality eval failed with exit code %STATUS%
exit /b %STATUS%

:show_usage
echo Usage: scripts\quality-eval.cmd [--repeats NUMBER] [--model]
echo.
echo   --repeats NUMBER  repetitions, default 3; every repetition uses its own temporary data directory
echo   --model           run against INFOWORLD_QUALITY_PROVIDER / _BASE_URL / _MODEL
echo                     instead of the scripted loopback server
exit /b 0
