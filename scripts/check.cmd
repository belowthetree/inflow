@echo off
rem Windows entry point for the Rust workspace gate.
rem
rem The repository's check script is PowerShell, but a fresh Windows install
rem usually runs with a Restricted/RemoteSigned execution policy that refuses to
rem run unsigned .ps1 files. This wrapper bypasses the policy for this one
rem process only (no machine setting is changed) and forwards every argument.
rem
rem Usage:
rem   scripts\check.cmd
rem   scripts\check.cmd -Package inflow-domain
rem   scripts\check.cmd -Fix -SkipTests
setlocal
set "SCRIPT=%~dp0check.ps1"
where pwsh >nul 2>nul
if errorlevel 1 (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" %*
) else (
  pwsh -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" %*
)
exit /b %errorlevel%
