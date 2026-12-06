@echo off
setlocal EnableExtensions
chcp 65001 >nul
title InfoWorld 开发入口
cd /d "%~dp0"

set "ROOT=%CD%"
set "MODE=%~1"
if not defined MODE set "MODE=app"
set "TOOLCHAIN_DIR="

if /i "%MODE%"=="help" goto :usage
if /i "%MODE%"=="-h" goto :usage
if /i "%MODE%"=="--help" goto :usage

echo.
echo   InfoWorld 信息管家
echo   ==================
echo   项目目录 : %ROOT%
echo   运行模式 : %MODE%
echo   核心形态 : 进程内 Rust 核心（iw-core），无 Python 运行时
echo.

if /i "%MODE%"=="app" goto :app
if /i "%MODE%"=="dev" goto :dev
if /i "%MODE%"=="browser" goto :browser
if /i "%MODE%"=="check" goto :check
if /i "%MODE%"=="build" goto :build
echo [错误] 未知模式: %MODE%
goto :usage

rem ---- 快速模式：复用新鲜 debug 核心，必要时回退完整开发启动 ----
:app
call :ensure_node
if errorlevel 1 goto :fail
call :ensure_rust
if errorlevel 1 goto :fail
call :ensure_desktop_deps
if errorlevel 1 goto :fail
set "POWERSHELL_HOST=powershell"
where pwsh >nul 2>nul
if not errorlevel 1 set "POWERSHELL_HOST=pwsh"
where %POWERSHELL_HOST% >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到 PowerShell，无法检查可复用的桌面核心。
  goto :fail
)
echo [启动] 优先使用已编译核心；源码更新会自动重新编译。
%POWERSHELL_HOST% -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\start-desktop-app.ps1" -RootPath "%ROOT%"
set "RESULT=%ERRORLEVEL%"
if "%RESULT%"=="10" goto :app_fallback
if not "%RESULT%"=="0" (
  echo [错误] 快速启动失败，未回退 Cargo；请根据上方信息处理。
  goto :fail
)
goto :done

:app_fallback
echo [编译] debug 核心需要重新构建，可能需要几分钟 ...
goto :run_dev

rem ---- 完整开发模式：真实 Tauri 桌面 + Vite + Rust 源码监听 ----
:dev
call :ensure_node
if errorlevel 1 goto :fail
call :ensure_rust
if errorlevel 1 goto :fail
call :ensure_desktop_deps
if errorlevel 1 goto :fail
:run_dev
call :preflight_port
if errorlevel 1 goto :fail
echo [运行] 完整启动 Tauri 开发环境（监听 Rust 源码变化）...
pushd desktop
call npm run tauri:dev
set "RESULT=%ERRORLEVEL%"
popd
if not "%RESULT%"=="0" (
  echo [错误] 桌面应用异常退出。
  goto :fail
)
goto :done

rem ---- 浏览器 Mock 预览：Vite + 内存桥接，不落盘 ----
:browser
call :ensure_node
if errorlevel 1 goto :fail
call :ensure_desktop_deps
if errorlevel 1 goto :fail
call :preflight_port
if errorlevel 1 goto :fail
echo [运行] 启动浏览器预览（内存 Mock，数据不持久化）...
echo         地址: http://127.0.0.1:1420
pushd desktop
call npm run dev
set "RESULT=%ERRORLEVEL%"
popd
if not "%RESULT%"=="0" (
  echo [错误] Vite 开发服务器异常退出。
  goto :fail
)
goto :done

rem ---- 门禁：Rust workspace（fmt/clippy/test）+ 前端 Vitest/typecheck ----
:check
call :ensure_node
if errorlevel 1 goto :fail
call :ensure_rust
if errorlevel 1 goto :fail
call :ensure_desktop_deps
if errorlevel 1 goto :fail
echo [检查] Rust workspace 门禁：rustfmt + clippy -D warnings + cargo test ...
call "%ROOT%\scripts\check.cmd"
if errorlevel 1 goto :fail
echo [检查] 前端单元测试与 TypeScript 类型检查 ...
pushd desktop
call npm test
if errorlevel 1 (
  popd
  goto :fail
)
call npm run typecheck
if errorlevel 1 (
  popd
  goto :fail
)
popd
echo.
echo [完成] Rust 与前端门禁通过。
goto :done

