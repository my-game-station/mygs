# MyGS input

Independent MIT input and feedback model plus Linux uinput backend. No fork code.

Public API (under construction): `InputEnvelope { session_id, sequence, state }`,
`InputState`, `ControllerState`, `InputTracker::new(session_id)`,
`InputTracker::accept(envelope, now)`, `InputTracker::expire(now, lease)`,
`InputTracker::disconnect()`. Tracker returns full states; no input injection occurs
until `LinuxInjector::new()` is explicitly requested and `apply(&state)` is called.

The Linux uinput injector provides a generic gamepad ONLY. Keyboard, mouse and
supported touch events use `IsolatedInput`, connected to the owned game's compositor
EIS socket. No global desktop injection fallback exists. Capability fields distinguish
transport support from actual injection. Generic uinput does not advertise native DualSense features.

No device events are grabbed exclusively. Hardware tests create no virtual devices
by default; run the opt-in probe binary only if testing injection is desired.

## Implemented API

- `LinuxInjector::new()`, `apply(&InputState)`, `release()`,
  `poll_feedback() -> Result<Vec<Feedback>>`. The injector owns its uinput devices;
  dropping it releases controller state and destroys its gamepad. `apply` rejects
  desktop input; `apply_gamepad` explicitly projects the validated controller state. Poll feedback
  regularly even with no input: games may wait for kernel FF upload acknowledgments.
- `PhysicalInput::open(path)`, `poll(max_events)`, `snapshot()`: explicit evdev source,
  nonblocking, never exclusively grabs it. Snapshot reads kernel current state with
  actual axis calibration. Relative events are read from `poll` and sent once.
- `PhysicalRumble::open(path)`, `apply(&Feedback)`, `stop()`: real evdev FF upload,
  bounded effect lease, explicit stop and drop cleanup.
- `DualSenseUsbReport`: builds the USB output report for rumble, validated raw
  adaptive-trigger blocks, and lights. It does no device I/O.
- `probe_uinput()`: opens the node without creating devices or emitting events.

The native USB output path is tested by its packets. Controller speaker and microphone are not handled here.

Later modules, each described in its own header:

- `output`: the virtual output per player. `kinds`: Sony USB input reports decoded into
  `ControllerState`, and mapped changes written back.
- `virtual_dualsense`: a host-side virtual DualSense built from controller snapshots, so
  a device without one still gives the game motion. `virtual_xbox`: a virtual Xbox Series
  pad on Bluetooth for games that only know Xbox pads.
- `dualsense_bt`: pure DualSense Bluetooth framing (CRC32, report prefixes), no device I/O.
- `mapping` (per-player `Profile`, identity by default), `pad_mouse` (gamepad as mouse,
  `input.pad_mouse_hold`) and `arrival` (what a client says about a controller once).

Public hardware observations used for output report field locations:
https://github.com/nondebug/dualsense/blob/main/README.md and the independent
reverse-engineering discussion at
https://www.reddit.com/r/gamedev/comments/jumvi5/. No Sunshine/Moonlight or kernel
implementation was copied.


`decode_input_packet` enforces a 16 KiB JSON budget and validates the full packet before
use. Network hosts should also verify connection ownership before decoding input.


## Isolated desktop input

`IsolatedInput::connect(&owned_eis_socket).await`, `pump`, `capabilities`, `apply`,
`release` use the system libei sender API, with a small independently written C bridge.
Linux builds require `pkg-config libei-1.0` headers/libraries and a C compiler. No
Sunshine, Moonlight, or gamescope implementation was copied. API reference is the
installed documented libei.h and https://libei.freedesktop.org/.

Runtime only passes the EIS socket discovered from its own gamescope process. It
never guesses another compositor's endpoint. Non-gamepad input is never injected
through global uinput. All injection uses exclusive session ownership; keyboard
state, button state and touches release on detach and expiry.

A real bounded synthetic native Wayland test starts two independent headless
compositors. The selected target receives key/button down/up and pointer movement;
the other compositor receives no injected events. The test also verifies that no
MyGS global keyboard/mouse/touch device exists and the gamepad-only global route
rejects keyboard state. Run it explicitly with:

