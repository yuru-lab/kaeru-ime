@echo off
setlocal
chcp 65001 >nul
echo ============================================================
echo   Kaeru IME Uninstaller for Windows 11 (TSF)
echo ============================================================
powershell -NoProfile -ExecutionPolicy Bypass -Command "Start-Process powershell -Verb RunAs -Wait -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File \"%~dp0uninstall-tsf.ps1\"'"
echo.
echo [OK] Kaeru IME uninstallation completed.
pause
