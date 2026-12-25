# Playback window and scoped desktop input

Linux SDL3 playback surface, not the launcher design. All SDL calls and drops must
remain on the process main thread. Window and cloneable SurfaceLease are !Send.

API: Window::new(title,width,height), poll()->Result<Vec<WindowEvent>>,
surface_lease()->Result<SurfaceLease>, capture_input(), release_input(),
is_focused(), is_captured(). `with_config` accepts custom physical-key chords.
SurfaceLease owns an SDL Window clone/Rc and backend() returns X11|Wayland. Keep the
lease alive until the player has stopped.

Desktop input is window-scoped and requires both focus and capture. Fullscreen
windows capture automatically when they gain focus. Windowed windows wait for a
first left click, which captures input and is consumed locally. Ctrl+Alt+Shift+Z
releases capture until a left click or fullscreen refocus; Ctrl+Alt+Shift+Q quits.
Chords are configurable. Focus loss clears all state and
releases relative mouse mode. No raw global evdev reads or physical keyboard grabs.

Primary references: https://docs.rs/sdl3/latest/sdl3/ and
https://wiki.libsdl.org/SDL3/SDL_GetWindowProperties. SDL3 system library required.

`poll` emits a current `Snapshot` on every call. Held keys/buttons persist;
relative movement and wheel increments are consumed once. Keyboard positions use
SDL scancodes mapped to Linux evdev codes, independently of the current text
layout. Unsupported extended positions are omitted. Key repeats cannot inherit a
key that was held before this window gained focus/capture. Window IDs are checked
before processing desktop events. Touch state is bounded to ten contacts.

A lease exists only for X11 or Wayland. Dummy/headless SDL
backends fail explicitly. Window creation leaves video presentation to the consumer. The player uses the
SDL-owned Presenter below so displayed pixels and scoped input have one owner. Controllers remain a separate explicit-device input path; consumers
can use `is_focused()` without requiring mouse capture for controller-only play.

Validation (no physical input or desktop focus changes):

```sh
cargo test -p mss-window
SDL_VIDEODRIVER=dummy cargo run -p mss-window --example dummy_events
cargo clippy -p mss-window --all-targets -- -D warnings
```

The dummy fixture refuses other video drivers and pushes synthetic SDL events.
It verifies physical-key mapping despite a different keysym, foreign-window
filtering, activation-click suppression, one-shot motion, focus neutralization,
and capture-release/quit chords. A compile-fail doctest verifies that the surface
lease cannot cross threads.


`SurfaceLease::create_presenter()` creates a main-thread SDL renderer retaining the
same window/context. `Presenter::present_rgba(bytes,width,height,stride)` uploads a
bounded RGBA32 frame to a reusable streaming texture and presents it with centered
aspect-fit black borders. Size changes reallocate that texture; `resize` redraws
against the renderer's actual pixel output size, and `clear` presents black. Rows,
stride arithmetic, dimensions (1..8192), and 64-MiB payload bounds are validated
before native access. Texture destruction precedes renderer destruction. This
owned presenter is intended for a clocked decoded-frame mailbox on Wayland/X11;
foreign-surface embedding alone did not establish SDL input focus in the private
Wayland regression. The final clocked GStreamer RGBA appsink→SDL presenter path
passes actual Wayland and X11 EIS input tests, including independent compositor
pixel capture, real focused/captured state, pinned QUIC forwarding and neutralization. The dummy fixture exercises actual renderer creation, upload,
reuse, size change, clear and rejection of incomplete rows.
