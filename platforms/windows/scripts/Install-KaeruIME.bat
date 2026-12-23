@echo off
setlocal
chcp 65001 >nul
echo ============================================================
echo   Kaeru IME Installer for Windows 11 (TSF)
echo ============================================================
set "KAERU_INSTALL=%~dp0install-tsf.ps1"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference = 'Stop'; $p = Start-Process powershell -Verb RunAs -Wait -PassThru -ArgumentList ('-NoProfile -ExecutionPolicy Bypass -File ' + [char]34 + $env:KAERU_INSTALL + [char]34); exit $p.ExitCode"
if errorlevel 1 (
    echo [ERROR] Installation did not complete.
    pause
    exit /b 1
)
echo.
echo [OK] Kaeru IME installation completed! Press Win+Space to select "Kaeru IME".
pause
