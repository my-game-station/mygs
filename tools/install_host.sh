#!/bin/bash
# install_host.sh <myhost> [worker [layer-dir [steam-helper [gamescope-runtime]]]]
# Installs the host pair and the Vulkan layer into ~/.local/opt/mygs/libexec. Rollback
# restores every program as it was. Omitted worker and layer mean the sibling
# worker and game size-report directory from the same build.
# myguardian is always taken from beside <myhost> and installed with it.
# myinputv-guard beside <myhost> is installed with it when present: the host starts it
# for its own DualSense on the raw lane and must run the guard of its own build.
# myclient beside <myhost> is installed with them when present, so a host install never
# leaves an older client; it shares that guard, so it needs myinputv-guard beside it too.
# <mygs-steam-helper> (optional) replaces the Steam helper the host runs: the path in the
# unit's MYGS_STEAM_HELPER_BINARY, else ~/.local/opt/mygs/libexec/mygs-steam-helper.
# The host and helper speak one protocol: install them together when either changed.
# Verified APKs from this checkout are published when present. Set MYGS_ANDROID_UPDATE_BUILD=debug
# to publish debug builds.
# The host runs as the user service mygs-host.service (or detached when there is no user
# manager) and outlives the app: this exits the tray (--tray --quit), then stops the host
# through its control socket and the unit; `mygs --start-minimized` starts both again.
set -euo pipefail
umask 077

