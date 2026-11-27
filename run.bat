@echo off
setlocal EnableExtensions
chcp 65001 >nul
title InfoWorld 信息管家
cd /d "%~dp0"

set "ROOT=%CD%"
set "MODE=%~1"
if not defined MODE set "MODE=app"
set "TOOLCHAIN_DIR="

if /i "%MODE%"=="help" goto :usage
if /i "%MODE%"=="-h" goto :usage
if /i "%MODE%"=="--help" goto :usage

if defined INFOWORLD_HOME (
  set "DEFAULT_DATA_DIR=%INFOWORLD_HOME%"
) else (
  set "DEFAULT_DATA_DIR=%USERPROFILE%\.infoworld"
)
if defined INFOWORLD_DATA_DIR (
  set "DISPLAY_DATA_DIR=%INFOWORLD_DATA_DIR% (环境变量覆盖)"
) else (
  set "DISPLAY_DATA_DIR=%DEFAULT_DATA_DIR% (或应用内设置的自定义目录)"
)

echo.
echo   InfoWorld 信息管家
echo   ==================
echo   项目目录 : %ROOT%
echo   数据目录 : %DISPLAY_DATA_DIR%
echo   运行模式 : %MODE%
echo.

rem ---- Python 环境 ----
if not exist ".venv\Scripts\python.exe" (
  echo [初始化] 创建 Python 虚拟环境 ...
  where py >nul 2>nul
  if errorlevel 1 (
    python -m venv .venv
  ) else (
    py -3 -m venv .venv
  )
  if errorlevel 1 goto :python_failed
)

if not exist ".venv\Scripts\infoworld.exe" (
  echo [初始化] 安装 Python 依赖，首次执行需要联网 ...
  ".venv\Scripts\python.exe" -m pip install -e ".[dev]"
  if errorlevel 1 goto :pip_failed
) else (
  rem 解析/OCR 依赖可能是后续版本新增的，缺失时补装。
  ".venv\Scripts\python.exe" -c "import pypdf, pypdfium2, PIL, winsdk, docx, openpyxl, pptx" >nul 2>&1
  if errorlevel 1 (
    echo [初始化] 安装文档解析依赖 ...
    ".venv\Scripts\python.exe" -m pip install -e ".[dev]"
    if errorlevel 1 goto :pip_failed
  )
)
set "INFOWORLD_CORE_EXECUTABLE=%ROOT%\.venv\Scripts\infoworld.exe"

if /i "%MODE%"=="check" goto :check
if /i "%MODE%"=="core" goto :core
if /i "%MODE%"=="browser" goto :browser
if /i "%MODE%"=="app" goto :app
echo [错误] 未知模式: %MODE%
goto :usage

:check
echo [检查] Python 核心 ...
for /f "delims=" %%V in ('".venv\Scripts\python.exe" --version 2^>^&1') do echo   %%V
where node >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到 Node.js。
) else (
  for /f "delims=" %%V in ('node --version') do echo   Node %%V
)
if exist "desktop\node_modules" (
  echo   桌面依赖已安装
) else (
  echo   桌面依赖未安装，运行时会自动 npm install
)
call :ensure_rust
if errorlevel 1 goto :fail
echo.
echo [完成] 环境检查通过。双击 run.bat 可启动桌面应用。
goto :done

:core
echo [运行] 常驻核心前台运行，按 Ctrl+C 停止 ...
if defined INFOWORLD_DATA_DIR (
  ".venv\Scripts\infoworld.exe" core serve --data-dir "%INFOWORLD_DATA_DIR%"
) else (
  ".venv\Scripts\infoworld.exe" core serve
)
goto :done

:browser
call :ensure_node
if errorlevel 1 goto :fail
echo [运行] 启动浏览器预览（内存 Mock，数据不持久化）...
echo         地址: http://127.0.0.1:1420
pushd desktop
call npm run dev
popd
goto :done

:app
call :ensure_node
if errorlevel 1 goto :fail
call :ensure_rust
if errorlevel 1 goto :fail
echo [运行] 启动 Tauri 桌面应用；首次编译可能需要几分钟 ...
pushd desktop
call npm run tauri:dev
if errorlevel 1 (
  popd
  echo [错误] 桌面应用异常退出。
  goto :fail
)
popd
goto :done

rem ---- 子过程 ----
:ensure_node
where node >nul 2>nul
if errorlevel 1 (
  echo [错误] 未找到 Node.js，请安装 Node.js 20.19 或更高版本。
  exit /b 1
)
if not exist "desktop\node_modules" (
  echo [初始化] 安装桌面依赖 ...
  pushd desktop
  call npm install
  if errorlevel 1 (
    popd
    exit /b 1
  )
  popd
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

:python_failed
echo [错误] 创建 Python 虚拟环境失败，请确认已安装 Python 3.11+。
goto :fail

:pip_failed
echo [错误] 安装 Python 依赖失败，请检查网络或手动运行:
echo   .venv\Scripts\python.exe -m pip install -e ".[dev]"
goto :fail

:usage
echo 用法: run.bat [app / browser / core / check / help]
echo   app      启动 Tauri 桌面应用（默认）
echo   browser  启动浏览器预览（内存 Mock，不持久化）
echo   core     前台启动本地常驻核心
echo   check    检查运行环境后退出
goto :done

:done
echo.
echo [完成] 已退出。
if /i "%MODE%"=="check" exit /b 0
if /i "%MODE%"=="help" exit /b 0
pause
exit /b 0

:fail
echo.
echo [失败] 请查看上方错误信息。
pause
exit /b 1
