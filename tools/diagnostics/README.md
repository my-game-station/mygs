# Offline streaming diagnostics

Reusable analysis scripts retained from Linux streaming investigations. These read
existing local captures/logs; they do not launch games, change devices or install
binaries. Python 3 is required; `pilot.py` and `gaps.py` also require NumPy.

| Command | Input and interpretation |
| --- | --- |
| `python3 pilot.py capture.wav` | 48 kHz, signed 16-bit stereo WAV containing a 15 kHz pilot; also accepts raw stereo s16 PCM. Reports amplitude dips and phase jumps per channel. |
| `python3 gaps.py capture.raw` | Nonempty 48 kHz stereo s16 PCM with audible content. Heuristic discontinuities and short silent holes, not an acoustic quality score. |
| `python3 gapstats.py client.log` | Logs containing `max_push_gap=...ms` and `min_before_push=...ms`; prints gap and queue summaries. |

`av1_report.sh [minutes]` runs on a host after a test. It only reads GPUs, encoder elements, the encoder probe result and the host's recent video lines, and prints the path of one text file to attach to a report.

The scripts are measurement aids with fixed input assumptions, not acceptance tests.
Use sufficiently long pilot recordings with a strong pilot in both channels.
Empty, silent, short or incompatible recordings/logs are unsupported. Record the
source/sample format and measurement boundary with results. A sink-monitor
recording does not establish physical speaker latency; pilot continuity does not
prove every game sounds correct. Compare a local record/play control before
attributing discontinuities to the stream.

Machine-specific SSH, deployment and game-launch scripts were removed. For live
tests, follow the [streaming guide](../../docs/streaming/README.md) and project
save-backup, time-limit and cleanup rules. Keep private recordings outside Git.

`controller-test.html`: open it in Chrome or Firefox on the machine a controller is plugged into. It shows every button and stick live and has rumble buttons (heavy, light, both, left and right trigger) through the browser Gamepad API, with what the browser reports. No install.
