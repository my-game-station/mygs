# Host

The programs that run on the machine a game is on, and the Linux receiver. MIT.

| Program | Role |
| --- | --- |
| `myhost host` | The coordinator, run as the user service `mygs-host.service`: library, stores, jobs, launch, settings, sockets |
| `myhost serve`, `myhost worker` | Streaming for paired devices. The coordinator starts them |
| `myguardian` | Owns the processes of one game and ends them |
| `capture-station` | Captures and encodes one stream |
| `myclient`, `myinputv-guard` | Play a game of another machine on this one |

`src/host_daemon/` is the running coordinator, `src/host_library/` the library and game pages, `src/operations/` jobs, transfers, saves and
progress. The local control socket is in [CONTROL_API.md](CONTROL_API.md), streaming in the
[streaming guide](../docs/streaming/README.md), and the rules in [architecture](../docs/ARCHITECTURE.md).

```sh
cargo build -p mygs-host --bins
cargo test -p mygs-host
```

Tests use their own home, sockets and configuration folder. To run a second host by hand, do the same: set `HOME`, the
`XDG_*` variables and `MYGS_PROFILE_DIR` to an empty folder first.