`cargo test -p myinput --test isolated -- --ignored --nocapture`

The installed gamescope advertises relative pointer, buttons, scrolling and keyboard
(mask 0x0f), but **does not advertise native touch**. The EIS sender implements touch
when offered by a compositor; this host rejects native touch rather than leaking it
to the desktop or pretending mouse emulation is touchscreen support. A touchscreen
compatibility mode remains a separate product/implementation decision.

## Real Linux kernel input/feedback roundtrip

The opt-in kernel fixture creates two owned generic virtual gamepads, never selects
physical devices, and uses a pinned QUIC loopback connection. It verifies normalized
buttons/sticks/trigger input reaches the host kernel device, the 250-ms input lease
releases it, and a synthetic game's real force-feedback upload/play traverses the
reverse channel into the owned client pad. Exact strong/weak levels and 180-ms lease
are checked, followed by stop and effect erasure on disconnect.

`cargo test -p myinput --test kernel_roundtrip -- --ignored --nocapture`

This passed as the ordinary active desktop user. No elevated device operations, chmod, device permission
rule, module load, real controller, sound device, or personal game was used. The
production pad is classified `ID_INPUT_JOYSTICK=1` and receives normal active-seat
uaccess. The fixture pad must have a complete gamepad capability shape; an initial
under-specified one-button test device did not receive that classification.

`LinuxInjector::event_nodes()` returns nodes for its exact owned sysfs input device,
so tests/diagnostics do not guess by a global device name. Event nodes and their
active-seat ACLs may appear shortly after uinput creation; callers retry boundedly.

## SDL3 gamepad API compatibility

A second opt-in fixture compiles against the installed SDL3 headers, opens only the
exact owned production event node, and checks both joystick/gamepad enumeration.
After SDL opens the device, it applies distinct stick and trigger values plus logical
X/Y and diagonal D-pad state. SDL's gamepad API returns the correct controls and
axis directions without an extra mapping database or environment override.

`cargo test -p myinput --test sdl_compat -- --ignored --nocapture`

Verified here with SDL3 3.4.18: recognized gamepad, logical X pressed/Y released,
left/right sticks in distinct positions and 25%/75% trigger values. The test creates
no window or audio device and opens no physical controllers. It proves the host's
generic virtual-pad mapping in SDL3; it does not certify Wine/XInput compatibility,
every game, native DualSense identity, or all physical source-controller mappings.

## Optional native USB HID relay foundation

APIs used by the optional Linux `--native-dualsense` session profile:

- `rawhid::DualSenseHidOffer::validate`: requires Sony USB 054c:0ce6, a bounded
  gamepad/vendor descriptor, and exact prefetched calibration/pairing/firmware feature
  reports 05/09/20. Malformed report IDs, lengths, empty calibration ranges and invalid
  identities fail explicitly. No fabricated feature fallback exists in physical capture.
- `RawDualSenseReader::open(path, session_id)`: explicitly selects a physical USB
  hidraw node, rejects virtual devices and other identities, obtains its real report
  descriptor/features, and reads complete 64-byte report01 nonblockingly.
- `VerifiedUsbOutput`: native physical output, used by the separate `myinputv-guard`
  process; physical writes remain untested without hardware.
- `uhid::UhidDualSense`: owns one native virtual HID device, services cached feature
  requests, injects USB input, returns raw kernel output, reports readiness and
  neutralizes/destroys its own device on drop.

The minimal synthetic fixture has independently declared HID gamepad/vendor report
sizes and explicitly synthetic, nonzero calibration vectors. It is not a physical
controller dump and does not establish physical calibration accuracy. With the
already loaded Linux hid_playstation driver, the test verifies native pad/motion/
touch interfaces enumerate, USB sticks/buttons reach the native kernel pad, a real
FF request produces native USB motor output, and owned hidraw trigger/light output
crosses UHID exactly. It does not open any physical controller or create audio devices.

`cargo test -p myinput --test uhid_kernel -- --ignored --nocapture`

