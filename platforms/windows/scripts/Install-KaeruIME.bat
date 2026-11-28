@echo off
setlocal
chcp 65001 >nul
echo ============================================================
echo   Kaeru IME Installer for Windows 11 (TSF)
echo ============================================================
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process powershell -Verb RunAs -Wait -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File \"%~dp0install-tsf.ps1\"'"
if errorlevel 1 (
    echo [ERROR] Installation did not complete.
    pause
    exit /b 1
)
echo.
echo [OK] Kaeru IME installation completed! Press Win+Space to select "Kaeru IME".
pause
