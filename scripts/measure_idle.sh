#!/usr/bin/env bash
# Idle CPU and memory of one ZYFT window.
#
# Starts the release build on DIR (default $HOME), waits for it to settle,
# then reports memory (PSS and RSS from /proc/<pid>/smaps_rollup) and the
# CPU used over SECONDS (default 10) of idling.
#
# Usage: scripts/measure_idle.sh [DIR] [SECONDS]
set -euo pipefail

DIR="${1:-$HOME}"
SECONDS_IDLE="${2:-10}"
BIN="$(dirname "$0")/../target/release/zyft"
[ -x "$BIN" ] || { echo "No binary at $BIN (run: cargo build --release)" >&2; exit 1; }
if pgrep -x zyft >/dev/null; then
    echo "zyft is running; quit it first (pkill -x zyft)." >&2
    exit 1
fi

"$BIN" "$DIR" >/dev/null 2>&1 &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
sleep 5 # window shown, folder listed

ticks() { awk '{print $14 + $15}' "/proc/$pid/stat"; }
hz=$(getconf CLK_TCK)
before=$(ticks)
sleep "$SECONDS_IDLE"
after=$(ticks)

pss=$(awk '/^Pss:/ {print $2}' "/proc/$pid/smaps_rollup")
rss=$(awk '/^Rss:/ {print $2}' "/proc/$pid/smaps_rollup")
entries=$(find "$DIR" -mindepth 1 -maxdepth 1 2>/dev/null | wc -l)
awk -v t=$((after - before)) -v hz="$hz" -v s="$SECONDS_IDLE" -v pss="$pss" -v rss="$rss" \
    -v dir="$DIR" -v n="$entries" 'BEGIN {
    printf "folder:   %s (%d entries)\n", dir, n
    printf "memory:   PSS %.1f MiB, RSS %.1f MiB\n", pss / 1024, rss / 1024
    printf "idle CPU: %.2f%% over %ds (%d ticks)\n", 100 * t / hz / s, s, t
}'
