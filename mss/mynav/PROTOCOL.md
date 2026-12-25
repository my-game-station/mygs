# MyNav protocol, version 2

The host starts `mynav.exe` inside the game's Wine prefix with the game's own
Proton/Wine environment (same `WINEPREFIX`, wineserver and display) and talks to it over the
process's stdin and stdout. One UTF-8 JSON object per line. Anything the helper writes to
stderr is drained and discarded. The guardian reports bounded cause codes.

The helper acts on the Wine desktop's foreground window, as Xalia does: every top-level
window of the prefix is in scope, not one process tree. It exits when stdin closes or the
wineserver goes away.

The reader keeps draining stdin during slow accessibility calls. EOF takes
priority over queued input. Changes older than 250 ms and queue overflows
cancel held bindings. A write timeout ends navigation for the session.
After Wine hands over from start.exe the guardian can kill only the loader.
A copy wedged inside a provider can remain until wineserver or group teardown.

## Host to helper

```json
{"version":2,"type":"input","action":"A","state":"pressed"}
{"version":2,"type":"input","action":"A","state":"released"}
{"version":2,"type":"input","action":"left_stick","state":"analog_joystick","x":-32768,"y":120}
{"version":2,"type":"input","action":"LT","state":"analog_button","x":20000}
{"version":2,"type":"input","action":"A","state":"disconnected"}
```

`action` is one of Xalia's game controller names (`GameControllerInput.cs`):
`A B X Y back guide start LS RS LB RB dpad_up dpad_down dpad_left dpad_right misc1
right_paddle1 left_paddle1 right_paddle2 left_paddle2 touchpad misc2..misc6` (buttons) and
`left_stick right_stick` (joysticks, x and y from -32768 to 32767, y positive down, as SDL)
and `LT RT` (analog buttons, x from 0 to 32767). `state` maps to Xalia's `InputStateKind`
(`disconnected released pressed analog_joystick analog_button`). The host sends the
combined state of every controller that drives the game (Xalia's `InputState.Combine`),
a line only when a value changes, sticks with SDL's raw values (the helper applies the rule
deadzones). It sends `released`/`disconnected` for everything when the pads go away.

## Helper to host

```json
{"version":2,"type":"hello","helper":"mynav","build":"<version>"}
{"version":2,"type":"window","hwnd":1234,"title":"Launcher","width":790,"height":445,"client":{"x":3,"y":30,"width":784,"height":412}}
{"version":2,"type":"highlight","boxes":[{"kind":"target","rect":{"x":16,"y":48,"width":160,"height":32}}]}
{"version":2,"type":"highlight","boxes":[]}
{"version":2,"type":"log","line":"..."}
```

`window` names the foreground top-level window the helper is acting on (outer Win32 rect
size, physical pixels). `highlight` replaces the full set of boxes Xalia would draw as
overlay windows (`kind`: `target`, plus any others Xalia shows such as `secondary`), each
rectangle relative to the top-left of that window's outer rect. An empty list clears them.
The host forwards highlights to Streamscope, which draws them over the focused window.

The optional `client` rectangle gives the client origin relative to the outer
window and its size in physical pixels. Streamscope keeps the latest state
across focus changes and subtracts the client origin for a client-only
surface. The pinned build requires an exact outer or client size match.
Streamscope `be6b42a2` also accepts a menu above the client and a scaled
surface within 0.5% of the closest aspect ratio. The helper resends on a
foreground change. Until the update arrives, a different window with matching
geometry can briefly show the old selection. The socket has no shared window ID.

## Rules

- Unknown fields are ignored; the helper ignores unknown input versions and types.
  The host ends the attach attempt on an invalid response.
- The helper never blocks the game: a full or closed stdout makes it exit.
- The host never blocks a launch on the helper: failure to start is one log line.
