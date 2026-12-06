@echo off
rem Thin ASCII launcher: all logic and Chinese messages live in scripts\package.ps1.
rem cmd.exe misparses long UTF-8 batch files (code-page switch), so this file stays ASCII.
setlocal
cd /d "%~dp0"

set "PS=powershell"
where pwsh >nul 2>nul
if not errorlevel 1 set "PS=pwsh"

%PS% -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\package.ps1" %*
set "RESULT=%ERRORLEVEL%"
if not "%RESULT%"=="0" pause
exit /b %RESULT%
