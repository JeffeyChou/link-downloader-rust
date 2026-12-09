@echo off
rem Use this checkout's development yt-dlp when none is configured or on PATH.
if not defined DL_YTDLP (
  where yt-dlp >nul 2>nul || if exist "%~dp0.venv\Scripts\yt-dlp.exe" set "DL_YTDLP=%~dp0.venv\Scripts\yt-dlp.exe"
)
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
