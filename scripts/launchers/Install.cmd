@echo off
setlocal DisableDelayedExpansion
echo Checking for Gopeed, yt-dlp and FFmpeg. Missing tools will be installed.
"%~dp0dl.exe" gopeed install --interactive %*
set "result=%errorlevel%"
pause
exit /b %result%
