#!/usr/bin/env bash
# Measure one MyGS desktop app: start to settled, idle CPU and idle memory.
#
#   tools/measure-desktop.sh --host <myhost|none> [--seconds 60] [--idle 10] [--timeout 60]
#       [--quiet 2] [--settle-percent 2] APP [ARGS...]
#
# The app runs fully isolated from the installed MyGS: its own HOME, XDG directories, runtime
# directory, host profile and D-Bus session (so no single-instance hand-off to the running app,
# no Secret Service, no systemd unit). The host it gets is started here on a loopback bind with
# free ports (no LAN announcement, no clash with the installed host), and stopped afterwards.
#
# Output: one JSON line.
#   start_settled_s  exec until the start of the first --quiet window in which the app's process
#                    tree spends under --settle-percent of one core; with the host already answering
#                    and the bus services warm, that is when the first library screen is drawn.
#                    A proxy, not a photon time.
#   cpu_percent      the tree's CPU over --seconds, after --idle seconds of rest, in % of one core.
#   pss_kib          the summed PSS of every process in the tree at the end (the host excluded).
set -euo pipefail

usage() { sed -n '4,5p' "$0" >&2; exit 2; }
seconds=60 idle=10 timeout=60 settle_percent=2 quiet=2 host=
original=("$@")
while [[ $# -gt 0 ]]; do
    case $1 in
        --host) host=${2:?}; shift 2 ;;
        --seconds) seconds=${2:?}; shift 2 ;;
        --idle) idle=${2:?}; shift 2 ;;
        --timeout) timeout=${2:?}; shift 2 ;;
        --settle-percent) settle_percent=${2:?}; shift 2 ;;
        --quiet) quiet=${2:?}; shift 2 ;;
        --) shift; break ;;
        -*) usage ;;
        *) break ;;
    esac
