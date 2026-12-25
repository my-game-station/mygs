# Building MyGS

MyGS builds on Linux (x86-64). It is developed on Fedora and Arch.

## What you need

- Stable Rust, a C compiler, libclang, `pkg-config`, Python 3.12 or newer, Git and `curl`.
- Development files of GStreamer (with the plugins base and bad), SDL3, libei, libudev, PulseAudio, xkbcommon, Wayland, GTK 3 and
  WebKitGTK 4.1.

Fedora:

```sh
sudo dnf install gcc gcc-c++ clang-devel cmake pkgconf-pkg-config python3 git curl \
  gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-bad-free-devel \
  SDL3-devel libei-devel systemd-devel pulseaudio-libs-devel libxkbcommon-devel wayland-devel \
  gtk3-devel webkit2gtk4.1-devel xz-devel
```

Optional: 32-bit glibc for `gcc -m32`, for the size reporter of 32-bit games; NVIDIA's CUDA headers (`CUDA_PATH`) for
its encoder.

## Desktop app and host

```sh
cargo build --release                                              # host, store sources, platform
cargo build --release --manifest-path apps/sign-in/Cargo.toml --target-dir target
cargo build --release --manifest-path apps/desktop-native/Cargo.toml --target-dir target
```

`target/release/mygs` is the app. It needs `mygs-sign-in` and the host programs beside it. The desktop app has its own
Cargo workspace, so its graphics libraries stay out of the host's lock file.

## Tests

```sh
cargo test --workspace --no-fail-fast
cargo test --manifest-path apps/desktop-native/Cargo.toml
cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings
python3 -m unittest discover -s tools -p 'test_*.py'
python3 -m unittest discover -s apps/desktop/tools -p 'test_*.py'
cd stores/steam/helper && bun install --frozen-lockfile && bun test && bun run check
```

No test needs a store account, a game or a running host. Tests marked `#[ignore]` name the hardware they need. Keep
`TMPDIR` short (`/tmp` is fine): the host refuses a long one, because socket paths have a limit.

## Android

See [the Android apps](../apps/android/README.md).

## MyNav

MyNav's helper runs inside a Windows game's setup and is cross-built with a pinned LLVM-MinGW:

```sh
rustup target add x86_64-pc-windows-gnullvm
export PATH="$(python3 dependencies/llvm-mingw/fetch.py):$PATH"
cargo build --release --locked -p mss-mynav --target x86_64-pc-windows-gnullvm
```

## Streamscope and the store tools

```sh
python3 dependencies/gamescope-pts/build.py --output local/runtime/streamscope   # needs what gamescope needs
cd apps/desktop/tools
python3 package_epic.py && python3 package_tool.py gogdl && python3 package_tool.py nile
python3 package_steam.py          # needs Bun
python3 package_steam_core.py     # fetches the pinned .NET SDK
```

The results go to `local/`, which git ignores.

## Packages

```sh
tools/release.py --build --gamescope-runtime local/runtime/streamscope
```

This builds the RPM, the deb, the Arch package, the AppImage, the tar and the Android apps into `local/dist/`. It needs Docker for
the package tools.

`packaging/check-system` travels in all of them. The AppImage and the tar's `install.sh` run it to name missing system
packages. It compares the system with what the RPM, the deb and the Arch package ask for, so a new dependency goes into
`packaging/mygs-desktop.spec`, `packaging/PKGBUILD` and `DEB_DEPENDS` in `tools/release.py`, and nowhere else.

The `aur/` folder beside the packages holds the AUR package `mygs-bin`: `PKGBUILD`, `.SRCINFO` and `mygs-bin.install`. It
downloads the Arch package of the GitHub release and checks its SHA-256, so publish the release first. To try it, run
`makepkg -si` in a copy of that folder.
