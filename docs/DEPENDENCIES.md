# Dependencies

What MyGS builds with, what its packages contain, and what it uses from the system or downloads. New MyGS code is MIT;
everything here keeps its own licence. Which part of the repository has which licence is in [LICENSES.md](../LICENSES.md).

The lock files pin every library: `Cargo.lock`, `apps/desktop-native/Cargo.lock`, `stores/steam/helper/bun.lock` and
`stores/steam/runtime/packages.lock.json`. `cargo tree` lists them. `tools/collect_notices.py` collects the licence texts of all
Rust packages, and a release carries them. A new dependency needs a reason and a line here.

## Rust libraries used directly

| Library | Licence | For |
| --- | --- | --- |
| `quinn`, `rustls`, `ring`, `rcgen` | MIT or Apache-2.0; `ring` Apache-2.0 and ISC | Encrypted connections between devices, signatures of extension lists |
| `tokio`, `serde`, `serde_json`, `anyhow` | MIT or Apache-2.0 | Runtime and data |
| `gstreamer` and its crates | MIT or Apache-2.0 | Capture, encoding and decoding |
| `opusic-sys` (Opus) | BSD | Sound over the network |
| `reed-solomon-simd` | MIT and BSD-3-Clause | Error correction of video |
| `sdl3` | MIT, SDL3 itself zlib | Controllers and the stream window on Linux |
| `evdev`, `nix` | MIT, Apache-2.0 | Input devices |
| `mdns-sd`, `if-addrs` | Apache-2.0, MIT, BSD-3-Clause | Finding devices |
| `image` | MIT or Apache-2.0 | Covers, with only the PNG, JPEG and WebP decoders |
| `zip`, `tar`, `flate2`, `xz2`, `zstd` | MIT, Apache-2.0, BSD-3-Clause | Archives of games, tools and extensions |
| `backhand` | MIT or Apache-2.0 | Reading an AppImage without running it. It ships no licence text, so builds carry `platform/extension/LICENSE-backhand` |
| `libloading` | ISC | SDL3 for MyNav, when it is there |
| `windows`, `windows-core` | MIT or Apache-2.0 | MyNav's helper inside Windows games |
| `iced`, `wgpu`, `winit`, `cosmic-text`, `resvg` | MIT, Apache-2.0 | The desktop app. It has its own lock file, so none of these reach the host |
| `ksni`, `zbus` | Unlicense, MIT | Tray and D-Bus |
| `accesskit`, `accesskit_unix` | MIT or Apache-2.0 | Screen readers |
| `x11rb`, `qrcode`, `base64` | MIT or Apache-2.0 | Overlay window, QR codes, embedded pictures |
| `wry`, `tao`, `webkit2gtk`, `gtk` | MIT, Apache-2.0 | The separate store sign-in window |

The size reporters in `mss/vulkan-layer` are MIT C code and contain Khronos Vulkan-Headers 1.4.335 (Apache-2.0 or MIT).

## In the packages

| What | Licence | Where from |
| --- | --- | --- |
| Streamscope, the MyGS build of gamescope | BSD-2-Clause and the notices of its parts | Built from a pinned commit by `dependencies/gamescope-pts/build.py`. Libraries outside the base system (SDL2, libinput, libseat, libdecor, LuaJIT, pixman, lcms2 and others) travel with it, with their licence files |
| Legendary (Epic Games) | GPL-3.0 | A pinned release, downloaded for Epic Games and run as a program of its own; needs Python 3 |
| gogdl 1.4.0 (GOG), nile 1.2.0 (Amazon Games) | GPL-3.0 | Pinned releases, downloaded for their store and run as programs of their own |
| Steam helper | MIT, with `steam-user` and `steam-session` (MIT) | Compiled with Bun, whose notices travel with it; downloaded for Steam |
| Steam core service | MIT, with OpenSteamworks (MIT) | Built with the pinned .NET 10 SDK that `dependencies/dotnet/fetch.py` checks by hash; downloaded for Steam |
| MyNav helper `mynav.exe` | MIT; its rule format and behaviour follow Xalia (MIT) | Built with the pinned LLVM-MinGW from `dependencies/llvm-mingw/fetch.py` |
| Nunito Sans | SIL Open Font License 1.1 | `apps/desktop-native/assets/fonts/` |
| MyGS Display, MyGS Title, MyGS Text | SIL Open Font License 1.1, changed from Nunito Sans | `assets/fonts/res/font/`, and copies with Android's line height in `apps/android/ui-common/src/main/res/font/`. `assets/fonts/build.py` makes them (Python with fontTools, shapely and numpy); no build of an app needs it |
| Lucide icons | ISC, parts MIT | `apps/desktop-native/assets/icons/`, Android drawables |
| Kenney Input Prompts | CC0-1.0 | Controller prompts |

