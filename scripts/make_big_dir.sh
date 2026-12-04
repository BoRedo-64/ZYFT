#!/usr/bin/env bash
# Creates N empty files (default 50000) in /tmp/zyft-big for the
# "opening a huge folder must not freeze the UI" check.
set -euo pipefail

dir=/tmp/zyft-big
count=${1:-50000}

mkdir -p "$dir"
cd "$dir"
seq -f 'file%.0f.txt' 1 "$count" | xargs touch
mkdir -p "folder A" "folder b" "Folder 10" "folder 2"
echo "$(find "$dir" -mindepth 1 -maxdepth 1 | wc -l) entries in $dir"
