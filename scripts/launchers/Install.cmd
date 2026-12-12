@echo off
setlocal DisableDelayedExpansion
"%~dp0dl.exe" gopeed install --interactive %*
set "result=%errorlevel%"
pause
exit /b %result%
