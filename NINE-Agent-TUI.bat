@echo off
setlocal
set "ROOT=%~dp0"
set "EXE=%ROOT%target\release\nine-agent.exe"
if not exist "%EXE%" (
    powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT%scripts\build.ps1"
)
"%EXE%" --workspace "%CD%" tui %*
endlocal
