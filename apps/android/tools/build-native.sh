#!/usr/bin/env bash
set -euo pipefail
project_dir="$(cd -- "$(dirname -- "$0")/.." && pwd)"
repo_dir="$(cd -- "$project_dir/../.." && pwd)"
sdk_dir="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/.local/share/android-sdk}}"
ndk_dir="${ANDROID_NDK_HOME:-$sdk_dir/ndk/29.0.14206865}"
toolchain_dir="$ndk_dir/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [[ ! -x "$toolchain_dir/aarch64-linux-android26-clang" ]]; then
  printf '%s\n' 'Android NDK29 compiler missing; set ANDROID_NDK_HOME.' >&2
  exit 1
fi
export ANDROID_NDK_HOME="$ndk_dir"
export ANDROID_PLATFORM=android-26
export ANDROID_STL=c++_static
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$toolchain_dir/aarch64-linux-android26-clang"
export CC_aarch64_linux_android="$toolchain_dir/aarch64-linux-android26-clang"
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="$toolchain_dir/armv7a-linux-androideabi26-clang"
export CC_armv7_linux_androideabi="$toolchain_dir/armv7a-linux-androideabi26-clang"
abis="arm64-v8a,armeabi-v7a"
output_dir="$project_dir/receiver/build/generated/mygs-jni"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --emulator) abis="arm64-v8a,armeabi-v7a,x86_64"; shift ;;
    --abis) abis="$2"; shift 2 ;;
    --output) output_dir="$2"; shift 2 ;;
    *) printf '%s\n' 'usage: build-native.sh [--emulator] [--abis comma-list] [--output directory]' >&2; exit 1 ;;
  esac
done
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$toolchain_dir/x86_64-linux-android26-clang"
export CC_x86_64_linux_android="$toolchain_dir/x86_64-linux-android26-clang"
IFS=',' read -ra requested <<< "$abis"
for abi in "${requested[@]}"; do
  case "$abi" in
    arm64-v8a) target=aarch64-linux-android ;;
    armeabi-v7a) target=armv7-linux-androideabi ;;
    x86_64) target=x86_64-linux-android ;;
    *) printf 'Unsupported MyGS ABI: %s\n' "$abi" >&2; exit 1 ;;
  esac
  cargo build --manifest-path "$repo_dir/Cargo.toml" -p mygs-android --target "$target" --release
  mkdir -p "$output_dir/$abi"
  cp "$repo_dir/target/$target/release/libmygs_android.so" "$output_dir/$abi/"
done
