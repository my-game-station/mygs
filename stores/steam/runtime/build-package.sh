#!/bin/sh
# Build a self-contained helper bundle. Valve's separately provisioned files are excluded.
set -eu
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
output_dir=${1:?usage: build-package.sh ABSOLUTE_EMPTY_OUTPUT_DIR}
dotnet_command=${DOTNET:-dotnet}
case "$output_dir" in /*) ;; *) printf '%s\n' 'Output directory must be absolute' >&2; exit 1 ;; esac
if [ -d "$output_dir" ] && [ -n "$(ls -A "$output_dir")" ]; then
    printf '%s\n' 'Use a new or empty output directory to prevent stale binaries.' >&2
    exit 1
fi
cd "$source_dir"
sdk_version=$("$dotnet_command" --version)
case "$sdk_version" in
    10.*) ;;
    *) printf 'This package requires a .NET 10 SDK, found %s.\n' "$sdk_version" >&2; exit 1 ;;
esac
export DOTNET_CLI_TELEMETRY_OPTOUT=1
"$dotnet_command" publish MygsSteamRuntime.csproj -c Release --self-contained true \
    -p:RestoreLockedMode=true -o "$output_dir" --nologo
sh "$source_dir/build-native.sh" "$output_dir/native"
python3 "$source_dir/package-notices.py" "$source_dir" "$output_dir" "$dotnet_command"
