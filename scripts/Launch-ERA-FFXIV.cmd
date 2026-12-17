@rem 2>nul
@echo off
setlocal DisableDelayedExpansion
chcp 65001 >nul
set "ERA_SCRIPT_DIR=%~dp0"
set "ERA_DRY_RUN="
:check_args
if /i "%~1"=="--prepare-only" set "ERA_DRY_RUN=1"
if /i "%~1"=="-PrepareOnly" set "ERA_DRY_RUN=1"
if "%~1"=="" goto run
if /i "%~1"=="--dry-run" set "ERA_DRY_RUN=1"
if /i "%~1"=="-DryRun" set "ERA_DRY_RUN=1"
shift /1
goto check_args
:run
set "ERA_LAUNCHER=%ERA_SCRIPT_DIR%scripts\launch-v2.ps1"
if exist "%ERA_SCRIPT_DIR%package-release.ps1" set "ERA_LAUNCHER=%ERA_SCRIPT_DIR%launch-v2.ps1"
if exist "%ERA_SCRIPT_DIR%..\Cargo.toml" if exist "%ERA_SCRIPT_DIR%launch-dev.ps1" set "ERA_LAUNCHER=%ERA_SCRIPT_DIR%launch-dev.ps1"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -STA -ExecutionPolicy Bypass -File "%ERA_LAUNCHER%" %*
set "ERA_EXIT=%ERRORLEVEL%"
if not defined ERA_DRY_RUN if not "%ERA_EXIT%"=="0" pause
exit /b %ERA_EXIT%