Only in the Flatpak, from the pinned sources in its manifest `packaging/flatpak/app.mygamestation.MyGS.yml`, because its runtime lacks them:

| What | Licence | For |
| --- | --- | --- |
| PipeWire, WirePlumber (with Lua) | MIT | The private sound of each game |
| Xwayland, libXRes, libXmu, libXfont2, libxcvt, libfontenc, font-util | MIT and similar X.Org licences | Streamscope |
| `libnvrtc` of the CUDA Toolkit | [NVIDIA's CUDA EULA](https://docs.nvidia.com/cuda/eula/index.html), proprietary; unchanged, its text is in the package | Keeping frames on an NVIDIA GPU |

Each of the downloaded tools is checked against a pinned SHA-256. Its licence and where it came from are beside it: in the package,
or for a store part in its release. The licences of the Rust libraries are in `licenses/third-party.tar.xz` of the package.

## Downloaded while MyGS runs

- **Proton:** GE-Proton, Proton-CachyOS and Proton-Wineland, from their GitHub releases, checked against the hash the
  publisher lists. `platform/runners/families.toml` names them. They keep the licences of Wine and their other parts.
- **UMU** (GPL-3.0), to start Proton outside Steam.
- **Valve's Steam client core and Scout runtime:** from Valve's own servers, checked against Valve's manifest. They are
  proprietary, belong to Valve and are not part of MyGS. MyGS asks for consent before the first download.
- **Store support** (Legendary, gogdl, nile, the Steam helper and the Steam core service), when a store needs it, from
  [the components repository](https://github.com/my-game-station/components). `stores/components.json` names the version,
  size and SHA-256 of each file; one that does not match is not used.
- **Extensions and recompiled games:** only what you install, from their own repositories.
- **Controller facts** from [PCGamingWiki](https://www.pcgamingwiki.com/) (CC BY-NC-SA 3.0), only when `MYGS_PCGAMINGWIKI=1` is set.

## From the system

- WebKitGTK 4.1 and GTK 3 for the sign-in window; Vulkan, EGL, Wayland, X11 and xkbcommon for the desktop app.
- GStreamer with its base, good, bad and libav plugins; PipeWire; `pactl`; libei; SDL3; libudev; liblzma; `curl`.
- Hardware encoders and decoders of NVIDIA, AMD and Intel through GStreamer, and FFmpeg where a native element is missing.
- To update an RPM, deb or Arch package from inside the app: `pkexec` (polkit) with an agent of the desktop. Without them the app opens the release page.
- For 32-bit Windows games: the 32-bit libraries Proton does not bring (`WINE32_LIBRARIES` in `tools/release.py`) and a 32-bit graphics driver.
- Optional, each skipped when it is missing: `systemd-inhibit`, `nmcli`, `ip`, `iw`, `vainfo`, the `tailscale` command,
  the kernel's USB/IP drivers for a forwarded USB controller, and the lsfg-vk layer for frame generation.
- `packaging/udev/70-mygs-controllers.rules` gives the person at the machine access to controllers.

The [xpadneo](https://github.com/atar-axis/xpadneo) driver (GPL-3.0) is not shipped. It helps newer Xbox controllers over
Bluetooth, which the kernel's own driver handles without rumble.

## Studied, not copied

Some projects under copyleft licences were read to learn how something behaves: Sunshine, Moonlight, Heroic, Legendary,
SteamKit and obs-vkcapture. No code of theirs was copied or translated. Protocols such as router port mapping, AC-3
headers and Xbox controllers over USB were written from their published descriptions.
