@echo off
title Kaarya - answers aloud; type DRIVE to allow, then just talk; Esc twice to stop
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0windows\start.ps1" -Speak
echo.
pause
