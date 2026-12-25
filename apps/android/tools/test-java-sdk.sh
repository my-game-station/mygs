#!/usr/bin/env bash
set -euo pipefail
project_dir="$(cd -- "$(dirname -- "$0")/.." && pwd)"
sdk_dir="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/.local/share/android-sdk}}"
aar="${1:-$project_dir/receiver/build/outputs/aar/receiver-debug.aar}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
unzip -p "$aar" classes.jar > "$work/classes.jar"
javac --release 17 -cp "$work/classes.jar:$sdk_dir/platforms/android-37/android.jar" -d "$work/classes" "$project_dir/tools/java-sdk-smoke/Smoke.java"
printf '%s\n' 'Java SDK smoke: PASS (compiled against produced AAR)'