fail() { echo "$*" >&2; exit 1; }
[[ $# -ge 1 && $# -le 5 ]] || fail "Usage: $0 <myhost> [worker [layer-dir [steam-helper [gamescope-runtime]]]]"
# Startup-only tuning must not redirect the wrapper or the readiness socket.
host_env=()
read -r -a host_env <<< "${HOST_ENV:-}"
for assignment in "${host_env[@]}"; do
	[[ $assignment =~ ^[a-zA-Z_][a-zA-Z_0-9]*= ]] || fail "HOST_ENV requires KEY=value assignments"
	case ${assignment%%=*} in
		HOME|PATH|USER|LOGNAME|UID|EUID|XDG_*|MYGS_PROFILE_DIR|DBUS_SESSION_BUS_ADDRESS|TMPDIR)
			fail "HOST_ENV cannot override ${assignment%%=*}; set paths and identity in the environment for the whole installer (TMPDIR is fixed to /tmp)" ;;
	esac
done
LIBEXEC="$HOME/.local/opt/mygs/libexec"
APP="$HOME/.local/bin/mygs"
MYNAV=mynav.exe
NAMES=(myhost capture-station myguardian myinputv-guard myclient)
HOST=$1
BUILD=$(dirname -- "$HOST")
WORKER=${2:-$BUILD/capture-station}
LAYER=${3:-$BUILD/vulkan-layer}
GUARDIAN=$BUILD/myguardian
HID_GUARD=$BUILD/myinputv-guard
[[ -e "$HID_GUARD" ]] || HID_GUARD=
CLIENT=$BUILD/myclient
[[ -e "$CLIENT" ]] || CLIENT=
[[ -z $CLIENT || -n $HID_GUARD ]] || fail "myclient needs the myinputv-guard of its build beside it: $CLIENT"
STEAM_HELPER=${4:-}
runtime_args=()
[[ -z ${5:-} ]] || runtime_args=(--gamescope-runtime "$5")
bundle_tool="$(dirname -- "$0")/../apps/desktop/tools/streaming_bundle.py"
[[ -d "$LAYER" && ! -L "$LAYER" ]] || fail "Invalid vulkan-layer directory: $LAYER"
# Only built programs: a script or text file in their place is a mistake.
is_elf() { [[ $(head -c 4 -- "$1" 2>/dev/null | od -An -tx1 | tr -d ' \n') == 7f454c46 ]]; }
for source in "$HOST" "$WORKER" "$GUARDIAN" ${HID_GUARD:+"$HID_GUARD"} ${CLIENT:+"$CLIENT"}; do
	[[ -f "$source" && -r "$source" && -x "$source" ]] || fail "Invalid executable source: $source"
	is_elf "$source" || fail "Not an ELF executable: $source"
done
[[ -x "$APP" ]] || fail "Desktop app is unavailable: $APP"
for path in "$LIBEXEC/myhost" "$LIBEXEC/capture-station"; do
	[[ -f "$path" && ! -L "$path" ]] || fail "Installed pair is missing or symlinked: $path"
done
for command in timeout socat sha256sum realpath flock setsid nohup; do
	command -v "$command" >/dev/null || fail "Required command is unavailable: $command"
done
HOST_UNIT=mygs-host.service
PROFILE=$(realpath -ms -- "${MYGS_PROFILE_DIR:-$HOME/.config/mygs-host}")
HASH=$(printf '%s' "$PROFILE" | sha256sum)
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
SOCK="$XDG_RUNTIME_DIR/mygs-${HASH:0:12}/management.sock"
CONTROL="$XDG_RUNTIME_DIR/mygs-host/control.sock"
UNIT_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/$HOST_UNIT"
HELPER_DEST=
if [[ -n $STEAM_HELPER ]]; then
	[[ -f "$STEAM_HELPER" && -r "$STEAM_HELPER" && -x "$STEAM_HELPER" ]] || fail "Invalid executable source: $STEAM_HELPER"
	is_elf "$STEAM_HELPER" || fail "Not an ELF executable: $STEAM_HELPER"
	# The installed host finds its helper through the unit's environment.
	if [[ -f $UNIT_FILE ]]; then
		HELPER_DEST=$(sed -n 's/^Environment="\{0,1\}MYGS_STEAM_HELPER_BINARY=\([^"]*\)"\{0,1\}$/\1/p' "$UNIT_FILE" | tail -n 1)
	fi
	HELPER_DEST=${HELPER_DEST:-$HOME/.local/opt/mygs/libexec/mygs-steam-helper}
	[[ $HELPER_DEST == /* ]] || fail "Steam helper destination must be absolute: $HELPER_DEST"
	[[ -d $(dirname -- "$HELPER_DEST") ]] || fail "Steam helper directory is missing: $(dirname -- "$HELPER_DEST")"
	[[ ! -L "$HELPER_DEST" ]] || fail "Installed Steam helper is a symlink: $HELPER_DEST"
fi
# Serialize this installer and stage both files on the destination filesystem.
exec 9>"$LIBEXEC/.mygs-install.lock"
flock -n 9 || fail "Another host installation is in progress"
# Stopping the host ends its game; never close a game someone is playing. Prints why the host
# must keep running, or nothing.
stop_refusal() {
	local reply code=0 game='"running_game_id" *: *"[^"]+"|"(local|stream)_game_running" *: *true'
	# socat leaves 0.5 s after its input ends unless -t says otherwise.
	reply=$(printf '{"type":"status"}\n' | timeout -k 1 5 socat -t 4 - UNIX-CONNECT:"$CONTROL" 2>/dev/null) || true
	if [[ $reply =~ $game ]]; then
		echo "A game is running; finish it before installing"
	elif [[ $reply != *'"running_game_id"'* ]]; then
		# Exit code 1 is a refused connection: no host is running.
		timeout -k 1 2 socat -u - UNIX-CONNECT:"$CONTROL" </dev/null 2>/dev/null || code=$?
		((code == 1)) || echo "The host gives no status, so a game may be running; not installing"
	fi
}
refusal=$(stop_refusal)
[[ -z $refusal ]] || fail "$refusal"
BACKUP=$(mktemp -d "$LIBEXEC/.mygs-backup.XXXXXXXX")
STAGE="$BACKUP/stage"
mkdir "$STAGE"
stopped=false
changed=false
started=false

start_host() {
	# HOST_ENV retains its historical whitespace-separated KEY=value syntax.
	(cd /
	 # An SSH shell has no graphical session; the app and the myclient it spawns need the desktop's.
	 if [[ -z ${WAYLAND_DISPLAY:-}${DISPLAY:-} ]] && command -v systemctl >/dev/null; then
		set -a
		# eval undoes the $'...' quoting systemctl uses for special characters; only these keys pass.
		eval "$(systemctl --user show-environment 2>/dev/null | grep -E '^(WAYLAND_DISPLAY|DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|DBUS_SESSION_BUS_ADDRESS|XAUTHORITY)=')" || true
		set +a
	 fi
	 setsid nohup env TMPDIR=/tmp "${host_env[@]}" "$APP" --start-minimized 9>&- >/dev/null 2>&1 &)
	for ((i=0; i<30; i++)); do
		if printf '{"op":"status"}\n' | timeout -k 1 2 socat - UNIX-CONNECT:"$SOCK" 2>/dev/null | grep -q '"state":"ready"'; then
			return 0
		fi
		sleep 1
	done
	return 1
}

control() {
	printf '{"type":"%s"}\n' "$1" | timeout -k 1 "$2" socat - UNIX-CONNECT:"$CONTROL" >/dev/null 2>&1
}

stop_host() {
	timeout -k 5 60 "$APP" --tray --quit || return 1
	if control status 2; then
		control shutdown 30 || return 1
		local i
		for ((i=0; i<110; i++)); do
			control status 2 || break
			sleep 1
		done
		! control status 2 || return 1
	fi
	# A stopped unit never restarts; skipped without a user manager.
	if [[ -f $UNIT_FILE ]] && command -v systemctl >/dev/null && systemctl --user show-environment >/dev/null 2>&1; then
		systemctl --user stop "$HOST_UNIT" >/dev/null 2>&1 || true
	fi
}

# Replace a staged directory on the destination filesystem.
swap_bundle() {
    local source=$1 dest="$LIBEXEC/$2" old="$STAGE/$2.old"
    if [[ -e $dest ]]; then mv -- "$dest" "$old" || return 1; fi
    if ! mv -- "$source" "$dest"; then
        [[ ! -e $old ]] || mv -- "$old" "$dest"
        return 1
    fi
    rm -rf -- "$old"
}

finish() {
	local status=$?
	trap - EXIT HUP INT TERM
	if ((status != 0)) && $stopped; then
		# Never restore binaries under a newly launched host that cannot stop.
		if $started && ! stop_host; then
			echo "Cannot confirm shutdown for rollback. Paired backup: $BACKUP" >&2
			exit "$status"
		fi
		if $changed; then
			if [[ -n $HELPER_DEST ]]; then
				if [[ -f "$BACKUP/mygs-steam-helper" ]]; then
					if ! cp -p -- "$BACKUP/mygs-steam-helper" "$HELPER_DEST.mygs-restore" ||
					   ! mv -f -- "$HELPER_DEST.mygs-restore" "$HELPER_DEST"; then
						echo "Steam helper rollback failed; host remains stopped. Paired backup: $BACKUP" >&2
						exit "$status"
					fi
				else
					rm -f -- "$HELPER_DEST"
				fi
			fi
			# Preserve the backup; restore via temporary files and atomic renames. Every name
			# ends as it was: backed-up files return, new ones go.
			for name in "${NAMES[@]}" "$MYNAV"; do
				[[ -f "$BACKUP/$name" ]] || { rm -f -- "$LIBEXEC/$name"; continue; }
				if ! cp -p -- "$BACKUP/$name" "$STAGE/restore-$name" ||
				   ! mv -f -- "$STAGE/restore-$name" "$LIBEXEC/$name"; then
					echo "Rollback failed; host remains stopped. Paired backup: $BACKUP" >&2
					exit "$status"
				fi
			done
            for name in "${bundles[@]}"; do
                if [[ -d "$BACKUP/$name" ]]; then
                    if ! cp -a -- "$BACKUP/$name" "$STAGE/restore-$name" || ! swap_bundle "$STAGE/restore-$name" "$name"; then
                        echo "Bundle rollback failed for $name; host remains stopped. Paired backup: $BACKUP" >&2
                        exit "$status"
                    fi
                else
                    rm -rf -- "$LIBEXEC/$name"
                fi
            done
		fi
		if ! start_host; then echo "Previous pair restored, but host is not ready. Backup: $BACKUP" >&2; fi
	fi
	rm -rf -- "$STAGE"
	[[ -z $HELPER_DEST ]] || rm -f -- "$HELPER_DEST.mygs-stage" "$HELPER_DEST.mygs-restore"
	exit "$status"
}
trap finish EXIT
trap 'exit 1' HUP INT TERM
for name in "${NAMES[@]}" "$MYNAV"; do
	[[ ! -f "$LIBEXEC/$name" ]] || cp -p -- "$LIBEXEC/$name" "$BACKUP/$name"
done
python3 "$bundle_tool" "$HOST" "$LAYER" "$STAGE" "${runtime_args[@]}"
bundles=(vulkan-layer)
[[ ! -d "$STAGE/gamescope-pts" ]] || bundles+=(gamescope-pts)
for name in "${bundles[@]}"; do
    [[ ! -L "$LIBEXEC/$name" ]] || fail "Installed streaming bundle is a symlink: $name"
    [[ ! -d "$LIBEXEC/$name" ]] || cp -a -- "$LIBEXEC/$name" "$BACKUP/$name"
done
if [[ -f "$BUILD/$MYNAV" ]]; then
    cp -p -- "$BUILD/$MYNAV" "$STAGE/$MYNAV"
fi
cp -p -- "$HOST" "$STAGE/myhost"
cp -p -- "$WORKER" "$STAGE/capture-station"
cp -p -- "$GUARDIAN" "$STAGE/myguardian"
[[ -z $HID_GUARD ]] || cp -p -- "$HID_GUARD" "$STAGE/myinputv-guard"
[[ -z $CLIENT ]] || cp -p -- "$CLIENT" "$STAGE/myclient"
if [[ -n $HELPER_DEST ]]; then
	[[ ! -f "$HELPER_DEST" ]] || cp -p -- "$HELPER_DEST" "$BACKUP/mygs-steam-helper"
	# Staged beside its destination so the final rename stays on one filesystem.
	cp -p -- "$STEAM_HELPER" "$HELPER_DEST.mygs-stage"
fi
# Staging takes a while; a game may have started since the first check.
refusal=$(stop_refusal)
if [[ -n $refusal ]]; then
	rm -rf -- "$BACKUP"
	fail "$refusal"
fi
echo "Paired backup: $BACKUP"
if ! stop_host; then
	fail "MyGS did not confirm shutdown; not replacing binaries"
fi
stopped=true
# Refuse to replace an installed host launched outside the desktop app.
for executable in /proc/[0-9]*/exe; do
	running=$(readlink "$executable" 2>/dev/null || true)
	if [[ $running == "$LIBEXEC/myhost" ]]; then
		stopped=false
		fail "An installed host is still running; stop its owner before installing"
	fi
done
changed=true
mv -f -- "$STAGE/myhost" "$LIBEXEC/myhost"
mv -f -- "$STAGE/capture-station" "$LIBEXEC/capture-station"
[[ ! -f "$STAGE/$MYNAV" ]] || mv -f -- "$STAGE/$MYNAV" "$LIBEXEC/$MYNAV"
mv -f -- "$STAGE/myguardian" "$LIBEXEC/myguardian"
[[ -z $HID_GUARD ]] || mv -f -- "$STAGE/myinputv-guard" "$LIBEXEC/myinputv-guard"
[[ -z $CLIENT ]] || mv -f -- "$STAGE/myclient" "$LIBEXEC/myclient"
[[ -z $HELPER_DEST ]] || mv -f -- "$HELPER_DEST.mygs-stage" "$HELPER_DEST"
for name in "${bundles[@]}"; do swap_bundle "$STAGE/$name" "$name"; done
started=true
start_host || fail "New host did not become ready; restoring previous pair"
stopped=false  # install committed; an interrupted optional publish must not roll back
[[ ! -d "$LIBEXEC/gamescope-pts" ]] || python3 "$bundle_tool" --desktop-entry || echo "Host is ready; the Streamscope desktop entry could not be written" >&2
if ! python3 "$(dirname -- "$0")/client_updates.py" --if-present --build-type "${MYGS_ANDROID_UPDATE_BUILD:-release}"; then
    echo "Host is ready; Android updates could not be published" >&2
fi
# Keep the two newest backups; older ones only fill the disk. Best effort: the install is committed.
ls -dt -- "$LIBEXEC"/.mygs-backup.* | tail -n +3 | while IFS= read -r old; do
	if [[ $old != "$BACKUP" && ! -L $old ]]; then rm -rf -- "$old" || echo "Could not remove old backup $old" >&2; fi
done
echo "host ready"
