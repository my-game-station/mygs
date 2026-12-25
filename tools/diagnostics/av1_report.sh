#!/usr/bin/env bash
# av1_report.sh [minutes]: one file with what an AV1 or VA-API hardware test needs from this
# machine. Read-only: it lists GPUs, encoder elements, the host's encoder probe and the host's
# video lines from the last [minutes] (default 30). Nothing is installed, started or sent.
# Run it on the host right after a test stream and attach the printed file to the report.
set -u
minutes=${1:-30}
[[ $minutes =~ ^[0-9]+$ ]] || { echo "Usage: $0 [minutes]" >&2; exit 2; }
out="${TMPDIR:-/tmp}/mygs-av1-report-$(date +%Y%m%d-%H%M%S).txt"
default=$HOME/.config/mygs-host unit=mygs-host.service
[[ ! -e $default && -e $HOME/.config/kytyps5/streaming ]] && default=$HOME/.config/kytyps5/streaming unit=mygs-host.service
profile="${MYGS_PROFILE_DIR:-${MYGS_PROFILE_DIR:-$default}}"
section() { printf '\n== %s ==\n' "$1"; }
run() { command -v "$1" >/dev/null 2>&1 && timeout 20 "$@" 2>&1 || echo "($1 not available)"; }
{
	section "system"
	uname -sr
	section "GPUs"
	run lspci -nn | grep -Ei 'vga|3d|display' || true
	run nvidia-smi --query-gpu=name,driver_version --format=csv,noheader
	section "VA-API (vainfo)"
	run vainfo | grep -Ei 'driver|VAProfile(H264|HEVC|AV1).*EncSlice|VAProfileAV1.*VLD' || true
	section "GStreamer encoder elements"
	for element in nvh264enc nvh265enc nvav1enc qsvh264enc qsvh265enc qsvav1enc; do
		if timeout 10 gst-inspect-1.0 --exists "$element" 2>/dev/null; then echo "$element yes"; else echo "$element no"; fi
	done
	run gst-inspect-1.0 va | grep -Ei 'enc' || true
	section "FFmpeg hardware AV1 encoders"
	run ffmpeg -hide_banner -encoders | grep -Ei 'av1_(nvenc|vaapi|qsv|amf)|hevc_vaapi|h264_vaapi' || true
	section "host encoder probe ($profile/encoder-capabilities.json)"
	cat "$profile/encoder-capabilities.json" 2>/dev/null || echo "(no probe result yet: start the host and wait 90 s)"
	section "host video lines, last $minutes minutes"
	if command -v journalctl >/dev/null 2>&1; then
		journalctl --user -u "$unit" --since "-${minutes}min" --no-pager -o cat 2>/dev/null |
			grep -Ei 'video|codec|encoder|capture|keyframe|recovery|av1|hevc|h264' | tail -n 2000
	else
		echo "(journalctl not available: copy the host's video lines by hand)"
	fi
} >"$out"
echo "$out"
