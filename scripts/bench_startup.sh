#!/usr/bin/env bash
# Startup benchmark: ZYFT vs Nautilus, cold and warm, on Hyprland.
#
# Every launch is timed the same way for both apps: from spawning the
# process until Hyprland reports the window opened (`openwindow` event on
# the compositor's event socket, sent when the window first maps with
# content). For ZYFT the internal `startup_ms` log (process start to first
# frame drawn) is shown as well.
#
#   cold: no instance running; each run starts a new process, then kills it.
#   warm: a resident instance is running (`zyft --daemon`,
#         `nautilus --gapplication-service`); each run asks it for a window,
#         then closes that window.
#
# Usage: scripts/bench_startup.sh [-n RUNS] [-b ZYFT_BINARY] [-d DIR] [--no-nautilus]
#   Defaults: 10 runs, target/release/zyft, $HOME.
#   Set GSK_RENDERER to compare renderers (ngl, gl, vulkan, cairo).
#
# Windows will open and close on the current workspace while it runs.
set -euo pipefail

RUNS=10
BIN="$(dirname "$0")/../target/release/zyft"
DIR="$HOME"
NAUTILUS=1
while [ $# -gt 0 ]; do
    case "$1" in
        -n) RUNS="$2"; shift 2 ;;
        -b) BIN="$2"; shift 2 ;;
        -d) DIR="$2"; shift 2 ;;
        --no-nautilus) NAUTILUS=0; shift ;;
        -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 1 ;;
    esac
done

[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] || { echo "Needs Hyprland" >&2; exit 1; }
[ -x "$BIN" ] || { echo "No binary at $BIN (run: cargo build --release)" >&2; exit 1; }
BIN="$(realpath "$BIN")"
if pgrep -x zyft >/dev/null; then
    echo "zyft is running; quit it first (pkill -x zyft) so cold starts are cold." >&2
    exit 1
fi
if [ "$NAUTILUS" = 1 ] && ! command -v nautilus >/dev/null; then
    echo "nautilus not installed; comparing ZYFT only." >&2
    NAUTILUS=0
fi
if [ "$NAUTILUS" = 1 ] && pgrep -x nautilus >/dev/null; then
    echo "nautilus is running; quit it first (nautilus -q)." >&2
    exit 1
fi

exec python3 - "$RUNS" "$BIN" "$DIR" "$NAUTILUS" <<'PY'
import json, os, re, select, socket, statistics, subprocess, sys, time

runs, binary, folder, with_nautilus = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4] == "1"
sock_path = os.path.join(os.environ["XDG_RUNTIME_DIR"], "hypr",
                         os.environ["HYPRLAND_INSTANCE_SIGNATURE"], ".socket2.sock")
events = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
events.connect(sock_path)
buffer = b""

def next_event(timeout):
    """Next (name, data) from the event socket, or None on timeout."""
    global buffer
    deadline = time.monotonic() + timeout
    while b"\n" not in buffer:
        left = deadline - time.monotonic()
        if left <= 0 or not select.select([events], [], [], left)[0]:
            return None
        chunk = events.recv(65536)
        if not chunk:
            return None
        buffer += chunk
    line, buffer = buffer.split(b"\n", 1)
    name, _, data = line.decode(errors="replace").partition(">>")
    return name, data

def drain():
    while next_event(0.05):
        pass

def wait_open(wm_class, timeout=10):
    """Waits for a window of wm_class; returns (time, address) or None."""
    deadline = time.monotonic() + timeout
    while (left := deadline - time.monotonic()) > 0:
        ev = next_event(left)
        if ev is None:
            return None
        name, data = ev
        if name == "openwindow":
            addr, _ws, cls, _title = data.split(",", 3)
            if cls == wm_class:
                return time.monotonic(), "0x" + addr
    return None

def wait_close(addr, timeout=5):
    deadline = time.monotonic() + timeout
    while (left := deadline - time.monotonic()) > 0:
        ev = next_event(left)
        if ev and ev[0] == "closewindow" and "0x" + ev[1] == addr:
            return