rem ---- 打包：Tauri 安装包（NSIS/MSI，见方案 §16）----
:build
call :ensure_node
if errorlevel 1 goto :fail
call :ensure_rust
if errorlevel 1 goto :fail
call :ensure_desktop_deps
if errorlevel 1 goto :fail
echo [打包] npm run tauri:build；产物在 desktop\src-tauri\target\release\bundle ...
pushd desktop
call npm run tauri:build
set "RESULT=%ERRORLEVEL%"
popd
if not "%RESULT%"=="0" (
  echo [错误] 安装包构建失败。
  goto :fail
)
goto :done

rem ---- 子过程 ----
:preflight_port
set "POWERSHELL_HOST=powershell"
where pwsh >nul 2>nul
if not errorlevel 1 set "POWERSHELL_HOST=pwsh"
where %POWERSHELL_HOST% >nul 2>nul
if errorlevel 1 exit /b 0
%POWERSHELL_HOST% -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%ROOT%\scripts\start-desktop-app.ps1" -RootPath "%ROOT%" -PortPreflight
if errorlevel 2 (
  echo [错误] 端口 1420 被占用，Vite 无法启动；请按上方提示结束占用进程后重试。
  exit /b 1
)
if errorlevel 1 (
  echo [提示] 端口自检未完成（返回码 %ERRORLEVEL%），继续启动；Vite 仍可能报端口冲突。
)
exit /b 0

:ensure_node
where node >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到 Node.js，请安装 Node.js 20.19 或更高版本。
  exit /b 1
)
where npm >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到 npm，请确认 Node.js 安装完整。
  exit /b 1
)
exit /b 0

:ensure_desktop_deps
if exist "desktop\node_modules" exit /b 0
echo [初始化] 安装桌面依赖 ...
pushd desktop
call npm install
set "RESULT=%ERRORLEVEL%"
popd
if not "%RESULT%"=="0" (
  echo [错误] 桌面依赖安装失败，请检查网络或手动运行: pushd desktop ^&^& npm install
  exit /b 1
)
exit /b 0

:ensure_rust
where cargo >nul 2>nul
if not errorlevel 1 exit /b 0
if defined INFOWORLD_TOOLCHAIN if exist "%INFOWORLD_TOOLCHAIN%\cargo\bin\cargo.exe" set "TOOLCHAIN_DIR=%INFOWORLD_TOOLCHAIN%"
if not defined TOOLCHAIN_DIR if exist "%ROOT%\..\InfoWorld-toolchain\cargo\bin\cargo.exe" set "TOOLCHAIN_DIR=%ROOT%\..\InfoWorld-toolchain"
if defined TOOLCHAIN_DIR for %%I in ("%TOOLCHAIN_DIR%") do set "TOOLCHAIN_DIR=%%~fI"
if not defined TOOLCHAIN_DIR (
  echo [错误] 未找到 Rust/Cargo。
  echo   安装 Rust: https://rustup.rs
  echo   或把独立工具链放到: %ROOT%\..\InfoWorld-toolchain
  echo   或设置 INFOWORLD_TOOLCHAIN 指向包含 cargo\bin\cargo.exe 的目录。
  exit /b 1
)
set "CARGO_HOME=%TOOLCHAIN_DIR%\cargo"
set "RUSTUP_HOME=%TOOLCHAIN_DIR%\rustup"
set "PATH=%TOOLCHAIN_DIR%\cargo\bin;%PATH%"
echo [环境] 使用独立 Rust 工具链: %TOOLCHAIN_DIR%
exit /b 0

:usage
echo 用法: run.bat [app / dev / browser / check / build / help]
echo   app      快速启动桌面应用（默认；核心缺失或更新时自动编译）
echo   dev      完整 Tauri 开发启动（监听 Rust 源码变化）
echo   browser  启动浏览器 Mock 预览（内存数据，不持久化）
echo   check    Rust workspace 门禁 + 前端 Vitest/typecheck
echo   build    npm run tauri:build，构建 NSIS/MSI 安装包
echo   help     显示本帮助
goto :done

:done
echo.
echo [完成] 已退出。
if /i "%MODE%"=="check" exit /b 0
if /i "%MODE%"=="help" exit /b 0
if /i "%MODE%"=="-h" exit /b 0
if /i "%MODE%"=="--help" exit /b 0
if /i "%MODE%"=="build" exit /b 0
pause
exit /b 0

:fail
echo.
echo [失败] 请查看上方错误信息。
pause
exit /b 1
