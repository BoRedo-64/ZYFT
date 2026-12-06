#!/bin/bash
# Compares ZYFT's memory and CPU with Nautilus', each in its own headless
# sway session (nothing shows on screen) with a fresh home, opening the same
# generated folder: 150 photos, 150 text files and 20 folders.
#
#   scripts/bench_vs_nautilus.sh [RUNS]     (default 3; prints the medians)
#
# Needs sway, dbus-run-session, ImageMagick (to make the photos), python3
# and nautilus. Uses target/release/zyft.
#
# RAM is PSS (/proc/<pid>/smaps_rollup), shared libraries split fairly
# between the processes using them; Nautilus' thumbnail helpers (glycin)
# are counted with it. "CPU to start" is the CPU time
# used in the first 4 s: starting, listing the folder and making the
# thumbnails. Idle CPU is measured over the 10 s after that.
set -euo pipefail

RUNS=${1:-3}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
ZYFT=$ROOT/target/release/zyft
WORK=$(mktemp -d -t zyft-bench.XXXXXX)
trap 'rm -rf "$WORK"' EXIT

for tool in sway dbus-run-session magick python3 nautilus; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 1; }
done
[[ -x $ZYFT ]] || { echo "build first: cargo build --release" >&2; exit 1; }

echo "Making the test folder..."
mkdir -p "$WORK/folder"
for i in $(seq 1 150); do
    magick -size 640x400 plasma:fractal "$WORK/folder/img_$i.jpg"
    echo "note $i" >"$WORK/folder/note_$i.txt"
done
for i in $(seq 1 20); do mkdir "$WORK/folder/dir_$i"; done

cat >"$WORK/measure.py" <<'PY'
import os, sys, time, subprocess
work, label = sys.argv[1], sys.argv[2]
cmd = sys.argv[3:]
hz = os.sysconf('SC_CLK_TCK')

def pss(pid):
    try:
        with open(f'/proc/{pid}/smaps_rollup') as f:
            return next(int(l.split()[1]) for l in f if l.startswith('Pss:'))
    except (OSError, StopIteration):
        return 0

def cpu(pid):
    try:
        with open(f'/proc/{pid}/stat') as f:
            fields = f.read().rsplit(')', 1)[1].split()
        return int(fields[11]) + int(fields[12])
    except OSError:
        return 0

def helpers():
    # The thumbnail helpers Nautilus starts (glycin, sandboxed in bwrap),
    # found by this session's runtime dir. Other desktop services Nautilus
    # wakes (search indexer, gvfs, dconf) are not counted.
    pids = []
    for p in os.listdir('/proc'):
        if not p.isdigit():
            continue
        try:
            if work.encode() not in open(f'/proc/{p}/environ', 'rb').read():
                continue
            if open(f'/proc/{p}/comm').read().startswith(('glycin', 'bwrap')):
                pids.append(int(p))
        except OSError:
            pass
    return pids

app = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(4)
start = cpu(app.pid)
ram = pss(app.pid) + sum(pss(p) for p in helpers())
time.sleep(10)
idle = (cpu(app.pid) - start) / hz / 10 * 100
print(f'{label}\t{ram / 1024:.1f}\t{start / hz:.2f}\t{idle:.2f}')
app.kill()
PY

# One app in its own headless session with a fresh home.
session() {
    local label=$1; shift
    local run="$WORK/run"
    rm -rf "$run"
    mkdir -p "$run/home" "$run/xdg"
    chmod 700 "$run/xdg"
    HOME=$run/home XDG_RUNTIME_DIR=$run/xdg XDG_CONFIG_HOME=$run/home/.config \
    XDG_CACHE_HOME=$run/home/.cache XDG_DATA_HOME=$run/home/.local/share \
    XDG_STATE_HOME=${XDG_STATE_HOME:-$HOME/.local/state} \
    WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
    dbus-run-session bash -c '
        sway -c /dev/null >/dev/null 2>&1 &
        sleep 1.5
        export WAYLAND_DISPLAY=$(ls "$XDG_RUNTIME_DIR" | grep -m1 "^wayland-[0-9]*$")
        python3 -I "$0" "$@"
        kill %1' "$WORK/measure.py" "$WORK" "$label" "$@" 2>/dev/null |
        grep -P '^\S+\t' >>"$WORK/results.tsv" || true
}

for run in $(seq 1 "$RUNS"); do
    echo "Run $run of $RUNS..."
    session zyft-daemon "$ZYFT" --daemon
    session nautilus-service nautilus --gapplication-service
    session zyft-window "$ZYFT" "$WORK/folder"
    session nautilus-window nautilus "$WORK/folder"
done

python3 -I - "$WORK/results.tsv" <<'PY'
import sys, statistics as st
rows = {}
for line in open(sys.argv[1]):
    label, *vals = line.split('\t')
    rows.setdefault(label, []).append([float(v) for v in vals])
def med(label, i):
    return st.median(r[i] for r in rows[label])
def less(z, n):
    return f'{(1 - z / n) * 100:.0f}% less' if n else '-'
print()
print(f'{"":34}{"ZYFT":>10}{"Nautilus":>10}   ZYFT vs Nautilus')
for what, z, n, i, unit in [
    ('RAM, waiting in the background', 'zyft-daemon', 'nautilus-service', 0, 'MB'),
    ('RAM, with a window open', 'zyft-window', 'nautilus-window', 0, 'MB'),
    ('CPU to start and show the folder', 'zyft-window', 'nautilus-window', 1, 's'),
    ('Idle CPU, background', 'zyft-daemon', 'nautilus-service', 2, '%'),
    ('Idle CPU, window open', 'zyft-window', 'nautilus-window', 2, '%'),
]:
    zv, nv = med(z, i), med(n, i)
    print(f'{what:34}{zv:>8.2f}{unit:>2}{nv:>8.2f}{unit:>2}   {less(zv, nv)}')
PY
