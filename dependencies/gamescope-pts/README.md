# Streamscope dependency

This directory builds MyGS's private compositor from the Streamscope fork.
The recipe pins a Streamscope commit (now `mygs/game-identity`, one commit on `mygs/main`) based on Valve's Gamescope
3.17.0 (e6674a98118ca7b098b98a3874b8f195ae1bf750).
`STREAMSCOPE_COMMIT` in `build.py` is the source of truth for the pin.
The BSD-2-Clause core license and the OpenColorIO and ReShade notices remain in
`UPSTREAM_LICENSE`. [Streamscope feature branches](https://github.com/my-game-station/streamscope/blob/main/STREAMSCOPE.md)

Stock Gamescope exports SPA_META_Header.pts=-1. Receiving it with GStreamer
`do-timestamp=true` fabricates a receive-clock timestamp and cannot establish strict
producer capture timing. Streamscope records CLOCK_MONOTONIC at both snapshot request and completed GPU capture
(`vulkan_wait` returns). It carries those fields unchanged across the compositor-to-
PipeWire thread handoff. Default SPA PTS uses completion; the diagnostic environment
`MYGS_CAPTURE_TIMESTAMP_MODE=start` selects snapshot-request time. Neither timestamp
is application-frame presentation or physical display time. Optional owner-selected
`MYGS_CAPTURE_TIMING_FILE` logs start, completion and later publication boundaries.
The existing pixel-copy, DMA-BUF and GPU wait operations are retained. Default ready-frame export scheduling is described below.

The node advertises `mygs.capture.pts-origin=monotonic-capture-complete-v1` or
`monotonic-snapshot-request-v1`; its owned startup log announces the same capability.
Strict native capture verifies the actual node property and disables timestamp
fallback before accepting packets. A stock node is rejected before even a single
zero-PTS frame can authorize common-clock mode. GStreamer source-time normalization
is measured independently; a capability tag is not a claim of physical A/V sync.

Present time (branch `mygs/present-time`): the node also advertises
`mygs.capture.present-origin=monotonic-commit-arrival-dts-v1`. Each buffer's
`spa_meta_header.dts_offset` is set so PTS + dts_offset is the CLOCK_MONOTONIC time the game's
`wl_surface.commit` (its present) arrived, for the focused window's commit first exported in that
frame. GStreamer's pipewiresrc turns a non-zero PTS + dts_offset into the buffer DTS, so MyGS
reads it from DTS before it rewrites the timestamps. A frame with no new game commit (cursor,
overlay, a re-export to a new consumer) gets dts_offset = -PTS, which pipewiresrc leaves as no
DTS: never a stale present time. A node without the property, whose DTS equals its PTS, reads
as unknown. `MYGS_CAPTURE_TIMING_FILE` lines add `content_arrival_ns`; the fence-ready time
stays `content_ready_ns` there. Measurement only: frame scheduling is unchanged.

HDR streaming sets `MYGS_CAPTURE_HDR10=1` on the private compositor. The node
then advertises 10-bit P010 with BT.2020 primaries, PQ transfer and limited range.
It composites using the HDR screenshot LUT and converts the PQ RGB output to
BT.2020 nonconstant-luminance YCbCr on the GPU. An SDR game is always shown: the
LUT places it in PQ at `--hdr-sdr-content-nits` (MyGS passes 203; Streamscope makes
the screenshot LUT follow that option, stock leaves it fixed) with its BT.709
colours kept, not stretched to BT.2020. Measured SDR white is luma code 561, not
572: the stock 17-point LUT interpolates the last step. Each P010 buffer
says which kind the focused game layer is in `spa_meta_header.flags`: bit
`1u << 16` (0x10000, `MYGS_META_HEADER_FLAG_SOURCE_HDR`) is set for an HDR game
and clear for an SDR game mapped to PQ. Other formats never set it.
The same state is bit `1ull << 62` (`MYGS_SEQ_SOURCE_HDR`) of the header `seq`:
GStreamer's pipewiresrc keeps `seq` as the buffer offset and drops unknown flag bits,
so MyGS reads this one.
The linear Y and UV planes share one pitch across DMA-BUF and MemFd exports.
`gamescope-mygs --mygs-probe-hdr10` prints `mygs-pipewire-p010-pq-v1` for this
export contract.

Live output mode uses the nested X root property `MYGS_OUTPUT_MODE`. The
first five cardinals are output width, output height, refresh in Hz, game width and
game height. Zero keeps the corresponding value. Five-cardinal writes retain their
original behavior. The optional sixth cardinal chooses HDR (0 keep, 1 SDR, 2 HDR10).
The optional seventh cardinal is the request sequence.

Streamscope advertises acknowledgement support at startup with `MYGS_OUTPUT_MODE_ACK=1`.
For a sequenced write it reports the effective compositor mode on `MYGS_EVENT_FD`,
including for a no-op:

```text
output-mode seq=<n> width=<w> height=<h> refresh=<hz> hdr=<0|1|2> result=<applied|refused:hdr|refused:mode>
```

The host records its nested display from Gamescope's `--ready-fd` handoff at launch.
It gives the matching acknowledgement two seconds and keeps the previous stream
format on refusal or timeout. Compositors without acknowledgement support take the
five-cardinal path. The acknowledgement covers the compositor mode commit. New
capture readiness is checked separately before the host publishes `stream.format`.

PipeWire offers P010 PQ for an HDR launch and NV12/BGRx for an SDR launch. The exporter
renegotiates size and has no coordinated way to retire in-flight buffers, change the
format set and switch the capture worker's import caps. A request to change HDR
returns `refused:hdr` before changing any mode field. An explicit HDR selection
matching the launch mode can accompany a resize or refresh change.

Build without system replacement or installation:

```
python3 dependencies/gamescope-pts/build.py
```

The recipe fetches the exact Streamscope commit over HTTPS, verifies the checkout,
fetches pinned submodules, creates an isolated Meson 1.12.1 venv, and builds with Ninja. It
stages the private binary, sibling reaper, native Gamescope WSI layer, resources and notices into
local/runtime/gamescope-pts. It never uses sudo, changes system paths,
sets permissions on devices, or installs system packages. An existing source with
unexpected tracked edits is refused. The work directory defaults to
`~/.cache/mygs-gamescope-pts-build`. Use `--work-dir` for a fresh directory when
changing the pin. Use `--output`
to select the staging directory. The staged `provenance.json` records the fork URL,
commit, and binary checksum used by packaging.

System build requirements observed here: C/C++20 compiler, Ninja, pkg-config,
glslang, Wayland client/server/scanner, X11 extension SDKs, libdrm, libinput,
libseat, libei/libeis, SDL2, libdecor, libcap, lcms2, luajit, pixman, Vulkan loader
(headers are fetched if missing), PipeWire development libraries, and compatible libdisplay-info.
wlroots 0.20.2 and libliftoff build from the pinned submodules. Missing Wayland
protocol data is supplied only to a private prefix from wayland-protocols (MIT, 1.49): a clone of that tag into the
work directory, refused unless it is commit ee78491a. When the system lacks vulkan/vulkan.h, build.py clones Khronos Vulkan-Headers
(Apache-2.0/MIT, tag matching the loader version) into the work directory, refused unless
the tag and its commit are listed in `VULKAN_HEADERS_COMMITS`, and records the source and
revision in provenance.json. Meson 1.12.1 is installed into the work directory from
`meson-requirements.txt` with `--require-hashes`.
No source from the Sunshine implementation is used; only its separately licensed
protocol SDK checkout is read. The build leaves exact provenance with the artifact.

The host finds the staged `gamescope-mygs` beside its install (`libexec/gamescope-pts/`) or in
`local/runtime/gamescope-pts/` (`host/src/bootstrap.rs`); `apps/desktop/tools/streaming_bundle.py`
bundles it. The system /usr/bin/gamescope remains untouched. An explicit `compositor_binary`
in the host configuration selects another build.
This artifact is a development dependency, not a declaration of ready distribution
or verification of all GPUs, compositors, games or operating systems.

Measured boundary fixture: GPU capture duration median 0.81 to 0.86 ms and completion to
publication median 0.66 ms on the available GPU. Those costs alone did not explain the
original signed source-marker phase error. The later ready-frame change addresses
the separate extra-vblank queue hold. Raw pre-encoder and decoded marker PTS match
exactly; no fixed compensation or physical synchronization claim is inferred.

Ready-frame export defaults on in this private artifact. `MYGS_CAPTURE_ON_READY=0`
explicitly restores the original vblank-driven schedule for diagnostics. The default
exports a newly GPU-ready or latched
commit through the existing capture operation, without adding app frame callbacks
or increasing display/game refresh. `MYGS_CAPTURE_MAX_FPS` sets the capture grid
(1 to 240 Hz; otherwise compositor refresh). A one-millisecond scheduling-jitter
allowance affects eligibility only, never timestamps. The first ready frame phases
the grid once per subscription; vblank fallback cannot steal every ready slot.
Static/cursor/overlay damage still has a fallback, and a new consumer generation
resets deduplication. Damaged cursor/overlay/focus state joins the commit key; the
remote image includes the compositor cursor when visible.

Controlled VSync workload at 30 Hz: actual game 30.07 fps, ready to snapshot median 0.064 ms
versus 32.24 ms before the experiment; no 120 Hz game/capture workload increase. This
is a source-queue result, not an all-game or physical A/V synchronization claim.

Default promotion follows an actual NVIDIA Common network run: all 5 unique source
marker IDs, median audio-minus-video -4.059 ms (range -4.329 to -3.783 ms), same-run network
video PTS exactly matching raw source marker PTS. The Android emulator repeat also
retained the source-marker bound. Neither test certifies physical display/speaker
phase. Native capture exports shared `SUPPORTED_PRODUCER_ORIGINS` and
`is_supported_producer_origin` for runtime gates, avoiding duplicated stale tags.

Staging copies `gamescope`, `gamescopereaper` and `gamescopectl` (the host's play
screenshots use this one, never a system copy) from the same build.
Fresh staging creates `bin/gamescope-mygs`, an executable wrapper that resolves the
adjacent scripts directory after prefix relocation, plus top-level
`UPSTREAM_LICENSE` and the nested dependency notices. `test_build.py` checks
the source pin using a local Git repository and executes a fake binary through
the relocated wrapper in a path containing spaces. The tests require no GPU
or compilation.

```
python3 dependencies/gamescope-pts/test_build.py
```
