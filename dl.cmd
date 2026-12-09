@echo off
if exist "%~dp0target\release\dl.exe" (
  "%~dp0target\release\dl.exe" %*
  exit /b
)
if exist "%~dp0target\debug\dl.exe" (
  "%~dp0target\debug\dl.exe" %*
  exit /b
)
echo Build first: cargo build -p dl-cli
exit /b 1