def close_window(addr):
    subprocess.run(["hyprctl", "dispatch", f'hl.dsp.window.close({{window = "address:{addr}"}})'],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    wait_close(addr)

def stop(proc):
    proc.terminate()
    try:
        proc.wait(5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()

def wait_name_free(name):
    for _ in range(50):
        if subprocess.run(["busctl", "--user", "status", name], stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL).returncode != 0:
            return
        time.sleep(0.1)

STARTUP_RE = re.compile(r"startup_ms\S*=\S*?([0-9.]+)")
def startup_ms_from(text):
    return [float(m) for m in STARTUP_RE.findall(re.sub(r"\x1b\[[0-9;]*m", "", text))]

def median(values):
    return f"{statistics.median(values):7.1f} ms" if values else "      n/a"

env = dict(os.environ, RUST_LOG="zyft=info")
results = {}

def bench_cold(label, cmd, wm_class, bus_name, log=False):
    times, internal = [], []
    for i in range(runs):
        wait_name_free(bus_name)
        drain()
        t0 = time.monotonic()
        # tracing logs go to stdout.
        proc = subprocess.Popen(cmd, env=env, stderr=subprocess.DEVNULL,
                                stdout=subprocess.PIPE if log else subprocess.DEVNULL)
        opened = wait_open(wm_class)
        if opened:
            times.append((opened[0] - t0) * 1000)
        time.sleep(0.3)  # let the first-frame log line be written
        stop(proc)
        if log and proc.stdout:
            internal += startup_ms_from(proc.stdout.read().decode(errors="replace"))
        if not opened:
            print(f"  {label} cold run {i + 1}: no window", file=sys.stderr)
        time.sleep(0.3)
    results[(label, "cold")] = (times, internal)

def bench_warm(label, daemon_cmd, client_cmd, wm_class, bus_name, log=False):
    wait_name_free(bus_name)
    log_path = f"/tmp/zyft-bench-{os.getpid()}.log"
    with open(log_path, "w") as log_file:
        daemon = subprocess.Popen(daemon_cmd, env=env, stderr=subprocess.DEVNULL,
                                  stdout=log_file if log else subprocess.DEVNULL)
    time.sleep(2)  # let the resident instance settle
    times = []
    for i in range(runs):
        drain()
        t0 = time.monotonic()
        subprocess.Popen(client_cmd, env=env, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL)
        opened = wait_open(wm_class)
        if opened:
            times.append((opened[0] - t0) * 1000)
            time.sleep(0.3)
            close_window(opened[1])
        else:
            print(f"  {label} warm run {i + 1}: no window", file=sys.stderr)
        time.sleep(0.3)
    stop(daemon)
    internal = []
    if log:
        with open(log_path) as f:
            internal = startup_ms_from(f.read())
    os.unlink(log_path)
    results[(label, "warm")] = (times, internal)

renderer = os.environ.get("GSK_RENDERER", "default")
print(f"{runs} runs each, folder {folder}, GSK_RENDERER={renderer}", flush=True)
bench_cold("zyft", [binary, folder], "dev.zyft.Zyft", "dev.zyft.Zyft", log=True)
bench_warm("zyft", [binary, "--daemon"], [binary, folder], "dev.zyft.Zyft", "dev.zyft.Zyft", log=True)
if with_nautilus:
    nautilus = ["nautilus", "--new-window", folder]
    bench_cold("nautilus", nautilus, "org.gnome.Nautilus", "org.gnome.Nautilus")
    bench_warm("nautilus", ["nautilus", "--gapplication-service"], nautilus,
               "org.gnome.Nautilus", "org.gnome.Nautilus")

print()
print(f"{'app':10} {'start':5} {'window mapped (median)':>24} {'startup_ms log (median)':>25}  runs")
for (label, kind), (times, internal) in results.items():
    print(f"{label:10} {kind:5} {median(times):>24} {median(internal):>25}  {len(times)}/{runs}")
PY