Native HID creates a kernel touchpad that a desktop could otherwise consume. The
relay therefore attempts to isolate only its own virtual touchpad with EVIOCGRAB.
If its event node cannot be opened/grabbed, touch contacts/clicks are suppressed and
`NativeHidReadiness::touch_isolated` stays false. That is the state on this machine; no
permission rules were installed to bypass it. Microphone mute and unsupported jack/battery status are
also suppressed in this experimental HID-only profile. Native touch isolation and
physical forwarding need additional validation before capability claims change.

UHID does not create the controller's composite USB audio interfaces. HD haptic PCM,
controller speaker, microphone and Bluetooth forwarding remain unavailable here.
This HID relay is separate from the USB/IP whole-device forwarding in `mss/usbip-relay`.

Bindings use uhid-virt 0.0.8 (MIT OR Apache-2.0) and hidapi 2.6.7 with its Linux-native
backend. Primary interface references: https://docs.kernel.org/hid/uhid.html and
https://docs.rs/hidapi/latest/hidapi/struct.HidDevice.html. The HID descriptor/report
shape is documented at https://github.com/nondebug/dualsense/blob/main/README.md.
No Sunshine/Moonlight or kernel driver implementation was copied into this module.


The production native client now delegates physical output to `myinputv-guard`.
`report_guard` provides the bounded binary report pump; `VerifiedUsbOutput` validates
one physical Sony fd against descriptor/features and holds that exact fd until exit.
No later device path is reopened. A separate safe regular-file fixture verifies
parent SIGKILL, EOF, malformed framing and 250-ms lease cleanup without opening any
physical controller. Quiet feedback expires the output lease: the guard neutralizes
once and waits on the same verified descriptor for a fresh command. It does not
terminate the stream merely because effects pause. EOF, malformed/partial messages
and output-device errors still terminate with cleanup. Four regular-file process
fixtures cover expiry/resume (including identical reports), partial-message timeout,
malformed input and producer SIGKILL. Killing the guard itself/cgroup remains outside
that protection.

## Fresh raw input and Sony snapshot semantics

Native USB input has its own 4-ms polling tick (maximum 250 Hz). Each tick drains
up to 256 complete available reports and forwards only the newest full state. A
saturated backlog is discarded until empty; a new stream epoch discards prelaunch
reports and waits for fresh input. Quiet reads do not replay cached reports or renew
the host's 250-ms native input lease. Keyboard/mouse snapshots remain on their
separate 10-ms path and are not emitted as empty JSON for native-only input. Actual
physical rates and 1000-Hz fidelity have not been verified.

Generic snapshot streaming now normalizes logical X/Y only for Sony 054c:0ce6
sources bound to Linux's playstation driver. Its Square/Triangle BTN_WEST/BTN_NORTH
codes differ from the generic host's verified SDL ABXY mapping. An owned Sony UHID
source → snapshot → pinned QUIC → generic host → real SDL test first reproduced
Square becoming Y, then verified Square=X and Triangle=Y after source normalization.
The generic host mapping and native raw HID path are unchanged. Other controller
profiles have not been generalized into an unverified device database.

`cargo test -p myinput --test sony_snapshot -- --ignored --nocapture`


USB native descriptor policy accepts Generic Desktop Game Pad, the six canonical
absolute axes X/Y/Z/Rx/Ry/Rz and hat switch, Button usages 1..15, and the Sony vendor
page 0xFF00. Consumer/system controls, unrelated usage pages, out-of-profile button
indices and relative pointer fields are rejected throughout nested collections,
explicit 32-bit usages and complete usage ranges. Existing numbered report and
cached feature size/identity/calibration checks remain enforced.

Data-only regression descriptors prove the formerly accepted Consumer Volume
Increment and System Power Down fields are now rejected without creating a device
or submitting any events. An independently assembled canonical gamepad shape
preserves six axes, hat, fifteen buttons, vendor payload, and feature 05/09/20.
Usage facts were checked against the [USB-IF usage tables](https://www.usb.org/sites/default/files/hut1_21_0.pdf)
and a [firsthand Sony CFI-ZCT1W USB descriptor report](https://github.com/nondebug/dualsense/blob/main/report-descriptor-usb.txt).
No external implementation or descriptor dump was copied into the crate. Physical
controller firmware compatibility still needs real-device verification; unknown
shapes fail explicitly rather than falling back to host-desktop input.
