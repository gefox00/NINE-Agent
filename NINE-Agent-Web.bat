@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\launch_web.ps1" -Workspace "%CD%" %*
endlocal
