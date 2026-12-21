@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\launch_mobile.ps1" -Workspace "%CD%" -OpenDesktop %*
pause
endlocal