done
[[ $# -ge 1 && -n $host ]] || usage
app=$1; shift
[[ -x $app ]] || { echo "not executable: $app" >&2; exit 2; }
[[ $host == none || -x $host ]] || { echo "not executable: $host" >&2; exit 2; }

if [[ ${MYGS_MEASURE_INNER:-} != 1 ]]; then
    real_runtime=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
    root=$(mktemp -d /tmp/mygs-measure.XXXXXX)
    # Services the private bus activated (portals, a secret service) outlive it, outside the
    # app's tree; anything still running with this root's runtime dir is ours to stop.
    leftovers() {
        local p
        for p in /proc/[0-9]*; do
            grep -qaF "XDG_RUNTIME_DIR=$root/run" "$p/environ" 2>/dev/null && echo "${p#/proc/}"
        done
        return 0
    }
    finish() {
        local pids
        pids=$(leftovers)
        if [[ -n $pids ]]; then
            kill -TERM $pids 2>/dev/null || true
            sleep 1
            pids=$(leftovers)
            [[ -z $pids ]] || kill -KILL $pids 2>/dev/null || true
            sleep 0.2
        fi
        grep -F " $root/" /proc/mounts | cut -d' ' -f2 | xargs -r -n1 fusermount3 -uz 2>/dev/null || true
        rm -rf "$root"
    }
    trap finish EXIT
    for dir in home config data cache state run profile; do mkdir -m 700 "$root/$dir"; done
    read -r port media_port < <(python3 -c '
import socket
s = [socket.socket() for _ in range(2)]
for x in s: x.bind(("127.0.0.1", 0))
print(*(x.getsockname()[1] for x in s))')
    printf '[host]\nbind=127.0.0.1\nport=%s\nmedia_port=%s\n' \
        "$port" "$media_port" > "$root/profile/streaming.ini"
    chmod 600 "$root/profile/streaming.ini"
    display=()
    # Wayland and Pulse sockets stay reachable by absolute path from the private runtime dir.
    if [[ -n ${WAYLAND_DISPLAY:-} ]]; then
        [[ $WAYLAND_DISPLAY == /* ]] && display+=(WAYLAND_DISPLAY="$WAYLAND_DISPLAY") \
            || display+=(WAYLAND_DISPLAY="$real_runtime/$WAYLAND_DISPLAY")
    fi
    [[ -S $real_runtime/pulse/native ]] && display+=(PULSE_SERVER="unix:$real_runtime/pulse/native")
    status=0
    env -u MYGS_INSTANCE -u DBUS_SESSION_BUS_ADDRESS -u MYGS_HOST_SYSTEMCTL -u MYGS_HOST_NO_AUTOSTART \
        HOME="$root/home" XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" \
        XDG_CACHE_HOME="$root/cache" XDG_STATE_HOME="$root/state" XDG_RUNTIME_DIR="$root/run" \
        MYGS_PROFILE_DIR="$root/profile" MYGS_SYSTEMCTL= TMPDIR=/tmp \
        "${display[@]}" MYGS_MEASURE_INNER=1 MYGS_MEASURE_ROOT="$root" \
        dbus-run-session -- "$0" "${original[@]}" || status=$?
    exit "$status"
fi

root=$MYGS_MEASURE_ROOT
tick=$(getconf CLK_TCK)
now_ns() { date +%s%N; }

# "<process count> <ticks>" for the tree under $1, myhost subtrees left out. Ticks include
# reaped children (cutime, cstime) so a short-lived helper's CPU is not lost when it exits.
tree() {
    # cat, not awk, opens the files: a process exiting mid-read is a fatal read error in awk.
    cat /proc/[0-9]*/stat 2>/dev/null | awk -v root="$1" -v want="${2:-}" '
        {
            rest = $0; sub(/.*\) /, "", rest); n = split(rest, f, " ")
            comm = $0; sub(/^[0-9]+ \(/, "", comm); sub(/\) [^)]*$/, "", comm)
            pid = $1 + 0; parent[pid] = f[2] + 0; name[pid] = comm
            ticks[pid] = f[12] + f[13] + f[14] + f[15]
        }
        END {
            if (root in parent) member[root] = 1
            changed = 1
            while (changed) {
                changed = 0
                for (p in parent) if (!(p in member) && (parent[p] in member) && name[p] != "myhost") {
                    member[p] = 1; changed = 1
                }
            }
            count = 0; sum = 0; list = ""
            for (p in member) { count++; sum += ticks[p]; list = list " " p }
            if (want == "pids") print substr(list, 2); else print count, sum
        }'
}

host_pid= app_pid=
cleanup() {
    if [[ -n $app_pid ]]; then
        local pids; pids=$(tree "$app_pid" pids)
        kill -TERM -- "-$app_pid" $pids 2>/dev/null || true
        for _ in $(seq 50); do
            local left=0; for p in $pids; do [[ -e /proc/$p ]] && left=1; done
            [[ $left == 0 ]] && break; sleep 0.1
        done
        kill -KILL -- "-$app_pid" $pids 2>/dev/null || true
    fi
    if [[ -n $host_pid ]]; then
        kill -INT -- "-$host_pid" 2>/dev/null || true
        for _ in $(seq 100); do [[ -e /proc/$host_pid ]] || break; sleep 0.1; done
        kill -KILL -- "-$host_pid" 2>/dev/null || true
    fi
    wait 2>/dev/null || true
}
trap cleanup EXIT

if [[ $host != none ]]; then
    setsid "$host" host > "$root/host.log" 2>&1 < /dev/null &
    host_pid=$!
    socket=$XDG_RUNTIME_DIR/mygs-host/control.sock  # the isolated home is a fresh install
    if ! python3 - "$socket" <<'EOF'
import socket, sys, time
end = time.monotonic() + 30
while time.monotonic() < end:
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(3); s.connect(sys.argv[1]); s.sendall(b'{"type":"status"}\n')
            if s.recv(1): sys.exit(0)
    except OSError:
        time.sleep(0.2)
sys.exit(1)
EOF
    then
        echo "the measurement host did not answer; its log:" >&2; tail -20 "$root/host.log" >&2; exit 1
    fi
fi

# On a real desktop the portals, accessibility bus and secret service already run; start them on
# the private bus first so the app never waits, idle, on an activation (it would look settled).
for name in org.a11y.Bus org.freedesktop.portal.Desktop org.freedesktop.secrets; do
    timeout 10 gdbus call --session --dest "$name" --object-path / \
        --method org.freedesktop.DBus.Peer.Ping > /dev/null 2>&1 || true
done
timeout 10 gdbus call --session --dest org.freedesktop.portal.Desktop \
    --object-path /org/freedesktop/portal/desktop \
    --method org.freedesktop.portal.Settings.ReadAll '[]' > /dev/null 2>&1 || true
sleep 1

start=$(now_ns)
setsid "$app" "$@" > "$root/app.log" 2>&1 < /dev/null &
app_pid=$!

# Settled: under settle_percent of one core over the last --quiet seconds (0.2 s samples).
limit=$(( tick * settle_percent * quiet / 100 ))
window=$(( quiet * 5 ))
history=() settled=
while :; do
    sleep 0.2
    read -r count ticks < <(tree "$app_pid")
    [[ $count -gt 0 ]] || { echo "the app exited; its log:" >&2; tail -20 "$root/app.log" >&2; exit 1; }
    history+=("$ticks")
    elapsed=$(( $(now_ns) - start ))
    if (( ${#history[@]} > window + 1 )); then
        history=("${history[@]:1}")
        if (( history[window] - history[0] <= limit )); then
            settled=$(( elapsed - quiet * 1000000000 )); break
        fi
    fi
    (( elapsed < timeout * 1000000000 )) || break
done

sleep "$idle"
read -r _ before < <(tree "$app_pid")
sleep "$seconds"
read -r count after < <(tree "$app_pid")
pss=0
for p in $(tree "$app_pid" pids); do
    kib=$(awk '/^Pss:/ { print $2 }' "/proc/$p/smaps_rollup" 2>/dev/null || true)
    pss=$(( pss + ${kib:-0} ))
done
used=$(( after > before ? after - before : 0 ))
awk -v app="$app" -v settled="$settled" -v used="$used" -v tick="$tick" -v seconds="$seconds" \
    -v pss="$pss" -v count="$count" 'BEGIN {
        s = settled == "" ? "null" : sprintf("%.2f", settled / 1e9)
        gsub(/\\/, "\\\\", app); gsub(/"/, "\\\"", app)
        printf "{\"app\":\"%s\",\"start_settled_s\":%s,\"cpu_percent\":%.2f,\"cpu_window_s\":%d,\"pss_kib\":%d,\"processes\":%d}\n",
            app, s, 100 * used / tick / seconds, seconds, pss, count
    }'
