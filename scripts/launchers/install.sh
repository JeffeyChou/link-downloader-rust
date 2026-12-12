#!/bin/sh
# Finder and file managers can launch from a directory outside the archive.
dir=$(CDPATH= cd -P -- "$(dirname -- "$0")" && pwd) || exit 1
printf '%s\n' '自动检查并补齐缺少的依赖 / Checking for Gopeed, yt-dlp and FFmpeg…'
"$dir/dl" gopeed install --interactive "$@"
result=$?
if [ -t 0 ]; then
    printf '\n按回车关闭 / Press Enter to close '
    read -r reply
fi
exit "$result"
