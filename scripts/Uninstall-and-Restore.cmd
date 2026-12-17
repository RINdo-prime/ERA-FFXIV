@rem 2>nul
@echo off
setlocal DisableDelayedExpansion
chcp 65001 >nul
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -STA -ExecutionPolicy Bypass -File "%~dp0uninstall-and-restore.ps1" %*
set "ERA_EXIT=%ERRORLEVEL%"
if not "%ERA_EXIT%"=="0" (
    pause
) else if "%~1"=="" pause
exit /b %ERA_EXIT%
