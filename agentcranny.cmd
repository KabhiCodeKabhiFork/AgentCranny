@echo off
rem agentCranny launcher for cmd.exe: forwards to agentcranny.ps1 (same commands as ./agentcranny).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0agentcranny.ps1" %*
exit /b %ERRORLEVEL%
