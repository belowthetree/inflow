@echo off
rem WebView E2E 入口（T0.3）：设置隔离的数据目录与 WebView2 远程调试参数，
rem 然后交给 desktop\e2e\run.mjs 编排（fake provider → seed → 应用 → CDP 场景）。
rem
rem 可用环境变量：
rem   INFOWORLD_E2E_CDP_PORT    CDP 端口（默认 9333，与 run.mjs 契约一致）
rem   INFOWORLD_E2E_APP         debug 可执行文件（默认 desktop\src-tauri\target\debug\inflow-desktop.exe）
rem   INFOWORLD_E2E_SEED_BIN    已编译好的 e2e_seed 可执行文件（跳过 cargo run）
rem   INFOWORLD_DATA_DIR        复用已有数据目录（默认 target\e2e\data）
rem   INFOWORLD_E2E_KEEP_DATA   设为 1 时保留上次的数据目录
setlocal EnableExtensions
chcp 65001 >nul
cd /d "%~dp0\.."

set "ROOT=%CD%"
set "TOOLCHAIN_DIR="

where node >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到 Node.js，请安装 Node.js 20.19 或更高版本。
  exit /b 1
)

rem 与 run.bat 相同的工具链解析：PATH 优先，其次 INFOWORLD_TOOLCHAIN，再其次仓库旁的 InfoWorld-toolchain。
where cargo >nul 2>nul
if not errorlevel 1 goto :toolchain_ready
if defined INFOWORLD_TOOLCHAIN if exist "%INFOWORLD_TOOLCHAIN%\cargo\bin\cargo.exe" set "TOOLCHAIN_DIR=%INFOWORLD_TOOLCHAIN%"
if not defined TOOLCHAIN_DIR if exist "%ROOT%\..\InfoWorld-toolchain\cargo\bin\cargo.exe" set "TOOLCHAIN_DIR=%ROOT%\..\InfoWorld-toolchain"
if not defined TOOLCHAIN_DIR (
  echo [提示] 未找到 Rust/Cargo：只能复用已编译的 e2e_seed（INFOWORLD_E2E_SEED_BIN）。
  goto :toolchain_ready
)
set "CARGO_HOME=%TOOLCHAIN_DIR%\cargo"
set "RUSTUP_HOME=%TOOLCHAIN_DIR%\rustup"
set "PATH=%TOOLCHAIN_DIR%\cargo\bin;%PATH%"
echo [环境] 使用独立 Rust 工具链: %TOOLCHAIN_DIR%

:toolchain_ready
if not defined INFOWORLD_E2E_CDP_PORT set "INFOWORLD_E2E_CDP_PORT=9333"
if not defined INFOWORLD_DATA_DIR set "INFOWORLD_DATA_DIR=%ROOT%\target\e2e\data"
if not defined INFOWORLD_LANG set "INFOWORLD_LANG=zh-CN"

rem WebView2 远程调试：端口必须与 run.mjs 一致，remote-allow-origins 允许 Playwright 的 CDP 连接。
set "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=%INFOWORLD_E2E_CDP_PORT% --remote-allow-origins=*"

echo [E2E] 数据目录 : %INFOWORLD_DATA_DIR%
echo [E2E] 语言     : %INFOWORLD_LANG%
echo [E2E] CDP 端口 : %INFOWORLD_E2E_CDP_PORT%
echo [E2E] 报告     : %ROOT%\target\e2e\report.json
echo.

if not exist "%ROOT%\desktop\e2e\node_modules\playwright-core" (
  echo [提示] 尚未安装 desktop\e2e 依赖：先执行 "cd desktop\e2e && npm install"。
)

node "%ROOT%\desktop\e2e\run.mjs" %*
set "RESULT=%ERRORLEVEL%"
if not "%RESULT%"=="0" (
  echo.
  echo [E2E] 失败：exit %RESULT%。详见 %ROOT%\target\e2e\report.json
) else (
  echo.
  echo [E2E] 通过：%ROOT%\target\e2e\report.json
)
exit /b %RESULT%
