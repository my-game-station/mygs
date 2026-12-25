#!/bin/sh
# Installs MyGS from the unpacked download for this user, or updates it. Needs no root.
#   ./install.sh               install or update
#   ./install.sh --uninstall   remove MyGS; games, saves and settings stay
set -eu
here=$(dirname "$(readlink -f "$0")")
dest="$HOME/.local/opt/mygs-desktop"
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
entry="$data/applications/app.mygs.desktop.desktop"
icon="$data/icons/hicolor/256x256/apps/app.mygs.desktop.png"

fail() {
	printf '%s\n' "$1" >&2
	exit 1
}

# Links that lead into another install are not ours to replace or remove.
ours() { [ "$(readlink "$1")" = "$dest/bin/mygs-desktop" ]; }

for process in /proc/[0-9]*; do
	case "$(readlink "$process/exe" 2>/dev/null)" in
		"$dest"/*) fail "MyGS is running. Quit it with this command, then start this again: $bin/mygs --tray --quit" ;;
	esac
done

case ${1:-} in
	--uninstall)
		[ -d "$dest" ] || fail 'MyGS is not installed here.'
		for file in "$bin/mygs" "$bin/mygs-desktop"; do
			if ours "$file"; then rm -f "$file"; fi
		done
		# The app makes these: start at login, the host's service and the shortcuts of games.
		for file in "$entry" "$config/autostart/mygs.desktop" "$config/systemd/user/mygs-host.service" \
			"$data/applications"/mygs-play-*.desktop; do
			if [ -f "$file" ] && grep -qF -e "$dest/" "$file"; then
				rm -f "$file"
				[ "$file" != "$entry" ] || rm -f "$icon" "$data/applications/streamscope.desktop"
			fi
		done
		systemctl --user daemon-reload 2>/dev/null || :
		rm -rf "$dest"
		echo 'MyGS is removed. Your games, saves and settings are still there.'
		exit 0
		;;
	'') ;;
	*) fail "Usage: $0 [--uninstall]" ;;
esac

[ "$here" != "$dest" ] || fail 'This is the installed copy. Run install.sh from a new download to update.'
for file in "$bin/mygs" "$bin/mygs-desktop"; do
	if [ -e "$file" ] || [ -L "$file" ]; then
		ours "$file" || fail "Another MyGS is installed: $file. Remove that one first."
	fi
done
"$here/bin/check-system" || fail 'Nothing was installed.'

mkdir -p "$bin" "$data/applications" "$(dirname "$icon")" "$(dirname "$dest")"
# Copied beside the old one first, so a full disk or a stopped copy leaves that one whole.
stage=$(mktemp -d "$dest.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
cp -a "$here/." "$stage/"
rm -rf "$dest"
mv -T "$stage" "$dest"
trap - EXIT HUP INT TERM

ln -sfn "$dest/bin/mygs-desktop" "$bin/mygs"
ln -sfn "$dest/bin/mygs-desktop" "$bin/mygs-desktop"
# A path in Exec is escaped once for its quotes and once more as a value.
exec=$(printf '%s' "$dest/bin/mygs-desktop" | sed 's/\\/\\\\\\\\/g; s/["`$]/\\\\&/g; s/%/%%/g')
{
	grep -v '^Exec=' "$dest/share/app.mygs.desktop.desktop"
	printf 'Exec="%s"\n' "$exec"
} >"$entry"
cp "$dest/share/streamscope.desktop" "$data/applications/"
cp "$dest/icon.png" "$icon"

echo "MyGS is installed. Open it from the menu, or run $bin/mygs"
rule=70-mygs-controllers.rules
if [ ! -e "/etc/udev/rules.d/$rule" ] && [ ! -e "/usr/lib/udev/rules.d/$rule" ]; then
	echo "For all features of controllers, run this once and restart:"
	echo "  sudo install -m644 '$dest/share/$rule' /etc/udev/rules.d/"
fi
echo "To remove MyGS: $dest/install.sh --uninstall"
