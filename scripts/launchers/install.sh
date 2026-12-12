#!/bin/sh
# Finder and file managers can launch from a directory outside the archive.
dir=$(CDPATH= cd -P -- "$(dirname -- "$0")" && pwd) || exit 1
"$dir/dl" gopeed install --interactive "$@"
result=$?
if [ -t 0 ] && { [ "$(uname -s)" = Darwin ] || [ "$result" -ne 0 ]; }; then
    printf '\n按回车关闭 / Press Enter to close '
    read -r reply
fi
exit "$result"
