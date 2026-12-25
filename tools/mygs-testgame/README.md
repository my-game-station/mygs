# MyGS Test Scene

This standalone Rust package draws an SDR Vulkan scene with a moving camera, spinning textured
cubes, and a moving high-frequency background. MyGS launches it as an ordinary native game.
With Gamescope it presents to the nested display. With Native capture, wgpu uses the system
Vulkan loader and the game inherits MyGS's implicit capture-layer environment.

From the MyGS checkout on the host, with the owner daemon running, build and register it.

```sh
tools/mygs-testgame/register.sh
```

Registration uses the owner control socket. It updates an existing native entry named
**MyGS Test Scene** in place, preserving its game ID. The launcher passes `--fullscreen`.
The registered entry points at the binary built in this checkout, so keep the checkout or
register again from its new location. To remove the entry, remove the game from the MyGS
library.

To register on a remote MyGS host, run this from the build machine. The build must be
compatible with the SSH host. The script copies it to
`~/.local/share/mygs-testgame/mygs-testgame` and registers it as the SSH user.

```sh
tools/mygs-testgame/register.sh --host-ssh my-laptop
tools/mygs-testgame/register.sh --host-ssh my-laptop --unregister
```

`--unregister` removes the remote library entry and the copied binary. It skips the build.

## Scene controls

| Flag | Control message | Default and range |
| --- | --- | --- |
| `--load N` | `load=N` | 500 objects, 1 to 100,000 |
| `--motion N` | `motion=N` | 1 normal, 0 static, 2 fast |
| `--detail N` | `detail=N` | 12, 1 to 128 |
| `--fps N` | `fps=N` | 60, 1 to 240. Fractional rates such as 59.94 or 143.856 pace frames at exactly that rate, to match a display refresh. |
| `--size WIDTHxHEIGHT` | `size=WIDTHxHEIGHT` | 1280×720 windowed. In fullscreen, the launch display controls the size. |
| `--seconds N` | `quit` to exit early | 0 runs until quit or window close. |
| `--fullscreen` | | Borderless fullscreen on the launch display. |
| `--latency` | | Off. Draws the latency marker and logs inputs and frames, see below. |

Send newline-delimited commands to the Linux Unix datagram socket.

```sh
python3 - <<'PY'
import os
import socket

with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as control:
    control.sendto(b"load=1000\nmotion=2\ndetail=18\nfps=60\n",
                   os.environ["XDG_RUNTIME_DIR"] + "/mygs-testgame.ctl")
PY
```

Stdout reports presents/s, p50 and p99 intervals between successful present calls, and
missed frame deadlines plus failed surface acquisitions. These counters describe the
producer. Receiver drops and physical display refresh require receiver or hardware evidence.

## Frame marker

At the top-left of the game image, a 14×10-cell square-edged marker surrounds a 12×8
data area. The top and left border are white and the remaining border is black. Read the
inner cells row major, left to right, taking white as one. The first 32 bits are the frame
number (wraps at 2³²) and the next 64 bits are Linux `CLOCK_MONOTONIC` microseconds,
both most-significant bit first. The two text lines directly below give the same fields
in hexadecimal. Cells are approximately 8 pixels at 1080p, scaling with source height.
Sample cell centers within the game image if the capture adds letterboxing.

The timestamp is sampled immediately before the draw submission and Vulkan present call,
so it includes a small application submission interval relative to the layer's own
present timestamp. It does not record the time a panel shows the frame.

## Latency marker

`--latency` adds a marker for a high-speed camera and for software, and changes nothing
else. At the top-right of the game image, a black area 18 blocks wide and 11 blocks high
holds two parts. A block is 1/40 of the image height, 27 pixels at 1080p.

- **Flash square**: the right 8×8 blocks. It is white for exactly one frame, the first
  frame presented after a key press, mouse button press or gamepad button press, and black
  otherwise. Key repeats do not count.
- **Frame strip**: row 9 (counting from 0), all 18 blocks: a white guard, 16 data blocks,
  a white guard. Taking white as one and reading left to right, the 16 bits are the low 16
  bits of the frame number as a Gray code, most significant bit first. Consecutive frames
  differ in one block, so an exposure across two frames reads one of them. To decode, XOR
  the value with every right shift of itself: `n = g ^ g>>1 ^ g>>2 ^ ... ^ g>>15`. The
  count wraps every 65,536 frames.

Stdout then has one line per presented frame and one per input, printed when the input's
first frame is presented, before that frame's line. Times are Linux `CLOCK_MONOTONIC`
microseconds.

```text
input source=key code=Code(KeyA) received_us=81234567890 frame=1043
input source=pad code=304 received_us=81234571002 event_us=81234570950 frame=1043
frame=1043 present_us=81234575120 flash=1
```

`received_us` is when the test scene received the input. `frame` is the first frame it
affects, the one with the flash. `present_us` is the same timestamp as the top-left marker.
Keys and mouse buttons come from the window, so under Gamescope they are received from
its Xwayland. Gamepad buttons are read from every readable `/dev/input/event*` node,
checked again each second for new pads; `code` is the evdev button code (304 is
`BTN_SOUTH`) and `event_us` is the kernel's event time. Hat and axis D-pads do not count.
A pad node the user cannot read is skipped.
