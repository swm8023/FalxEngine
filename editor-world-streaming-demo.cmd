@echo off
setlocal
set "SCRIPT=%~dp0restart_editor.ps1"
where.exe pwsh.exe >nul 2>&1
if errorlevel 1 (
    set "PSModulePath="
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" -Project "examples/world-streaming-demo" %*
) else (
    pwsh.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" -Project "examples/world-streaming-demo" %*
)
if errorlevel 1 pause
