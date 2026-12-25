#!/bin/sh
# Build only upstream's genuine 32-bit steamservice.so host, our bootstrap exports and the Steam shim.
set -eu
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
output_dir=${1:?usage: build-native.sh ABSOLUTE_OUTPUT_NATIVE_DIR}
case "$output_dir" in /*) ;; *) printf '%s\n' 'Output directory must be absolute' >&2; exit 1 ;; esac
mkdir -p "$output_dir"
cc -m64 -shared -fPIC -O2 -Wall -Wextra "$source_dir/native/bootstrap.c" -o "$output_dir/libmygs-steam-bootstrap64.so"
cc -m32 -shared -fPIC -O2 -Wall -Wextra "$source_dir/native/bootstrap.c" -o "$output_dir/libmygs-steam-bootstrap32.so"
c++ -m32 -std=c++20 -O2 -Wall -Wextra "$source_dir/native/steamserviced.cpp" -ldl -pthread -o "$output_dir/steamserviced"
# The Steam shim answers Steam Input; it loads Valve's library from ../../linux64 beside it.
repository=$(CDPATH= cd -- "$source_dir/../../.." && pwd)
cargo build --locked --release -p mygs-steam-shim --manifest-path "$repository/Cargo.toml"
mkdir -p "$output_dir/sdk64"
cp "${CARGO_TARGET_DIR:-$repository/target}/release/libsteamclient.so" "$output_dir/sdk64/steamclient.so"
# Controller glyphs, when the source has them, ship beside the shim.
if [ -d "$source_dir/native/glyphs" ]; then
    mkdir -p "$output_dir/glyphs"
    cp -R "$source_dir/native/glyphs/." "$output_dir/glyphs/"
fi
