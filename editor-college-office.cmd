@echo off
setlocal
set "SCRIPT=%~dp0restart_editor.ps1"
where.exe pwsh.exe >nul 2>&1
if errorlevel 1 (
    set "PSModulePath="
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" -Project "examples/college-office" %*
) else (
    pwsh.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT%" -Project "examples/college-office" %*
)
if errorlevel 1 pause
